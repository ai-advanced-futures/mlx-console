//! The addresses that other programs call.

use super::Server;
use super::calls::Ticket;
use super::life::{Ready, Target};
use crate::proto::{End, Role, Status, short_name};
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::request::Parts as Head;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::serve::ListenerExt;
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
use tokio::time::{sleep, timeout};

const DECIDE: &str = "/v1/systemone";
/// The largest request, in MB. A request can contain images.
const LARGEST: usize = 64;
/// The time that a request waits while the model starts.
const START_TIME: Duration = Duration::from_secs(120);
/// The name that `mlx_lm.server` gives to the model that it started with.
const BUILT_IN_NAME: &str = "default_model";
const TEXT_PATHS: [&str; 3] = ["/v1/chat/completions", "/v1/completions", "/chat/completions"];

type Shared = (Arc<Server>, Role);

/// The address that a person can use for this host and port.
pub fn address(host: IpAddr, port: u16) -> String {
    match host.is_unspecified() {
        true => format!("http://{}:{port}", host_name()),
        false => format!("http://{}", SocketAddr::new(host, port)),
    }
}

/// Opens a port and answers its requests. While another program uses the port, this tries again.
pub async fn listen(server: Arc<Server>, role: Role, host: IpAddr, port: u16) {
    loop {
        match open(host, port).await {
            Ok(listener) => {
                if server.board.change(|state| state.desk_mut(role).blocked.remove(&port)).is_some() {
                    tokio::spawn(server.clone().find_remote());
                }
                let app = Router::new().fallback(answer).with_state((server.clone(), role));
                let listener = listener.tap_io(|connection| {
                    let _ = connection.set_nodelay(true);
                });
                let _ = axum::serve(listener, app).await;
            }
            Err(problem) => {
                server.board.change(|state| state.desk_mut(role).blocked.insert(port, problem));
                sleep(Duration::from_secs(3)).await;
            }
        }
    }
}

