//! Requests: their way to a model, the answers, and the record of the calls.

use crate::stage::proto::Role::{Inference, System1};
use crate::stage::proto::{End, Order, Role, Status};
use crate::stage::{CHAT, DECIDE, World, http, question, talk, until};
use futures_util::future::join_all;
use serde_json::{Value, json};
use std::fs;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::sleep;

#[tokio::test]
async fn decisions_run_one_at_a_time_in_order() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({"decide_ms": 60}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;

    let long = "x".repeat(80_000);
    let calls = (0..6).map(|number| world.post(System1, DECIDE, question(&format!("{number}{long}"))));
    let start = Instant::now();
    let health = async {
        sleep(Duration::from_millis(100)).await;
        let ask = Instant::now();
        assert_eq!(world.get(System1, "/health").await.0, 200);
        assert!(ask.elapsed() < Duration::from_millis(50), "the health check waits for the model");
    };
    let (answers, ()) = tokio::join!(join_all(calls), health);
    assert!(answers.iter().all(|(status, body)| *status == 200 && body["usage"]["latency_ms"] == 60));
    assert!(start.elapsed() >= Duration::from_millis(360), "two calls ran at the same time");

    let state = link.wait("all calls are complete", |state| state.system1.calls.len() == 6).await;
    assert!(state.system1.running.is_empty());
    let waits: Vec<u64> = state.system1.calls.iter().map(|call| call.wait).collect();
    assert!(waits.is_sorted() && waits[5] >= 250, "{waits:?}");
    for call in &state.system1.calls {
        assert_eq!((call.questions, call.tokens_in, &call.end), (1, 12, &End::Done));
        assert!((55..150).contains(&call.took), "{call:?}");
    }
    let log = world.log(System1);
    assert_eq!(log.lines().filter(|line| line.contains(" call answered")).count(), 6, "{log}");
    let measured = state.model("org/judge").unwrap().measured;
    let took: Vec<f32> = state.system1.calls.iter().map(|call| call.took as f32).collect();
    let usual = took.iter().sum::<f32>() / 6.0;
    assert!(measured.requests == 6 && (measured.decision - usual).abs() < 0.1, "{measured:?}, not {usual}");
}

#[tokio::test]
async fn a_client_that_leaves_the_line_does_not_use_the_model() {
    let mut world = World::new();
    let folder = world.model("org/judge", "laya", 1000, json!({"hold_on": "first"}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;

    let others = async {
        link.wait("the first call works", |state| state.system1.running.iter().any(|call| call.started)).await;
        tokio::select! {
            _ = world.post(System1, DECIDE, question("gone")) => panic!("two calls ran at the same time"),
            _ = link.wait("the second call waits", |state| state.system1.running.len() == 2) => {}
        }
        link.wait("the second client leaves", |state| state.system1.calls.len() == 1).await;
        fs::write(folder.join("go"), "").unwrap();
        world.post(System1, DECIDE, question("third")).await
    };
    let (first, third) = tokio::join!(world.post(System1, DECIDE, question("first")), others);
    assert_eq!((first.0, third.0), (200, 200));
    let state = link.wait("three calls", |state| state.system1.calls.len() == 3).await;
    let ends: Vec<&End> = state.system1.calls.iter().map(|call| &call.end).collect();
    assert_eq!(ends, [&End::Left, &End::Done, &End::Done]);
    let log = world.log(System1);
    assert!(log.contains("asked: first") && log.contains("asked: third") && !log.contains("asked: gone"), "{log}");
}

#[tokio::test]
async fn many_connections_at_once_are_not_refused() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;
    let answers = join_all((0..200).map(|_| world.post(System1, DECIDE, question("a")))).await;
    assert!(answers.iter().all(|(status, _)| *status == 200));
}

#[tokio::test]
async fn bad_requests_get_a_clear_answer() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({}));
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;
    link.choose(Inference, "org/writer").await;

    let text = |body: &Value| body["error"]["message"].as_str().unwrap_or_default().to_string();
    let (status, body) = world.post(System1, DECIDE, json!({"state": "a"})).await;
    assert_eq!((status, text(&body).as_str()), (400, "at least one question is required"));
    let answer = http().post(world.url(System1, DECIDE)).body("{no").send().await.unwrap();
    assert_eq!(answer.status(), 400);
    let answer = http().post(world.url(Inference, CHAT)).body("[1]").send().await.unwrap();
    assert_eq!(answer.status(), 400);
    let large = http().post(world.url(System1, DECIDE)).body(vec![b' '; (64 << 20) + 1]).send().await;
    assert!(large.is_err() || large.unwrap().status() == 413);

    // Some programs ask only for the head of the health page.
    assert_eq!(http().head(world.url(Inference, "/health")).send().await.unwrap().status(), 200);

    // A request at the port of the other model tells the correct address.
    let (status, body) = world.post(System1, CHAT, talk(false, 1)).await;
    assert_eq!(status, 404);
    assert!(text(&body).contains(&world.url(Inference, CHAT)), "{body}");
    let (status, body) = world.post(Inference, DECIDE, question("a")).await;
    assert_eq!(status, 404);
    assert!(text(&body).contains(&world.url(System1, DECIDE)), "{body}");
    let state = link.wait("the calls", |state| state.system1.calls.len() == 1).await;
    assert_eq!(state.system1.calls[0].end, End::Failed("at least one question is required".into()));
}

