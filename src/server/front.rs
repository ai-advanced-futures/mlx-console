//! The addresses that other programs call.

use super::Server;
use super::calls::Ticket;
use super::life::{Ready, Target};
use super::stream::{BUILT_IN_NAME, Form, News, Stream, replace};
use crate::proto::{End, Role, Status, short_name};
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::request::Parts as Head;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::serve::ListenerExt;
use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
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
/// The time between two looks at a port that another program uses. The tests do not wait that long.
const LOOK_AGAIN: Duration = Duration::from_millis(if cfg!(debug_assertions) { 300 } else { 3000 });
const STOPPED: &str = "the model stopped during the answer";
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
                sleep(LOOK_AGAIN).await;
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
        _ => route(&server, role, request).await.unwrap_or_else(|problem| problem),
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

/// Answers a request. The error is an answer, too: it tells the problem.
async fn route(server: &Arc<Server>, role: Role, request: Request) -> Result<Response, Response> {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path();
    match (&parts.method, path) {
        (&Method::GET | &Method::HEAD, "/health") => return Ok(health(server, role)),
        (&Method::GET | &Method::HEAD, "/v1/models" | "/models") => return Ok(models(server, role)),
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
        return Err(problem(StatusCode::NOT_FOUND, &text));
    }
    let Ok(body) = to_bytes(body, LARGEST << 20).await else {
        return Err(problem(StatusCode::PAYLOAD_TOO_LARGE, &format!("the request is larger than {LARGEST} MB")));
    };
    match (&parts.method, role) {
        (&Method::POST, Role::System1) => decide(server, parts, body).await,
        (&Method::POST, Role::Inference) => write(server, parts, body).await,
        _ => {
            let ready = target(server, role).await?;
            Ok(pass(send(server, &ready, &parts, body).await?).await.0)
        }
    }
}

/// The JSON of a request.
fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, Response> {
    let wrong = |error| problem(StatusCode::BAD_REQUEST, &format!("the request is not correct JSON: {error}"));
    serde_json::from_slice(body).map_err(wrong)
}

/// Sends the questions to the System 1 model, one call at a time.
async fn decide(server: &Arc<Server>, parts: Head, body: Bytes) -> Result<Response, Response> {
    #[derive(Deserialize)]
    struct Ask {
        #[serde(default)]
        questions: BTreeMap<String, IgnoredAny>,
    }
    let ask: Ask = read(&body)?;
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
            let _turn = turn;
            Ok(pass(send(&shared, &ready, &parts, body).await?).await)
        });
        work.await.unwrap_or_else(|_| Err(problem(StatusCode::INTERNAL_SERVER_ERROR, "the call stopped")))
    };
    let answer = answer.await;
    finish(&mut ticket, answer)
}

/// Sends a request to the inference model.
async fn write(server: &Arc<Server>, parts: Head, body: Bytes) -> Result<Response, Response> {
    let mut ask: Map<String, Value> = read(&body)?;
    let mut ticket = Ticket::new(server, Role::Inference, 0);
    let ready = target(server, Role::Inference).await.map_err(|problem| fail(&mut ticket, problem))?;
    if ready.built_in {
        check(path(&parts), &ask).map_err(|(status, text)| fail(&mut ticket, problem(status, &text)))?;
    }
    ticket.start(&ready.model);

    // The client can use each model name. The answer contains the same name.
    let name = ask.get("model").and_then(Value::as_str);
    let name = name.unwrap_or(served_name(Role::Inference, &ready.model)).to_string();
    let mut body = body;
    let mut form = Form::AsItIs;
    if ready.built_in {
        form = prepare(&mut ask);
        body = serde_json::to_vec(&ask).unwrap_or_default().into();
    }

    let answer = send(server, &ready, &parts, body).await.map_err(|problem| fail(&mut ticket, problem))?;
    let kind = answer.headers().get(header::CONTENT_TYPE).cloned();
    if !kind.as_ref().is_some_and(|kind| kind.as_bytes().starts_with(b"text/event-stream")) {
        let (mut response, body) = pass(answer).await;
        let body = Bytes::from(replace(&body, &name));
        *response.body_mut() = Body::from(body.clone());
        return finish(&mut ticket, Ok((response, body)));
    }
    let in_one_piece = form == Form::OnePiece;
    let mut relay = Relay { answer, stream: Stream::new(name, form), ticket, broken: false };
    if in_one_piece {
        while let Some(part) = relay.next().await {
            part.map_err(|text| problem(StatusCode::BAD_GATEWAY, &text))?;
        }
        return Ok(json_answer(StatusCode::OK, relay.stream.join()));
    }
    let stream = futures_util::stream::unfold(relay, |mut relay| async { Some((relay.next().await?, relay)) });
    let mut response = Response::new(Body::from_stream(stream));
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(response)
}

