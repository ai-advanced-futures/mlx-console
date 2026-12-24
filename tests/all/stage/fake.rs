//! Fake model programs. They act as `mlx_lm.server` and `system1.py` do.

use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::thread;
use std::time::Duration;

/// What the fake program does. The test puts it into `fake.json` in the model folder.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Behavior {
    load_ms: u64,
    /// The model does not load, and this is the reason.
    fail: Option<String>,
    /// The time for one decision.
    decide_ms: u64,
    /// A decision about this text waits for the file `go` in the model folder.
    hold_on: Option<String>,
    /// Tokens each second.
    speed: u64,
    /// The program ends when a request contains this text.
    crash_on: Option<String>,
    /// The part that writes text ends when a request contains this text. The program itself continues.
    choke_on: Option<String>,
    /// The program and its child do not end when someone asks them to.
    is_stubborn: bool,
    /// A stream as other programs write it: lines with `\r\n`, and no `[DONE]`.
    is_foreign: bool,
}

/// The test `fake_program` calls this. It returns at once if this process is a normal test.
pub fn run() {
    let Ok(words) = std::env::var("FAKE_PROGRAM") else { return };
    // Python also stops at once when its working folder is gone.
    std::env::current_dir().expect("the working folder is there");
    let programs = PathBuf::from(std::env::var("HOME").unwrap()).join("programs");
    std::fs::create_dir_all(&programs).unwrap();
    std::fs::write(programs.join(std::process::id().to_string()), "").unwrap();
    let words: Vec<&str> = words.split(' ').collect();
    if words == ["child"] {
        thread::sleep(Duration::from_secs(600));
        return;
    }
    let option = |name: &str| words.iter().position(|word| *word == name).map(|at| words[at + 1]);
    let folder = PathBuf::from(option("--model").unwrap());
    let behavior: Behavior = serde_json::from_str(&std::fs::read_to_string(folder.join("fake.json")).unwrap()).unwrap();
    let address = format!("127.0.0.1:{}", option("--port").unwrap());
    println!("options: {}", words.join(" "));
    if behavior.is_stubborn {
        // SAFETY: no other code of this process uses this signal.
        unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) };
        let arguments = ["fake_program", "--exact", "--nocapture"];
        // This child must stay when its parent ends.
        #[expect(clippy::zombie_processes)]
        Command::new(std::env::current_exe().unwrap()).args(arguments).env("FAKE_PROGRAM", "child").spawn().unwrap();
    }
    if !words[0].ends_with("system1.py") {
        chat(&address, behavior);
    } else {
        decisions(&address, behavior, option("--name").unwrap(), &folder);
    }
}

/// Opens its port after the model loads, and answers one call at a time.
fn decisions(address: &str, behavior: Behavior, name: &str, folder: &Path) {
    thread::sleep(Duration::from_millis(behavior.load_ms));
    if let Some(reason) = &behavior.fail {
        println!("Traceback (most recent call last):\n{reason}");
        std::process::exit(1);
    }
    for connection in TcpListener::bind(address).unwrap().incoming() {
        let mut connection = connection.unwrap();
        let Some((path, body)) = read(&connection) else { continue };
        if path == "GET /health" {
            answer(&mut connection, 200, json!({"status": "ok"}));
            continue;
        }
        crash(&behavior, &body);
        thread::sleep(Duration::from_millis(behavior.decide_ms));
        while behavior.hold_on.as_ref().is_some_and(|text| body.contains(text)) && !folder.join("go").exists() {
            thread::sleep(Duration::from_millis(5));
        }
        let ask: Value = serde_json::from_str(&body).unwrap();
        let about: String = ask["state"].as_str().unwrap_or_default().chars().take(20).collect();
        println!("asked: {about}");
        match ask["questions"].as_object() {
            Some(questions) if !questions.is_empty() => {
                let answers: serde_json::Map<_, _> =
                    questions.keys().map(|key| (key.clone(), json!({"type": "noul", "noul": 0.9}))).collect();
                let usage = json!({"input_tokens": 12, "output_tokens": 0, "latency_ms": behavior.decide_ms});
                let model = ask["model"].as_str().unwrap_or(name);
                answer(
                    &mut connection,
                    200,
                    json!({"model": model, "about": about, "answers": answers, "usage": usage}),
                );
            }
            _ => answer(&mut connection, 400, json!({"error": {"message": "at least one question is required"}})),
        }
    }
}