#[tokio::test]
async fn text_arrives_token_by_token_with_the_name_of_the_client() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 400}));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;

    let mut answer = http().post(world.url(Inference, CHAT)).body(talk(true, 100).to_string()).send().await.unwrap();
    assert_eq!(answer.headers()["content-type"], "text/event-stream");
    let start = Instant::now();
    let mut text = String::new();
    let mut first = None;
    while let Some(part) = answer.chunk().await.unwrap() {
        text += std::str::from_utf8(&part).unwrap();
        if text.contains("data: ") {
            first.get_or_insert(start.elapsed());
        }
    }
    assert!(first.unwrap() < Duration::from_millis(150), "the first token came after {first:?}");
    assert!(start.elapsed() > Duration::from_millis(240));
    assert_eq!(text.matches("\"model\": \"any-name\"").count(), 101, "{text}");
    assert!(!text.contains("default_model") && !text.contains("usage"), "{text}");
    assert!(text.ends_with("data: [DONE]\n\n"));

    let state = link.wait("the call is complete", |state| state.inference.calls.len() == 1).await;
    let call = &state.inference.calls[0];
    assert_eq!((call.tokens_in, call.tokens_out, &call.end), (20, 100, &End::Done));
    assert!((200.0..=410.0).contains(&call.speed), "{call:?}");
    assert!(call.first.unwrap() < 150);
    let state = link.wait("the speed goes to 0 at the end", |state| state.inference.speed == 0.0).await;
    assert!(state.inference.flow.len() >= 2 && state.inference.flow.back() == Some(&0.0), "{:?}", state.inference.flow);

    // A client that asks for the usage gets it.
    let mut ask = talk(true, 3);
    ask["stream_options"] = json!({"include_usage": true});
    let answer = http().post(world.url(Inference, CHAT)).body(ask.to_string()).send().await.unwrap();
    assert!(answer.text().await.unwrap().contains("\"completion_tokens\":3"));

    // One piece of text without a stream.
    let (status, body) = world.post(Inference, CHAT, talk(false, 5)).await;
    let usage = json!({"prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25});
    let message = json!({"role": "assistant", "content": "0 1 2 3 4 "});
    let answer = json!({"id": "1", "object": "chat.completion", "model": "any-name", "created": 5, "usage": usage,
        "choices": [{"index": 0, "finish_reason": "length", "message": message}]});
    assert_eq!((status, &body), (200, &answer));
    let state = link.wait("the third call", |state| state.inference.calls.len() == 3).await;
    assert_eq!((state.inference.calls[2].tokens_out, state.inference.calls[2].first.is_some()), (5, true));
    // The program gives the probability of each word only in one piece.
    let mut ask = talk(false, 5);
    ask["logprobs"] = json!(true);
    let (_, body) = world.post(Inference, CHAT, ask).await;
    assert_eq!((&body["model"], &body["choices"][0]["message"]["content"]), (&json!("any-name"), &json!("hi")));
    let (_, list) = world.get(Inference, "/v1/models").await;
    assert_eq!(list["data"][0]["id"], "org/writer");
}

#[tokio::test]
async fn the_model_stops_when_the_client_leaves() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 400}));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    let mut answer = http().post(world.url(Inference, CHAT)).body(talk(true, 3000).to_string()).send().await.unwrap();
    answer.chunk().await.unwrap();
    link.wait("tokens arrive", |state| state.inference.running.first().is_some_and(|call| call.tokens_out > 10)).await;
    drop(answer);
    let state = link.wait("the call ends", |state| state.inference.calls.len() == 1).await;
    assert_eq!(state.inference.calls[0].end, End::Left);
    until("the program stops", || world.log(Inference).contains("the client is gone")).await;

    // The same for a client that wants the answer in one piece.
    tokio::select! {
        _ = world.post(Inference, CHAT, talk(false, 3000)) => panic!("3000 tokens came too early"),
        _ = link.wait("tokens arrive again", |state| state.inference.running.iter().any(|call| call.tokens_out > 10)) => {}
    }
    let state = link.wait("the second call ends", |state| state.inference.calls.len() == 2).await;
    assert_eq!(state.inference.calls[1].end, End::Left);
    until("the program stops again", || world.log(Inference).matches("the client is gone").count() == 2).await;
}