async fn open(host: IpAddr, port: u16) -> Result<TcpListener, String> {
    // macOS lets two programs share a port if one of them uses all addresses. Then the
    // requests go to only one of them, so a port that answers is a port in use.
    let near = if host.is_unspecified() { Ipv4Addr::LOCALHOST.into() } else { host };
    let connection = timeout(Duration::from_millis(500), TcpStream::connect((near, port))).await;
    if !matches!(connection, Ok(Ok(_))) {
        match TcpListener::bind((host, port)).await {
            Ok(listener) => return Ok(listener),
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let mut look = Command::new("/usr/sbin/lsof");
    look.args(["-nP", "-sTCP:LISTEN", "-Fpc"]).arg(format!("-iTCP:{port}"));
    let text = look.output().await.map(|output| output.stdout).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let part = |letter| text.lines().find_map(|line| line.strip_prefix(letter)).unwrap_or("another program");
    Err(format!("{} uses it (process {})", part('c'), part('p')))
}

/// The address outside this Mac that `tailscale serve` gives to a port.
pub fn remote_address(status: &Value, port: u16) -> Option<String> {
    status["Web"].as_object()?.iter().find_map(|(name, site)| {
        let target = site["Handlers"]["/"]["Proxy"].as_str()?;
        let name = name.strip_suffix(":443").unwrap_or(name);
        target.trim_end_matches('/').ends_with(&format!(":{port}")).then(|| format!("https://{name}"))
    })
}

async fn answer(State((server, role)): State<Shared>, request: Request) -> Response {
    let headers = request.headers();
    let origin = headers.get(header::ORIGIN).cloned();
    let asked = headers.get(header::ACCESS_CONTROL_REQUEST_HEADERS).cloned();
    if let Some(origin) = &origin
        && !allows(&server.config().allowed_origins, origin)
    {
        let origin = String::from_utf8_lossy(origin.as_bytes());
        let text =
            format!("web pages from {origin} cannot call this model; add {origin} to allowed_origins in config.toml");
        return problem(StatusCode::FORBIDDEN, &text);
    }
    let mut response = match request.method() {
        &Method::OPTIONS => StatusCode::NO_CONTENT.into_response(),
        _ => route(&server, role, request).await,
    };
    if let Some(origin) = origin {
        let headers = response.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, POST, OPTIONS"));
        headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, asked.unwrap_or(HeaderValue::from_static("*")));
        headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    }
    response
}

/// An allowed address without a port allows each port.
fn allows(allowed: &[String], origin: &HeaderValue) -> bool {
    let Ok(origin) = origin.to_str() else { return false };
    allowed.iter().any(|allowed| {
        let port = origin.strip_prefix(allowed.as_str()).and_then(|rest| rest.strip_prefix(':'));
        allowed == "*" || origin == allowed || port.is_some_and(|port| port.parse::<u16>().is_ok())
    })
}

async fn route(server: &Arc<Server>, role: Role, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    match (&parts.method, path) {
        (&Method::GET, "/health") => return health(server, role),
        (&Method::GET, "/v1/models" | "/models") => return models(server, role),
        _ => {}
    }
    let other = match role {
        Role::System1 => path.ends_with("/completions"),
        Role::Inference => path == DECIDE,
    };
    if other {
        let to = server.board.read(|state| state.desk(role.other()).open_addresses().next().cloned());
        let to = to.unwrap_or_default();
        let text = format!("this port has the {} model; send this request to {to}{path}", role.title());
        return problem(StatusCode::NOT_FOUND, &text);
    }
    let Ok(body) = to_bytes(body, LARGEST << 20).await else {
        return problem(StatusCode::PAYLOAD_TOO_LARGE, &format!("the request is larger than {LARGEST} MB"));
    };
    match (&parts.method, role) {
        (&Method::POST, Role::System1) => decide(server, parts, body).await,
        (&Method::POST, Role::Inference) => write(server, parts, body).await,
        _ => match target(server, role).await {
            Ok(ready) => match send(server, &ready, &parts, body).await {
                Ok(answer) => pass(answer).await.0,
                Err(problem) => problem,
            },
            Err(problem) => problem,
        },
    }
}

/// Sends the questions to the System 1 model, one call at a time.
async fn decide(server: &Arc<Server>, parts: Head, body: Bytes) -> Response {
    #[derive(Deserialize)]
    struct Ask {
        #[serde(default)]
        questions: BTreeMap<String, IgnoredAny>,
    }
    let ask: Ask = match serde_json::from_slice(&body) {
        Ok(ask) => ask,
        Err(error) => return problem(StatusCode::BAD_REQUEST, &format!("the request is not correct JSON: {error}")),
    };
    let mut ticket = Ticket::new(server, Role::System1, ask.questions.len());
    let line = server.worker(Role::System1).turn.clone();
    let answer = async {
        target(server, Role::System1).await?;
        let turn = line.acquire_owned().await;
        let ready = target(server, Role::System1).await?;
        ticket.start(&ready.model);
        // The program works until the answer is complete, also when the client leaves. The next call waits for that.
        let shared = server.clone();
        let work = tokio::spawn(async move {
            let answer = match send(&shared, &ready, &parts, body).await {
                Ok(answer) => Ok(pass(answer).await),
                Err(problem) => Err(problem),
            };
            drop(turn);
            answer
        });
        work.await.unwrap_or_else(|_| Err(problem(StatusCode::INTERNAL_SERVER_ERROR, "the call stopped")))
    };
    let answer = answer.await;
    finish(&mut ticket, answer)
}

/// Sends a request to the inference model.
async fn write(server: &Arc<Server>, parts: Head, body: Bytes) -> Response {
    let mut ask: Map<String, Value> = match serde_json::from_slice(&body) {
        Ok(ask) => ask,
        Err(error) => return problem(StatusCode::BAD_REQUEST, &format!("the request is not correct JSON: {error}")),
    };
    let mut ticket = Ticket::new(server, Role::Inference, 0);
    let ready = match target(server, Role::Inference).await {
        Ok(ready) => ready,
        Err(problem) => return finish(&mut ticket, Err(problem)),
    };
    if ready.built_in
        && let Err((status, text)) = check(&parts, &ask)
    {
        return finish(&mut ticket, Err(problem(status, &text)));
    }
    ticket.start(&ready.model);

    // The client can use each model name. The answer contains the same name.
    let name = ask.get("model").and_then(Value::as_str);
    let name = name.unwrap_or(served_name(Role::Inference, &ready.model)).to_string();
    let mut body = body;
    let mut hide_usage = false;
    let mut in_one_piece = false;
    if ready.built_in {
        ask.insert("model".into(), BUILT_IN_NAME.into());
        // The program shows its progress only in a stream, and only a stream stops when the client leaves.
        // So it always writes a stream, and this server puts the parts together. The exception is an
        // answer with the probability of each word: the program gives this only in one piece.
        let has_odds = ask.get("logprobs") == Some(&true.into()) || ask.get("top_logprobs").is_some();
        in_one_piece = !has_odds && matches!(ask.get("stream"), None | Some(Value::Null | Value::Bool(false)));
        if in_one_piece {
            ask.insert("stream".into(), true.into());
        }
        if ask.get("stream") == Some(&Value::Bool(true)) {
            let options = ask.entry("stream_options").or_insert(Value::Null);
            if !options.is_object() {
                *options = json!({});
            }
            hide_usage = options["include_usage"] != true;
            options["include_usage"] = true.into();
        }
        body = serde_json::to_vec(&ask).unwrap_or_default().into();
    }

    let answer = match send(server, &ready, &parts, body).await {
        Ok(answer) => answer,
        Err(problem) => return finish(&mut ticket, Err(problem)),
    };
    let kind = answer.headers().get(header::CONTENT_TYPE).cloned();
    if !kind.as_ref().is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream")) {
        let (mut response, body) = pass(answer).await;
        let body = Bytes::from(replace(&body, &name));
        *response.body_mut() = Body::from(body.clone());
        return finish(&mut ticket, Ok((response, body)));
    }
    let mut relay = Relay {
        answer,
        events: Events::default(),
        ticket,
        name,
        hide_usage,
        whole: ready.built_in,
        parts: in_one_piece.then(Parts::default),
        broken: false,
    };
    if in_one_piece {
        while let Some(part) = relay.next().await {
            if let Err(text) = part {
                return problem(StatusCode::BAD_GATEWAY, &text);
            }
        }
        return json_answer(StatusCode::OK, relay.parts.unwrap_or_default().join(&relay.name));
    }
    let stream = futures_util::stream::unfold(relay, |mut relay| async { Some((relay.next().await?, relay)) });
    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

/// Refuses the requests that `mlx_lm.server` cannot answer. Some of them stop it for all other clients.
fn check(parts: &Head, ask: &Map<String, Value>) -> Result<(), (StatusCode, String)> {
    let path = parts.uri.path_and_query().map_or("/", |path| path.as_str());
    if !TEXT_PATHS.contains(&path) {
        let text = format!("there is no {path} here; use {} or {}", TEXT_PATHS[0], TEXT_PATHS[1]);
        return Err((StatusCode::NOT_FOUND, text));
    }
    let get = |name| ask.get(name).unwrap_or(&Value::Null);
    let has_prompt = path != TEXT_PATHS[1] || get("prompt").as_str().is_some_and(|text| !text.is_empty());
    let has_stop = match get("stop") {
        Value::Array(texts) => texts.iter().all(Value::is_string),
        stop => !stop.is_number() && *stop != true,
    };
    let mut bias = get("logit_bias").as_object().into_iter().flatten();
    let has_bias = bias.all(|(token, value)| token.trim().parse::<i64>().is_ok() && value.is_number());
    let has_seed = !get("seed").is_number() || get("seed").is_u64();
    let problem = match () {
        () if !has_prompt => "prompt must be one text that is not empty",
        () if !has_stop => "stop must be a text or a list of texts",
        () if !has_bias => "logit_bias must have the number of a token and a number in each entry",
        () if !has_seed => "seed must be a whole number, 0 or more",
        () => return Ok(()),
    };
    Err((StatusCode::BAD_REQUEST, problem.into()))
}

/// Ends the record of a call that has its complete answer.
fn finish(ticket: &mut Ticket, answer: Result<(Response, Bytes), Response>) -> Response {
    let (response, body) = match answer {
        Ok(answer) => answer,
        Err(problem) => {
            let reason = problem.extensions().get::<Reason>().map(|reason| reason.0.clone());
            ticket.end(End::Failed(reason.unwrap_or_default()));
            return problem;
        }
    };
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let status = response.status();
    if status.is_success() {
        let count = |names: [&str; 2]| names.iter().find_map(|name| body["usage"][name].as_u64()).unwrap_or(0);
        ticket.usage(count(["prompt_tokens", "input_tokens"]), count(["completion_tokens", "output_tokens"]));
        ticket.end(End::Done);
    } else {
        ticket.end(End::Failed(reason(&body).unwrap_or(status.to_string())));
    }
    response
}

/// An answer that comes token by token.
struct Relay {
    answer: reqwest::Response,
    events: Events,
    ticket: Ticket,
    name: String,
    hide_usage: bool,
    /// This is the built-in program: a complete answer ends with `[DONE]`.
    whole: bool,
    /// The parts of the answer, if the client wants it in one piece.
    parts: Option<Parts>,
    broken: bool,
}

impl Relay {
    async fn next(&mut self) -> Option<Result<Bytes, String>> {
        while !self.broken {
            let bytes = match self.answer.chunk().await {
                Ok(Some(bytes)) => bytes,
                end => {
                    let rest = std::mem::take(&mut self.events.rest);
                    if self.whole && !self.events.done || end.is_err() {
                        self.broken = true;
                        self.ticket.end(End::Failed("the model stopped during the answer".into()));
                        return Some(Err("the model stopped during the answer".into()));
                    }
                    self.ticket.end(End::Done);
                    return (self.whole && !rest.is_empty()).then(|| Ok(rest.into()));
                }
            };
            let mut out = Vec::new();
            for event in self.events.split(&bytes) {
                if let Some(parts) = &mut self.parts {
                    parts.add(&event.data);
                }
                if let Some(share) = event.progress() {
                    self.ticket.read(share);
                }
                if event.is_token() {
                    self.ticket.token();
                }
                if let Some(usage) = event.data["usage"].as_object() {
                    let count = |name| usage.get(name).and_then(Value::as_u64).unwrap_or(0);
                    self.ticket.usage(count("prompt_tokens"), count("completion_tokens"));
                    if self.hide_usage && event.data["choices"].as_array().is_some_and(Vec::is_empty) {
                        continue;
                    }
                }
                if event.is_done() {
                    // Some clients close the connection now, and that is correct.
                    self.ticket.end(End::Done);
                }
                out.extend(replace(&event.raw, &self.name));
            }
            if !self.whole {
                // The program of a user can have another form of stream. The client gets each byte at once.
                return Some(Ok(bytes));
            }
            if !out.is_empty() {
                return Some(Ok(out.into()));
            }
        }
        None
    }
}

/// Puts the parts of a stream together to the answer that `mlx_lm.server` gives without a stream.
#[derive(Default)]
struct Parts {
    /// The first part has the fields that stay the same.
    first: Value,
    text: String,
    reasoning: String,
    tools: Vec<Value>,
    finish: Value,
    usage: Value,
}

impl Parts {
    fn add(&mut self, part: &Value) {
        if self.first.is_null() {
            self.first = part.clone();
        }
        if part["usage"].is_object() {
            self.usage = part["usage"].clone();
        }
        let choice = &part["choices"][0];
        let delta = &choice["delta"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        self.text += &(text(&choice["text"]) + &text(&delta["content"]));
        self.reasoning += &text(&delta["reasoning"]);
        self.tools.extend(delta["tool_calls"].as_array().into_iter().flatten().cloned());
        if !choice["finish_reason"].is_null() {
            self.finish = choice["finish_reason"].clone();
        }
    }

    fn join(self, name: &str) -> Value {
        let mut answer = self.first;
        answer["model"] = name.into();
        let mut choice = json!({"index": 0, "finish_reason": self.finish});
        if answer["object"] == "chat.completion.chunk" {
            answer["object"] = "chat.completion".into();
            let text = Some(self.text).filter(|text| !text.is_empty());
            let mut message = json!({"role": "assistant", "content": text});
            if !self.reasoning.is_empty() {
                message["reasoning"] = self.reasoning.into();
            }
            let mut tools = self.tools;
            // The place in the list is a field of a stream only.
            tools.iter_mut().filter_map(Value::as_object_mut).for_each(|tool| drop(tool.remove("index")));
            if !tools.is_empty() {
                message["tool_calls"] = tools.into();
            }
            choice["message"] = message;
        } else {
            choice["text"] = self.text.into();
        }
        answer["choices"] = json!([choice]);
        answer["usage"] = self.usage;
        answer
    }
}

/// Cuts a stream of bytes into server-sent events.
#[derive(Default)]
pub struct Events {
    rest: Vec<u8>,
    done: bool,
}

pub struct Event {
    raw: Vec<u8>,
    data: Value,
}

impl Events {
    pub fn split(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.rest.extend(bytes);
        let mut events = Vec::new();
        while let Some(end) = end_of_event(&self.rest) {
            let raw: Vec<u8> = self.rest.drain(..end).collect();
            let data = data(&raw).and_then(|data| serde_json::from_slice(data).ok());
            let event = Event { raw, data: data.unwrap_or_default() };
            self.done |= event.is_done();
            events.push(event);
        }
        events
    }
}

/// The place after the first empty line. A line can end with `\n` or with `\r\n`.
fn end_of_event(bytes: &[u8]) -> Option<usize> {
    let mut ends = bytes.iter().enumerate().filter(|(_, byte)| **byte == b'\n').map(|(at, _)| at);
    let mut last = ends.next()?;
    ends.find_map(|at| {
        let is_empty = matches!(&bytes[last + 1..at], b"" | b"\r");
        last = at;
        is_empty.then_some(at + 1)
    })
}

/// The data of an event, without the name of the field.
fn data(event: &[u8]) -> Option<&[u8]> {
    event.split(|byte| *byte == b'\n').find_map(|line| line.strip_prefix(b"data:")).map(<[u8]>::trim_ascii)
}

impl Event {
    /// True if this event has text. `mlx_lm.server` sends one event for each token.
    pub fn is_token(&self) -> bool {
        self.data["choices"].as_array().into_iter().flatten().any(|choice| {
            let delta = &choice["delta"];
            [&choice["text"], &delta["content"], &delta["reasoning"], &delta["reasoning_content"], &delta["tool_calls"]]
                .iter()
                .any(|part| {
                    part.as_str().is_some_and(|text| !text.is_empty())
                        || part.as_array().is_some_and(|list| !list.is_empty())
                })
        })
    }

    fn is_done(&self) -> bool {
        data(&self.raw) == Some(b"[DONE]")
    }

    /// How much of the prompt the model read, from `: keepalive 512/4096`.
    fn progress(&self) -> Option<f32> {
        let text = std::str::from_utf8(self.raw.strip_prefix(b": keepalive ")?).ok()?;
        let (done, total) = text.trim().split_once('/')?;
        Some(done.parse::<f32>().ok()? / total.parse::<f32>().ok()?.max(1.0))
    }
}

/// Puts the name that the client used in place of the built-in name.
fn replace(body: &[u8], name: &str) -> Vec<u8> {
    let field = |name: &str| format!("\"model\": {}", Value::from(name));
    let old = field(BUILT_IN_NAME);
    match body.windows(old.len()).position(|part| part == old.as_bytes()) {
        Some(at) => [&body[..at], field(name).as_bytes(), &body[at + old.len()..]].concat(),
        None => body.to_vec(),
    }
}

/// The model program that answers. While the model starts, the request waits.
async fn target(server: &Arc<Server>, role: Role) -> Result<Ready, Response> {
    let mut target = server.worker(role).target.subscribe();
    let _ = timeout(START_TIME, target.wait_for(|target| *target != Target::Starting)).await;
    if let Target::Ready(ready) = target.borrow().clone() {
        return Ok(ready);
    }
    let title = role.title();
    let text = server.board.read(|state| match &state.desk(role).status {
        Status::Empty => format!("no {title} model is chosen; open mlx-console to choose one"),
        Status::Failed(reason) => format!("the {title} model does not run: {reason}"),
        Status::Stopped | Status::Stopping => format!("the {title} model is stopped; open mlx-console to start it"),
        _ => format!("the {title} model starts now; try again in a moment"),
    });
    Err(problem(StatusCode::SERVICE_UNAVAILABLE, &text))
}

async fn send(server: &Server, ready: &Ready, parts: &Head, body: Bytes) -> Result<reqwest::Response, Response> {
    let path = parts.uri.path_and_query().map_or("/", |path| path.as_str());
    let mut headers = parts.headers.clone();
    for name in [
        header::HOST,
        header::ORIGIN,
        header::CONNECTION,
        header::CONTENT_LENGTH,
        header::TRANSFER_ENCODING,
        header::ACCEPT_ENCODING,
        header::EXPECT,
    ] {
        headers.remove(name);
    }
    let ask = server.http.request(parts.method.clone(), format!("{}{path}", ready.address));
    let answer = ask.headers(headers).body(body).send().await;
    answer.map_err(|_| problem(StatusCode::SERVICE_UNAVAILABLE, "the model program gave no answer to this request"))
}

/// The complete answer of a model program.
async fn pass(answer: reqwest::Response) -> (Response, Bytes) {
    let status = answer.status();
    let kind = answer.headers().get(header::CONTENT_TYPE).cloned();
    let Ok(body) = answer.bytes().await else {
        let text = "the model stopped during the answer";
        return (problem(StatusCode::BAD_GATEWAY, text), Bytes::from(json!({"error": text}).to_string()));
    };
    let mut headers = HeaderMap::new();
    headers.extend(kind.map(|kind| (header::CONTENT_TYPE, kind)));
    ((status, headers, body.clone()).into_response(), body)
}

fn health(server: &Server, role: Role) -> Response {
    if let Target::Ready(ready) = &*server.worker(role).target.borrow() {
        return json_answer(StatusCode::OK, json!({"status": "ok", "model": served_name(role, &ready.model)}));
    }
    let status = server.board.read(|state| match &state.desk(role).status {
        Status::Empty => json!({"status": "empty"}),
        Status::Failed(reason) => json!({"status": "failed", "reason": reason}),
        Status::Stopped | Status::Stopping => json!({"status": "stopped"}),
        _ => json!({"status": "loading"}),
    });
    json_answer(StatusCode::SERVICE_UNAVAILABLE, status)
}

fn models(server: &Server, role: Role) -> Response {
    let mut list = Vec::new();
    if let Target::Ready(ready) = &*server.worker(role).target.borrow() {
        list.push(json!({"id": served_name(role, &ready.model), "object": "model", "created": 0, "owned_by": "local"}));
    }
    json_answer(StatusCode::OK, json!({"object": "list", "data": list}))
}

/// The model name in the answers.
pub fn served_name(role: Role, id: &str) -> &str {
    match role {
        Role::Inference if !id.starts_with('/') => id,
        _ => short_name(id),
    }
}

/// The text of a problem, kept with the response for the record of the call.
#[derive(Clone)]
struct Reason(String);

fn problem(status: StatusCode, text: &str) -> Response {
    let mut response = json_answer(status, json!({"error": {"message": text}}));
    if status == StatusCode::SERVICE_UNAVAILABLE {
        response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
    }
    response.extensions_mut().insert(Reason(text.to_string()));
    response
}

fn json_answer(status: StatusCode, body: Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

/// The text of the problem in an answer of a model program.
pub fn reason(body: &Value) -> Option<String> {
    let error = &body["error"];
    error["message"].as_str().or(error.as_str()).map(str::to_string)
}

fn host_name() -> String {
    let mut name = [0_u8; 256];
    // SAFETY: the call writes at most the size of `name`, and the last byte stays 0.
    unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) };
    let end = name.iter().position(|byte| *byte == 0).unwrap_or(0);
    String::from_utf8_lossy(&name[..end]).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_allowed_address_covers_its_ports_only() {
        let allowed = ["http://localhost".to_string(), "https://my.app:8443".to_string()];
        let check = |origin: &str| allows(&allowed, &HeaderValue::from_str(origin).unwrap());
        assert!(check("http://localhost"));
        assert!(check("http://localhost:3000"));
        assert!(check("https://my.app:8443"));
        for bad in
            ["http://localhost.evil.com", "http://localhost:80.evil.com", "https://localhost", "https://my.app", "null"]
        {
            assert!(!check(bad), "{bad}");
        }
        assert!(allows(&["*".to_string()], &HeaderValue::from_static("https://any.site")));
    }

    #[test]
    fn a_stream_is_cut_at_the_events_and_not_at_the_packets() {
        let mut events = Events::default();
        assert_eq!(events.split(b"data: {\"choices\": [{\"delta\": {\"content\": \"h").len(), 0);
        let found = events.split(b"i\"}}]}\n\n: keepalive 512/2048\n\ndata: [DO");
        assert_eq!(found.len(), 2);
        assert!(found[0].is_token() && !found[1].is_token());
        assert_eq!(found[1].progress(), Some(0.25));
        assert!(!events.done);
        assert!(events.split(b"NE]\n\n")[0].is_done() && events.done);
    }

    #[test]
    fn text_in_each_form_is_a_token() {
        let token = |json: &str| Events::default().split(format!("data: {json}\n\n").as_bytes())[0].is_token();
        assert!(token(r#"{"choices": [{"text": "a"}]}"#));
        assert!(token(r#"{"choices": [{"delta": {"role": "assistant", "reasoning": "a"}}]}"#));
        assert!(token(r#"{"choices": [{"delta": {"tool_calls": [{"id": 1}]}}]}"#));
        assert!(!token(r#"{"choices": [{"delta": {"content": ""}, "finish_reason": "stop"}]}"#));
        assert!(!token(r#"{"choices": [], "usage": {"prompt_tokens": 1}}"#));
    }

    #[test]
    fn the_model_name_changes_only_in_its_own_field() {
        let body = br#"{"id": 1, "model": "default_model", "text": "\"model\": \"default_model\""}"#;
        let new = String::from_utf8(replace(body, "mine")).unwrap();
        assert_eq!(new, r#"{"id": 1, "model": "mine", "text": "\"model\": \"default_model\""}"#);
    }

    #[test]
    fn tailscale_gives_the_remote_address() {
        let status = json!({"Web": {
            "mac.net.ts.net:8443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:8001"}}},
            "mac.net.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:8003"}}},
        }});
        assert_eq!(remote_address(&status, 8001).as_deref(), Some("https://mac.net.ts.net:8443"));
        assert_eq!(remote_address(&status, 8003).as_deref(), Some("https://mac.net.ts.net"));
        assert_eq!(remote_address(&status, 800), None);
        assert_eq!(remote_address(&json!({}), 8001), None);
    }
}