/// Makes the request for `mlx_lm.server`, and tells which answer the client wants.
fn prepare(ask: &mut Map<String, Value>) -> Form {
    ask.insert("model".into(), BUILT_IN_NAME.into());
    // The program shows its progress only in a stream, and only a stream stops when the client leaves.
    // So it always writes a stream, and this server puts the parts together. The exception is an
    // answer with the probability of each word: the program gives this only in one piece.
    let has_odds = ask.get("logprobs") == Some(&true.into()) || ask.get("top_logprobs").is_some();
    let in_one_piece = ask.get("stream").is_none_or(|stream| [Value::Null, false.into(), 0.into()].contains(stream));
    if in_one_piece && has_odds {
        return Form::Events { usage: true };
    }
    ask.insert("stream".into(), true.into());
    let options = ask.entry("stream_options").or_insert(Value::Null);
    if !options.is_object() {
        *options = json!({});
    }
    let usage = options["include_usage"] == true;
    options["include_usage"] = true.into();
    if in_one_piece { Form::OnePiece } else { Form::Events { usage } }
}

/// Refuses the requests that `mlx_lm.server` cannot answer. Some of them stop it for all other clients.
fn check(path: &str, ask: &Map<String, Value>) -> Result<(), (StatusCode, String)> {
    if !TEXT_PATHS.contains(&path) {
        let text = format!("there is no {path} here; use {} or {}", TEXT_PATHS[0], TEXT_PATHS[1]);
        return Err((StatusCode::NOT_FOUND, text));
    }
    let get = |name| ask.get(name).unwrap_or(&Value::Null);
    let is_message = |message: &Value| message["role"].is_string();
    let has_messages =
        path != TEXT_PATHS[0] || get("messages").as_array().is_some_and(|all| all.iter().all(is_message));
    let has_prompt = path != TEXT_PATHS[1] || get("prompt").as_str().is_some_and(|text| !text.is_empty());
    let has_stop = match get("stop") {
        Value::Array(texts) => texts.iter().all(Value::is_string),
        stop => !stop.is_number() && *stop != true,
    };
    let mut bias = get("logit_bias").as_object().into_iter().flatten();
    let has_bias = bias.all(|(token, value)| token.trim().parse::<i64>().is_ok() && value.is_number());
    let has_seed = !get("seed").is_number() || get("seed").is_u64();
    let problem = match () {
        () if !has_messages => "messages must be a list of objects, each with a role",
        () if !has_prompt => "prompt must be one text that is not empty",
        () if !has_stop => "stop must be a text or a list of texts",
        () if !has_bias => "logit_bias must have the number of a token and a number in each entry",
        () if !has_seed => "seed must be a whole number, 0 or more",
        () => return Ok(()),
    };
    Err((StatusCode::BAD_REQUEST, problem.into()))
}

/// Ends the record of a call that the model program did not answer.
fn fail(ticket: &mut Ticket, problem: Response) -> Response {
    let reason = problem.extensions().get::<Reason>().map(|reason| reason.0.clone());
    ticket.end(End::Failed(reason.unwrap_or_default()));
    problem
}

/// Ends the record of a call that has its complete answer.
fn finish(ticket: &mut Ticket, answer: Result<(Response, Bytes), Response>) -> Result<Response, Response> {
    let (response, body) = answer.map_err(|problem| fail(ticket, problem))?;
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let status = response.status();
    if status.is_success() {
        ticket.hear(News::Usage(body["usage"].clone()));
        ticket.end(End::Done);
    } else {
        ticket.end(End::Failed(reason(&body).unwrap_or(status.to_string())));
    }
    Ok(response)
}

/// An answer that comes token by token.
struct Relay {
    answer: reqwest::Response,
    stream: Stream,
    ticket: Ticket,
    broken: bool,
}