#[tokio::test]
async fn requests_that_the_program_cannot_take_get_the_reason() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    // The unit tests have the other requests of this kind.
    let bad = [(CHAT, json!({"seed": -1}), 400), ("/v1/embeddings", json!({"input": "a"}), 404)];
    for (path, ask, status) in bad {
        let (got, body) = world.post(Inference, path, ask).await;
        assert!(got == status && body["error"]["message"].is_string(), "{body}");
    }
    assert_eq!(world.post(Inference, CHAT, talk(false, 1)).await.0, 200);
    // The list shows the refused requests, too, each with its reason.
    let state = link.wait("all calls", |state| state.inference.calls.len() == 3).await;
    let is_refused = |end: &End| matches!(end, End::Failed(reason) if !reason.is_empty());
    assert_eq!(state.inference.calls.iter().filter(|call| is_refused(&call.end)).count(), 2);
}

#[tokio::test]
async fn a_request_waits_while_the_model_starts() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({"load_ms": 600}));
    world.model("org/writer", "qwen3", 1000, json!({"load_ms": 600, "speed": 1000}));
    let mut link = world.start().await;
    for (role, model) in [(System1, "org/judge"), (Inference, "org/writer")] {
        link.order(Order::Choose { role, model: Some(model.into()) }).await;
        link.wait("the model loads", |state| matches!(state.desk(role).status, Status::Loading(_))).await;
    }
    assert_eq!(world.get(Inference, "/health").await, (503, json!({"status": "loading"})));
    let answers = tokio::join!(
        world.post(System1, DECIDE, question("a")),
        world.post(System1, DECIDE, question("b")),
        world.post(Inference, CHAT, talk(false, 2)),
    );
    assert_eq!((answers.0.0, answers.1.0, answers.2.0), (200, 200, 200));
}

#[tokio::test]
async fn a_stream_of_another_program_passes_as_it_is() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 100, "is_foreign": true}));
    let command = r#"command = ["~/python", "vlm", "--model", "{model}", "--port", "{port}"]"#;
    world.edit(&world.config().replace("[runtime]", &format!("{command}\n[runtime]")));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    let start = Instant::now();
    let mut answer = http().post(world.url(Inference, CHAT)).body(talk(true, 40).to_string()).send().await.unwrap();
    let first = answer.chunk().await.unwrap().unwrap();
    assert!(start.elapsed() < Duration::from_millis(150), "the first bytes came after {:?}", start.elapsed());
    let mut text = String::from_utf8(first.to_vec()).unwrap();
    while let Some(part) = answer.chunk().await.unwrap() {
        text += std::str::from_utf8(&part).unwrap();
    }
    assert_eq!(text.matches("\r\n\r\n").count(), 41, "{text}");
    assert!(text.ends_with("\r\n\r\n") && text.contains("default_model"), "{text}");
    let state = link.wait("the call", |state| state.inference.calls.len() == 1).await;
    let call = &state.inference.calls[0];
    assert_eq!((call.tokens_out, &call.end), (40, &End::Done));
    assert!((60.0..=105.0).contains(&call.speed), "{call:?}");
}