/// Answers /health at once, and loads the model at the same time.
fn chat(address: &str, behavior: Behavior) {
    let loaded = Arc::new(AtomicBool::new(false));
    // `mlx_lm.server` has one thread that loads the model and writes all text.
    let is_dead = Arc::new(AtomicBool::new(false));
    let (flag, dead, wait) = (loaded.clone(), is_dead.clone(), behavior.load_ms);
    let fail = behavior.fail.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(wait));
        if let Some(reason) = fail {
            println!("Traceback (most recent call last):\n{reason}");
            dead.store(true, Relaxed);
        }
        flag.store(true, Relaxed);
    });
    for connection in TcpListener::bind(address).unwrap().incoming() {
        let (loaded, is_dead, behavior) = (loaded.clone(), is_dead.clone(), behavior.clone());
        thread::spawn(move || {
            let mut connection = connection.unwrap();
            let Some((path, body)) = read(&connection) else { return };
            if path == "GET /health" {
                let status = if is_dead.load(Relaxed) { 503 } else { 200 };
                return answer(&mut connection, status, json!({"status": "ok"}));
            }
            while !loaded.load(Relaxed) {
                thread::sleep(Duration::from_millis(5));
            }
            crash(&behavior, &body);
            if behavior.choke_on.as_ref().is_some_and(|text| body.contains(text)) {
                println!("TypeError: 'int' object is not iterable");
                is_dead.store(true, Relaxed);
            }
            if is_dead.load(Relaxed) {
                return answer(&mut connection, 404, json!({"error": "generation thread died"}));
            }
            let ask: Value = serde_json::from_str(&body).unwrap();
            if ask["model"] != "default_model" && !behavior.is_foreign {
                return answer(&mut connection, 404, json!({"error": format!("no model {}", ask["model"])}));
            }
            if write_text(&mut connection, &ask, &behavior).is_err() {
                println!("the client is gone");
            }
        });
    }
}

fn write_text(connection: &mut TcpStream, ask: &Value, behavior: &Behavior) -> std::io::Result<()> {
    let count = ask["max_tokens"].as_u64().unwrap_or(50);
    let pause = Duration::from_micros(1_000_000 / behavior.speed.max(1));
    let usage = json!({"prompt_tokens": 20, "completion_tokens": count, "total_tokens": 20 + count});
    // Python puts a space after each colon, and so does this program.
    // The answer has the name of the user, so a test sees whose answer it is.
    let user = ask["user"].as_str().unwrap_or("1");
    let start =
        |kind: &str| format!(r#"{{"id": "{user}", "object": "{kind}", "model": "default_model", "created": 5, "#);
    if ask["stream"] != true {
        thread::sleep(pause * count as u32);
        let message = r#"{"index": 0, "finish_reason": "stop", "message": {"content": "hi"}}"#;
        let text = format!("{}\"choices\": [{message}], \"usage\": {usage}}}", start("chat.completion"));
        return send(connection, 200, "application/json", &text);
    }
    let start = start("chat.completion.chunk");
    let end = if behavior.is_foreign { "\r\n\r\n" } else { "\n\n" };
    write!(connection, "HTTP/1.0 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n")?;
    if !behavior.is_foreign {
        for part in 1..=4 {
            write!(connection, ": keepalive {}/20\n\n", part * 5)?;
        }
    }
    for token in 0..count {
        thread::sleep(pause);
        let delta = format!(r#"{{"role": "assistant", "content": "{token} "}}"#);
        write!(
            connection,
            "data: {start}\"choices\": [{{\"index\": 0, \"finish_reason\": null, \"delta\": {delta}}}]}}{end}"
        )?;
    }
    let last = r#"{"index": 0, "finish_reason": "length", "delta": {"role": "assistant", "content": ""}}"#;
    write!(connection, "data: {start}\"choices\": [{last}]}}{end}")?;
    if ask["stream_options"]["include_usage"] == true {
        write!(connection, "data: {start}\"choices\": [], \"usage\": {usage}}}{end}")?;
    }
    if behavior.is_foreign { Ok(()) } else { write!(connection, "data: [DONE]\n\n") }
}

fn crash(behavior: &Behavior, body: &str) {
    if behavior.crash_on.as_ref().is_some_and(|text| body.contains(text)) {
        println!("RuntimeError: out of memory");
        std::process::exit(3);
    }
}

/// The method with the path, and the body.
fn read(connection: &TcpStream) -> Option<(String, String)> {
    let mut reader = BufReader::new(connection);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let path = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
    let mut length = 0;
    loop {
        line.clear();
        reader.read_line(&mut line).ok()?;
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some((path, String::from_utf8(body).unwrap()))
}

fn answer(connection: &mut TcpStream, status: u16, body: Value) {
    let _ = send(connection, status, "application/json", &body.to_string());
}

fn send(connection: &mut TcpStream, status: u16, kind: &str, body: &str) -> std::io::Result<()> {
    write!(connection, "HTTP/1.0 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n{body}", body.len())
}
