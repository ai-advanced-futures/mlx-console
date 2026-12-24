//! The settings, the addresses, the orders of the screens, and the commands.

use crate::stage::proto::Role::{Inference, System1};
use crate::stage::proto::{Order, State, Status};
use crate::stage::screen::Screen;
use crate::stage::{self, CHAT, DECIDE, World, question, talk, until};
use serde_json::{Value, json};
use std::fs;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::time::{sleep, timeout};

#[tokio::test]
async fn a_new_server_is_empty_and_says_so() {
    let mut world = World::new();
    let mut link = world.start().await;
    let state = link.wait("the first state", |state| !state.version.is_empty()).await;
    for role in [System1, Inference] {
        assert_eq!((&state.desk(role).model, &state.desk(role).status), (&None, &Status::Empty));
    }
    until("the port is open", || std::net::TcpStream::connect(("127.0.0.1", world.system1)).is_ok()).await;
    let (status, body) = world.post(System1, DECIDE, question("a")).await;
    assert_eq!(status, 503);
    assert!(body["error"]["message"].as_str().unwrap().contains("no System 1 model is chosen"), "{body}");
    assert_eq!(world.get(Inference, "/health").await, (503, json!({"status": "empty"})));
    assert_eq!(world.get(Inference, "/v1/models").await, (200, json!({"object": "list", "data": []})));
}

#[tokio::test]
async fn a_stopped_model_stays_stopped_when_the_settings_change() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;
    link.order(Order::Stop { role: System1 }).await;
    link.wait("stopped", |state| state.system1.status == Status::Stopped).await;
    let new = stage::free_port();
    world.edit(&world.config().replace(&format!("[{}]", world.system1), &format!("[{}, {new}]", world.system1)));
    link.wait("the new settings", |state| state.system1.addresses.len() == 2).await;
    link.order(Order::Rescan).await;
    sleep(Duration::from_millis(300)).await;
    assert_eq!(link.wait("a state", |_| true).await.system1.status, Status::Stopped);
    assert!(world.programs().is_empty());
}

#[tokio::test]
async fn a_port_in_use_names_the_other_program() {
    let mut world = World::new();
    let other = std::net::TcpListener::bind(("0.0.0.0", world.system1)).unwrap();
    let mut link = world.start().await;
    let port = world.system1;
    let state = link.wait("the port is in use", |state| state.system1.blocked.contains_key(&port)).await;
    let text = &state.system1.blocked[&port];
    assert!(text.contains(&std::process::id().to_string()), "{text}");
    let status = String::from_utf8(world.run(&["status"]).stdout).unwrap();
    assert!(status.contains(&format!("\n  Port {port} does not give this model: {text}\n")), "{status}");
    drop(other);
    link.wait("the port is free", |state| state.system1.blocked.is_empty()).await;
    assert_eq!(world.get(System1, "/health").await.0, 503);
}

#[tokio::test]
async fn a_change_in_the_settings_applies_at_once() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    let choice = world.config();
    world.edit(&choice.replace("[inference]", "[inference]\nargs = [\"--top-k\", \"7\"]"));
    link.wait("the model starts again", |state| state.inference.status != Status::Ready).await;
    link.wait("ready", |state| state.inference.status == Status::Ready).await;
    assert!(world.log(Inference).lines().any(|line| line.contains("options:") && line.ends_with("--top-k 7")));

    // A mistake does not stop the model.
    world.edit(&format!("{choice}\nmistake = 1\n"));
    let state = link.wait("the problem", |state| state.problem.is_some()).await;
    let problem = state.problem.unwrap();
    assert!(problem.contains("mistake is not a setting"), "{problem}");
    assert!(problem.ends_with(". The last correct settings stay in use."), "{problem}");
    assert_eq!(world.post(Inference, CHAT, talk(false, 1)).await.0, 200);
    world.edit(&choice);
    link.wait("no problem", |state| state.problem.is_none()).await;

    // New ports open, and old ports close.
    let new = stage::free_port();
    let old = world.inference;
    world.edit(&world.config().replace(&format!("[{old}]"), &format!("[{new}]")));
    until("the new port", || std::net::TcpStream::connect(("127.0.0.1", new)).is_ok()).await;
    until("the old port is closed", || std::net::TcpStream::connect(("127.0.0.1", old)).is_err()).await;
}

#[tokio::test]
async fn the_models_stay_while_an_editor_replaces_the_settings() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    let (file, text) = (world.path(".config/mlx-console/config.toml"), world.config());
    fs::remove_file(&file).unwrap();
    // The server looks at the file each 250 ms.
    sleep(Duration::from_millis(600)).await;
    assert!(!file.exists(), "the app made a new file");
    world.edit(&format!("{text}[library]\nkeep_free_gb = 3\n"));
    link.wait("the new settings", |state| state.machine.keep_free == 3 << 30).await;
    sleep(Duration::from_millis(100)).await;
    assert_eq!(world.post(Inference, CHAT, talk(false, 1)).await.0, 200);
    let log = world.log(Inference);
    assert_eq!(log.lines().filter(|line| line.contains("options:")).count(), 1, "the model started again: {log}");
}