#[tokio::test]
async fn only_allowed_web_pages_can_call_a_model() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;
    let ask = |origin: &str| {
        http().post(world.url(System1, DECIDE)).header("origin", origin).body(question("a").to_string()).send()
    };
    let answer = ask("http://localhost:5173").await.unwrap();
    assert_eq!(
        (answer.status().as_u16(), &answer.headers()["access-control-allow-origin"]),
        (200, &"http://localhost:5173".parse().unwrap())
    );
    assert_eq!(ask("https://evil.example").await.unwrap().status(), 403);
    let first = http()
        .request(reqwest::Method::OPTIONS, world.url(System1, DECIDE))
        .header("origin", "http://localhost:5173")
        .header("access-control-request-headers", "authorization, content-type")
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 204);
    assert_eq!(first.headers()["access-control-allow-headers"], "authorization, content-type");
}

/// Numbers that look random. Each run has the same ones.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % count
    }
}

/// One answer at the start of these bytes: the status, the body, and the length. `None` if it is not complete.
fn first_answer(bytes: &[u8], is_end: bool) -> Option<(u16, String, usize)> {
    let start = bytes.windows(4).position(|part| part == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&bytes[..start]).to_lowercase();
    let status = head.split(' ').nth(1)?.parse().ok()?;
    let mut at = start;
    let mut body = Vec::new();
    if let Some(length) = head.split_once("content-length: ").map(|(_, rest)| rest.lines().next().unwrap()) {
        at += length.parse::<usize>().unwrap();
        body.extend(bytes.get(start..at)?);
    } else if head.contains("transfer-encoding: chunked") {
        loop {
            let line = bytes.get(at..)?.windows(2).position(|part| part == b"\r\n")?;
            let size = usize::from_str_radix(std::str::from_utf8(&bytes[at..at + line]).unwrap(), 16).unwrap();
            body.extend(bytes.get(at + line + 2..at + line + 2 + size)?);
            at += line + size + 4;
            if size == 0 {
                break;
            }
        }
    } else if status != 100 {
        body.extend(is_end.then_some(&bytes[start..])?);
        at = bytes.len();
    }
    (bytes.len() >= at).then(|| (status, String::from_utf8(body).unwrap(), at))
}

/// A client that sends its requests in one of the odd ways that HTTP allows. It can leave at each moment.
/// `answers` gets the number of each request that has its complete and correct answer.
async fn odd_client(world: &World, role: Role, number: usize, answers: &Mutex<Vec<usize>>) {
    let mut dice = Dice(number as u64);
    let is_old = dice.roll(4) == 0;
    let has_pipe = dice.roll(3) == 0;
    let numbers: Vec<usize> = (0..if is_old { 1 } else { 1 + dice.roll(3) }).map(|more| number + more).collect();
    let mut forms = Vec::new();
    let mut packets: Vec<Vec<u8>> = Vec::new();
    for number in &numbers {
        let form = dice.roll(3);
        forms.push(form);
        // The number of questions or tokens tells later which call this was.
        let user = format!("user-{number}");
        let (path, body) = match role {
            System1 => {
                let questions: serde_json::Map<_, _> =
                    (0..*number).map(|key| (key.to_string(), json!({"type": "noul"}))).collect();
                (DECIDE, json!({"state": user, "questions": questions}))
            }
            Inference => (
                CHAT,
                json!({"model": user, "user": user, "messages": [], "stream": form > 0, "max_tokens": number,
                    "stream_options": {"include_usage": form == 2}}),
            ),
        };
        let body = body.to_string().into_bytes();
        let version = if is_old { "1.0" } else { "1.1" };
        let mut text = format!("POST {path} HTTP/{version}\r\nhost: a\r\n").into_bytes();
        let expects = !is_old && dice.roll(5) == 0;
        if expects {
            text.extend(b"Expect: 100-continue\r\n");
        }
        if !is_old && dice.roll(2) == 0 {
            text.extend(b"Transfer-Encoding: chunked\r\n\r\n");
            let size = 1 + dice.roll(body.len());
            for part in body.chunks(size) {
                text.extend(format!("{:x}\r\n", part.len()).bytes().chain(part.iter().copied()).chain(*b"\r\n"));
            }
            text.extend(b"0\r\n\r\n");
        } else {
            text.extend(format!("CONTENT-length: {}\r\n\r\n", body.len()).into_bytes());
            text.extend(body);
        }
        packets.push(text);
    }
    if has_pipe {
        packets = vec![packets.concat()];
    }
    let mut stream =
        TcpStream::connect(("127.0.0.1", if role == System1 { world.system1 } else { world.inference })).await.unwrap();
    let (mut bytes, mut done) = (Vec::new(), 0);
    for (count, packet) in packets.iter().enumerate() {
        let size = 1 + dice.roll(packet.len());
        for part in packet.chunks(size.max(packet.len() / 8)) {
            stream.write_all(part).await.unwrap();
            sleep(Duration::from_millis(dice.roll(4) as u64)).await;
        }
        while done < if has_pipe { numbers.len() } else { count + 1 } {
            let is_end = stream.read_buf(&mut bytes).await.unwrap() == 0;
            while let Some((status, body, length)) = first_answer(&bytes, is_end) {
                bytes.drain(..length);
                if status == 100 {
                    continue;
                }
                let (number, form) = (numbers[done], forms[done]);
                let user = format!("user-{number}");
                assert_eq!(status, 200, "{body}");
                let is_mine = match (role, form) {
                    (System1, _) => {
                        let body: Value = serde_json::from_str(&body).unwrap();
                        body["about"] == user && body["answers"].as_object().unwrap().len() == number
                    }
                    (Inference, 0) => {
                        let body: Value = serde_json::from_str(&body).unwrap();
                        let text: String = (0..number).map(|token| format!("{token} ")).collect();
                        (&body["id"], &body["model"]) == (&json!(user), &json!(user))
                            && body["choices"][0]["message"]["content"] == text
                            && body["usage"]["completion_tokens"] == number
                    }
                    (Inference, form) => {
                        let field = format!(
                            "{{\"id\": \"{user}\", \"object\": \"chat.completion.chunk\", \"model\": \"{user}\""
                        );
                        let events = number + 1 + (form == 2) as usize;
                        body.matches(&field).count() == events
                            && body.matches("\"id\"").count() == events
                            && body.ends_with("data: [DONE]\n\n")
                    }
                };
                assert!(is_mine, "{user}, form {form}: {body}");
                answers.lock().unwrap().push(number);
                done += 1;
            }
            assert!(!is_end || done == numbers.len(), "client {number} has {done} answers of {numbers:?}");
        }
    }
}