impl Relay {
    async fn next(&mut self) -> Option<Result<Bytes, String>> {
        while !self.broken {
            match self.answer.chunk().await {
                Ok(Some(bytes)) => {
                    let out = self.stream.take(bytes, |news| self.ticket.hear(news));
                    if !out.is_empty() {
                        return Some(Ok(out));
                    }
                }
                Ok(None) if self.stream.is_complete() => {
                    self.ticket.end(End::Done);
                    return None;
                }
                _ => {
                    self.broken = true;
                    self.ticket.end(End::Failed(STOPPED.into()));
                    return Some(Err(STOPPED.into()));
                }
            }
        }
        None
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

/// The address without the host, as the client wrote it.
fn path(parts: &Head) -> &str {
    parts.uri.path_and_query().map_or("/", |path| path.as_str())
}

async fn send(server: &Server, ready: &Ready, parts: &Head, body: Bytes) -> Result<reqwest::Response, Response> {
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
    let ask = server.http.request(parts.method.clone(), format!("{}{}", ready.address, path(parts)));
    let answer = ask.headers(headers).body(body).send().await;
    answer.map_err(|_| problem(StatusCode::SERVICE_UNAVAILABLE, "the model program gave no answer to this request"))
}

/// The complete answer of a model program.
async fn pass(answer: reqwest::Response) -> (Response, Bytes) {
    let status = answer.status();
    let kind = answer.headers().get(header::CONTENT_TYPE).cloned();
    let Ok(body) = answer.bytes().await else {
        return (problem(StatusCode::BAD_GATEWAY, STOPPED), Bytes::from(json!({"error": STOPPED}).to_string()));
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
    fn requests_that_stop_the_program_do_not_go_to_it() {
        let (chat, text) = (TEXT_PATHS[0], TEXT_PATHS[1]);
        let check = |path: &str, mut ask: Value| {
            let ask = ask.as_object_mut().unwrap();
            if path == chat {
                ask.entry("messages").or_insert(json!([{"role": "user", "content": "a"}, {"role": "assistant"}]));
            }
            check(path, ask).map_err(|(_, text)| text)
        };
        for (path, ask, reason) in [
            (chat, json!({"messages": null}), "messages must be a list"),
            (chat, json!({"messages": "a"}), "messages must be a list"),
            (chat, json!({"messages": ["a"]}), "messages must be a list"),
            (chat, json!({"messages": [{"content": "a"}]}), "messages must be a list"),
            (text, json!({}), "prompt must be one text"),
            (text, json!({"prompt": ""}), "prompt must be one text"),
            (text, json!({"prompt": ["a"]}), "prompt must be one text"),
            (chat, json!({"stop": [1]}), "stop must be a text"),
            (chat, json!({"stop": 5}), "stop must be a text"),
            (chat, json!({"stop": true}), "stop must be a text"),
            (chat, json!({"logit_bias": {"9223372036854775808": 1}}), "logit_bias must have"),
            (chat, json!({"logit_bias": {"5": null}}), "logit_bias must have"),
            (chat, json!({"seed": -1}), "seed must be a whole number"),
            (chat, json!({"seed": 1.5}), "seed must be a whole number"),
            ("/v1/embeddings", json!({"input": "a"}), "there is no /v1/embeddings here"),
        ] {
            assert!(check(path, ask.clone()).is_err_and(|text| text.starts_with(reason)), "{path} {ask}");
        }
        for ask in [
            json!({"stop": ["a", ""], "seed": 5}),
            json!({"stop": null, "seed": null, "logit_bias": null}),
            json!({"stop": "a", "logit_bias": {" 5 ": -100}}),
        ] {
            assert_eq!(check(chat, ask), Ok(()));
        }
        assert_eq!(check(text, json!({"prompt": "a"})), Ok(()));
    }

    #[test]
    fn the_program_always_writes_a_stream_with_its_numbers() {
        let form = |mut ask: Value| {
            let form = prepare(ask.as_object_mut().unwrap());
            assert_eq!(ask["model"], BUILT_IN_NAME);
            let is_stream = ask["stream"] == true && ask["stream_options"]["include_usage"] == true;
            assert!(is_stream || ask["logprobs"] == true, "{ask}");
            (form, ask)
        };
        for ask in [json!({}), json!({"stream": false}), json!({"stream": null}), json!({"stream": 0})] {
            assert_eq!(form(ask).0, Form::OnePiece);
        }
        assert_eq!(form(json!({"stream": true})).0, Form::Events { usage: false });
        assert_eq!(form(json!({"stream": true, "stream_options": 5})).0, Form::Events { usage: false });
        let (wants, ask) = form(json!({"stream": true, "stream_options": {"include_usage": true, "more": 1}}));
        assert_eq!((wants, &ask["stream_options"]["more"]), (Form::Events { usage: true }, &json!(1)));
        // The program gives the probability of each word only in one piece.
        let (_, ask) = form(json!({"model": "mine", "logprobs": true}));
        assert_eq!(ask, json!({"model": BUILT_IN_NAME, "logprobs": true}));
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