#[tokio::test]
async fn an_error_in_the_settings_does_not_stop_the_next_start() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000}));
    let correct = world.config();
    world.edit(&format!("mouse = yes\n{correct}"));
    let output = world.run(&["serve"]);
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(!output.status.success() && text.starts_with("mlx-console: config.toml, line 1: yes is not"), "{text}");

    world.edit(&correct);
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    world.stop();
    let correct = world.config();
    world.edit(&correct.replace("[inference]", "[inference]\nport = 8003"));
    let mut link = world.start().await;
    let state = link.wait("the model of the last time", |state| state.inference.status == Status::Ready).await;
    let problem = "config.toml, line 5: port is not a setting. You can use: model, host, ports, args, command. \
                   The last correct settings stay in use.";
    assert_eq!(state.problem.as_deref(), Some(problem));
    let status = String::from_utf8(world.run(&["status"]).stdout).unwrap();
    assert!(status.starts_with(problem), "{status}");
    // A choice runs at once, but the app does not write into a file that it cannot read.
    link.order(Order::Choose { role: Inference, model: None }).await;
    let state = link.wait("no model", |state| state.inference.status == Status::Empty).await;
    let state = if state.problem.as_deref() == Some(problem) {
        link.wait("the reason", |state| state.problem.as_deref() != Some(problem)).await
    } else {
        state
    };
    assert!(state.problem.unwrap().starts_with("the file does not have your choice. config.toml, line 5"));
    assert!(world.config().contains("port = 8003"));
}

#[tokio::test]
async fn screens_can_choose_at_the_same_moment() {
    let mut world = World::new();
    for name in ["judge", "judge-2"] {
        world.model(&format!("org/{name}"), "laya", 1000, json!({}));
    }
    for name in ["writer", "writer-2"] {
        world.model(&format!("org/{name}"), "qwen3", 1000, json!({"speed": 1000}));
    }
    let (mut one, mut two, mut three) = (world.start().await, world.link().await, world.link().await);
    let choice = |role, name: &String| Order::Choose { role, model: Some(name.clone()) };
    for round in 0..40 {
        let end = if round % 2 == 0 { "-2" } else { "" };
        let (judge, writer) = (format!("org/judge{end}"), format!("org/writer{end}"));
        tokio::join!(
            one.order(choice(System1, &judge)),
            two.order(choice(Inference, &writer)),
            three.order(Order::Rescan)
        );
        let start = Instant::now();
        while ![&judge, &writer].iter().all(|name| world.config().contains(&format!("\"{name}\""))) {
            assert!(start.elapsed() < Duration::from_secs(20), "a choice is lost: {}", world.config());
            // A screen that does not read stops the server from reading its orders.
            for link in [&mut one, &mut two, &mut three] {
                let _ = timeout(Duration::from_millis(1), link.reply()).await;
            }
        }
        assert!(world.config().contains("# my note") && world.config().contains("[runtime]"), "{}", world.config());
    }
    // The server looks at the file each 250 ms. This must not bring an older choice back.
    sleep(Duration::from_millis(600)).await;
    for link in [&mut one, &mut two, &mut three] {
        let run = |state: &State| {
            let desks = [&state.system1, &state.inference];
            desks.map(|desk| desk.model.as_deref()) == [Some("org/judge"), Some("org/writer")]
                && desks.iter().all(|desk| desk.status == Status::Ready)
        };
        link.wait("both models", run).await;
    }
}

#[tokio::test]
async fn only_one_server_runs() {
    let mut world = World::new();
    assert!(String::from_utf8_lossy(&world.run(&["status"]).stdout).contains("does not run"));
    let _link = world.start().await;
    let second = world.run(&["serve"]);
    assert!(!second.status.success());
    let text = String::from_utf8_lossy(&second.stderr).to_string();
    assert!(text.contains("runs already") && text.contains(&world.server().to_string()), "{text}");
    let status = String::from_utf8_lossy(&world.run(&["status"]).stdout).to_string();
    assert_eq!(status, "System 1: no model\nInference: no model\n");
    let json: Value = serde_json::from_slice(&world.run(&["status", "--json"]).stdout).unwrap();
    assert_eq!(json["system1"]["status"], "empty");
}

#[tokio::test]
async fn screens_can_start_at_the_same_moment() {
    let mut world = World::new();
    // No Hugging Face in this test.
    world.env.push(("HF_ENDPOINT".into(), "http://127.0.0.1:9".into()));
    let screens: Vec<_> = (0..4).map(|_| Screen::open(&world, 100, 30)).collect();
    for screen in &screens {
        screen.wait("Type a name").await;
    }
    let output = fs::read_to_string(world.path("Library/Logs/mlx-console/server.log")).unwrap();
    assert_eq!(output.matches("mlx-console 1.0.0 runs").count(), 1, "{output}");
}

#[tokio::test]
async fn a_reader_that_stops_early_does_no_harm() {
    let mut world = World::new();
    let _link = world.start().await;
    for arguments in [&["status", "--json"][..], &["--help"], &["--version"]] {
        let mut child = world.command(arguments).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(child.stdout.take());
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success() && output.stderr.is_empty(), "{arguments:?}: {output:?}");
    }
}

#[tokio::test]
async fn a_strange_line_on_the_socket_does_no_harm() {
    let mut world = World::new();
    let _link = world.start().await;
    let mut stream = tokio::net::UnixStream::connect(world.path(".local/state/mlx-console/server.sock")).await.unwrap();
    stream.write_all(b"hello\n{\"start\": {}}\n").await.unwrap();
    let mut link = world.link().await;
    link.wait("a state", |state| !state.version.is_empty()).await;
}