#[tokio::test]
async fn each_client_gets_its_own_answers() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({"decide_ms": 1}));
    world.model("org/writer", "qwen3", 1000, json!({"speed": 2000}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;
    link.choose(Inference, "org/writer").await;
    // `SEED=5 cargo test each_client` uses other clients.
    let mut dice = Dice(std::env::var("SEED").map_or(0, |seed| seed.parse().unwrap()));
    let answers = Role::ALL.map(|_| Mutex::new(Vec::new()));
    let world = &world;
    let clients = (0..100).map(|client| {
        let role = Role::ALL[client % 2];
        // Each client has its own 3 numbers.
        let talk = odd_client(world, role, 1 + client / 2 * 3, &answers[role as usize]);
        let leaves = if dice.roll(3) == 0 { dice.roll(80) as u64 } else { 20_000 };
        tokio::time::timeout(Duration::from_millis(leaves), talk)
    });
    let ends = join_all(clients).await;
    let left = ends.iter().filter(|end| end.is_err()).count();
    for role in Role::ALL {
        let mut answers = answers[role as usize].lock().unwrap().clone();
        let state = link
            .wait("no call runs", |state| {
                state.desk(role).running.is_empty() && state.desk(role).calls.len() >= answers.len()
            })
            .await;
        let calls = &state.desk(role).calls;
        assert!(calls.iter().all(|call| matches!(call.end, End::Done | End::Left)), "{calls:#?}");
        assert!(calls.len() <= answers.len() + 3 * left, "{} calls", calls.len());
        // The record has each answer one time, with its own numbers.
        let mut done: Vec<usize> = calls
            .iter()
            .filter(|call| call.end == End::Done)
            .map(|call| match role {
                System1 => call.questions,
                Inference => call.tokens_out as usize,
            })
            .collect();
        done.sort();
        answers.sort();
        assert!(answers.len() > 40, "{} clients left", left);
        assert!(
            answers.iter().all(|number| done.iter().filter(|call| *call == number).count() == 1),
            "{answers:?} {done:?}"
        );
        assert!(done.windows(2).all(|pair| pair[0] < pair[1]), "{done:?}");
    }
    let state = link.wait("the speed goes to 0", |state| state.inference.speed == 0.0).await;
    assert!(state.inference.flow.iter().any(|speed| *speed > 1000.0), "{:?}", state.inference.flow);
}
