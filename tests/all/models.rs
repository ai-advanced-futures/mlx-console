//! Models: start, load, stop, change, and end. The model programs are fake, all other parts are real.

use crate::stage::proto::Role::{Inference, System1};
use crate::stage::proto::{End, Order, State, Status};
use crate::stage::{self, CHAT, DECIDE, World, http, question, talk, until};
use serde_json::json;
use std::fs;

#[tokio::test]
async fn a_choice_stays_after_a_restart() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({}));
    world.model("org/writer", "qwen3", 2000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;
    link.choose(Inference, "org/writer").await;
    let config = world.config();
    assert!(config.contains("# my note") && config.contains("# one port"), "{config}");
    world.stop();
    assert!(world.programs().is_empty());

    let mut link = world.start().await;
    link.wait("both models run again", |state| {
        [System1, Inference].iter().all(|role| state.desk(*role).status == Status::Ready)
    })
    .await;
    let (status, answer) = world.post(System1, DECIDE, question("a")).await;
    assert_eq!((status, &answer["model"], &answer["answers"]["q"]["noul"]), (200, &json!("judge"), &json!(0.9)));
    let (status, answer) = world.post(Inference, CHAT, talk(false, 5)).await;
    assert_eq!((status, &answer["model"]), (200, &json!("any-name")));

    // "No model" is a choice too.
    link.order(Order::Choose { role: System1, model: None }).await;
    link.wait("no model", |state| state.system1.status == Status::Empty).await;
    until("the program ended", || world.programs().len() == 1).await;
    assert!(world.config().contains("model = \"\""));
}

#[tokio::test]
async fn a_program_that_cannot_write_text_any_more_starts_again() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000, "choke_on": "boom"}));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    let old = world.programs();
    let mut ask = talk(false, 1);
    ask["messages"] = json!("boom");
    assert_eq!(world.post(Inference, CHAT, ask).await.0, 404);
    link.wait("the end of the program", |state| state.inference.status != Status::Ready).await;
    // The next call waits for the new start.
    assert_eq!(world.post(Inference, CHAT, talk(false, 1)).await.0, 200);
    assert_ne!(world.programs(), old);
    assert!(world.log(Inference).contains("Inference stopped: TypeError: 'int' object is not iterable"));
}

#[tokio::test]
async fn a_model_that_stops_by_itself_starts_again_three_times() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000, "crash_on": "boom"}));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    let mut ask = talk(false, 1);
    ask["messages"] = json!("boom");
    for _ in 0..3 {
        let old = world.programs();
        assert_eq!(world.post(Inference, CHAT, ask.clone()).await.0, 503);
        link.wait("the end of the program", |state| state.inference.status != Status::Ready).await;
        link.wait("a new start", |state| state.inference.status == Status::Ready).await;
        assert_ne!(world.programs(), old);
        assert_eq!(world.post(Inference, CHAT, talk(false, 1)).await.0, 200);
    }
    world.post(Inference, CHAT, ask).await;
    let state = link.wait("a failure", |state| matches!(state.inference.status, Status::Failed(_))).await;
    assert_eq!(state.inference.status, Status::Failed("RuntimeError: out of memory".into()));
    let (status, body) = world.post(Inference, CHAT, talk(false, 1)).await;
    assert_eq!(status, 503);
    assert!(body["error"]["message"].as_str().unwrap().contains("out of memory"));
    link.order(Order::Restart { role: Inference }).await;
    link.wait("a person starts it again", |state| state.inference.status == Status::Ready).await;
}

#[tokio::test]
async fn a_model_that_cannot_load_tells_the_reason() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({"fail": "ValueError: weights are missing"}));
    world.model("org/writer", "qwen3", 1000, json!({"fail": "ValueError: Model type qwen9 not supported."}));
    let mut link = world.start().await;
    for (role, model, reason) in [
        (System1, "org/judge", "ValueError: weights are missing"),
        (Inference, "org/writer", "ValueError: Model type qwen9 not supported."),
        (Inference, "org/nothing", "nothing is not on this Mac"),
        (Inference, "org/judge", "judge is a model for System 1"),
    ] {
        link.order(Order::Choose { role, model: Some(model.into()) }).await;
        link.wait(reason, |state| state.desk(role).status == Status::Failed(reason.into())).await;
    }
    until("no program runs", || world.programs().is_empty()).await;
}

#[tokio::test]
async fn the_folder_of_the_first_start_can_go_away() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000}));
    world.folder = world.path("project");
    fs::create_dir(&world.folder).unwrap();
    let mut link = world.start().await;
    fs::remove_dir(&world.folder).unwrap();
    link.choose(Inference, "org/writer").await;
}

#[tokio::test]
async fn a_program_of_the_user_can_run_a_model() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000}));
    let command = r#"command = ["~/python", "mlx_lm", "--mine", "--model", "{model}", "--port", "{port}"]"#;
    world.settings("[models.\"org/writer\"]\nargs = [\"--more\"]");
    world.edit(&world.config().replace("[runtime]", &format!("{command}\n[runtime]")));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    // This program gets the model name as the client wrote it, and only the options in `command`.
    let (status, answer) = world.post(Inference, CHAT, talk(false, 5)).await;
    assert_eq!(status, 404);
    assert!(answer.to_string().contains("any-name"), "{answer}");
    let log = world.log(Inference);
    let options = log.lines().find(|line| line.starts_with("options: ")).unwrap();
    assert!(options.starts_with("options: mlx_lm --mine --model /"), "{options}");
    let port: u16 = options.rsplit_once("--port ").unwrap().1.parse().unwrap();
    assert!(port < 49152, "macOS can give the port {port} to another connection");
    assert!(
        options.contains(" --port ") && !options.contains("--more") && !options.contains("--max-tokens"),
        "{options}"
    );
}

#[tokio::test]
async fn a_program_that_does_not_exist_is_the_reason() {
    let mut world = World::new();
    world.model("org/writer", "qwen3", 1000, json!({}));
    world.edit(&world.config().replace("[runtime]", "command = [\"/no/such-program\"]\n[runtime]"));
    let mut link = world.start().await;
    link.order(Order::Choose { role: Inference, model: Some("org/writer".into()) }).await;
    let state = link.wait("the reason", |state| matches!(state.inference.status, Status::Failed(_))).await;
    let Status::Failed(reason) = &state.inference.status else { unreachable!() };
    assert!(reason.starts_with("Error: cannot start /no/such-program: No such file"), "{reason}");
}

#[tokio::test]
async fn stop_start_and_restart_work() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;
    link.order(Order::Stop { role: System1 }).await;
    link.wait("stopped", |state| state.system1.status == Status::Stopped).await;
    assert!(world.programs().is_empty());
    let (status, body) = world.post(System1, DECIDE, question("a")).await;
    assert_eq!(status, 503);
    assert!(body["error"]["message"].as_str().unwrap().contains("is stopped"));
    link.order(Order::Start { role: System1 }).await;
    link.wait("ready", |state| state.system1.status == Status::Ready).await;
    let old = world.programs();
    link.order(Order::Restart { role: System1 }).await;
    link.wait("the restart", |state| state.system1.status != Status::Ready).await;
    link.wait("ready again", |state| state.system1.status == Status::Ready).await;
    assert_ne!(world.programs(), old);
}

#[tokio::test]
async fn calls_wait_while_a_stubborn_model_makes_room_for_the_next_one() {
    let mut world = World::new();
    world.model("org/old", "laya", 1000, json!({"is_stubborn": true, "decide_ms": 500}));
    world.model("org/next", "laya", 1000, json!({"load_ms": 100}));
    let mut link = world.start().await;
    link.choose(System1, "org/old").await;
    assert_eq!(world.programs().len(), 2, "the program and its child");
    let last = world.post(System1, DECIDE, question("a"));
    let next = async {
        link.wait("a call runs", |state| state.system1.running.iter().any(|call| call.started)).await;
        link.order(Order::Choose { role: System1, model: Some("org/next".into()) }).await;
        link.wait("the old model stops", |state| state.system1.status == Status::Stopping).await;
        world.post(System1, DECIDE, question("b")).await
    };
    let ((status, answer), (next_status, next_answer)) = tokio::join!(last, next);
    assert_eq!((status, &answer["model"]), (200, &json!("old")));
    assert_eq!((next_status, &next_answer["model"]), (200, &json!("next")));
    assert_eq!(world.programs().len(), 1, "the old program or its child still runs");
    // The old model answered after the change. This call counts for that model, and the list does not show it.
    let state = link.wait("a call", |state| state.system1.running.is_empty() && !state.system1.calls.is_empty()).await;
    assert_eq!(state.system1.calls.len(), 1, "{:?}", state.system1.calls);
    assert_eq!(["org/old", "org/next"].map(|id| state.model(id).unwrap().measured.requests), [1, 1]);
}

#[tokio::test]
async fn a_new_model_starts_without_the_requests_of_the_old_one() {
    let mut world = World::new();
    world.model("org/old", "qwen3", 1000, json!({"speed": 50}));
    world.model("org/new", "qwen3", 1000, json!({"speed": 200, "load_ms": 1000}));
    let mut link = world.start().await;
    link.choose(Inference, "org/old").await;
    assert_eq!(world.post(Inference, CHAT, talk(false, 40)).await.0, 200);
    let mut answer = http().post(world.url(Inference, CHAT)).body(talk(true, 3000).to_string()).send().await.unwrap();
    answer.chunk().await.unwrap();
    let writes = |state: &State| state.inference.running.first().is_some_and(|call| call.tokens_out > 40);
    let old = link.wait("a text", writes).await.inference;
    assert!(old.calls.len() == 1 && old.flow.len() > 3 && old.speed > 0.0, "{old:?}");

    link.order(Order::Choose { role: Inference, model: Some("org/new".into()) }).await;
    let new = link.wait("the change", |state| state.inference.model.as_deref() == Some("org/new")).await.inference;
    assert!(new.calls.is_empty() && new.running.is_empty() && new.flow.is_empty() && new.speed == 0.0, "{new:?}");
    // This request waits for the new model, so it is in the list.
    assert_eq!(world.post(Inference, CHAT, talk(false, 200)).await.0, 200);
    let new = link.wait("a call", |state| !state.inference.calls.is_empty()).await.inference;
    let calls: Vec<_> = new.calls.iter().map(|call| (call.tokens_out, &call.end)).collect();
    assert_eq!(calls, [(200, &End::Done)]);
    // The chart does not contain the old speed.
    let mut speeds = new.flow.iter().filter(|speed| **speed > 0.0);
    assert!(speeds.all(|speed| *speed > 70.0), "{:?}", new.flow);
}

#[tokio::test]
async fn a_look_at_the_list_does_not_stop_a_model() {
    let mut world = World::new();
    let folder = world.model("org/writer", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.choose(Inference, "org/writer").await;
    let old = world.programs();

    // The folder goes away for a moment, for example with a disk.
    let (repo, away) = (folder.ancestors().nth(2).unwrap(), world.path("away"));
    fs::rename(repo, &away).unwrap();
    link.order(Order::Rescan).await;
    link.wait("a list without the model", |state| state.models.is_empty()).await;
    fs::rename(&away, repo).unwrap();
    link.order(Order::Rescan).await;
    link.wait("a list with the model", |state| state.models.len() == 1).await;
    assert_eq!((world.programs(), &link.state.inference.status), (old.clone(), &Status::Ready));

    // The owner publishes a new version. It runs after the next start.
    let new = folder.with_file_name("99ff");
    fs::create_dir(&new).unwrap();
    for name in ["config.json", "tokenizer.json", "fake.json"] {
        fs::copy(folder.join(name), new.join(name)).unwrap();
    }
    fs::File::create(new.join("model.safetensors")).unwrap().set_len(3000).unwrap();
    fs::write(repo.join("refs/main"), "99ff").unwrap();
    link.order(Order::Rescan).await;
    link.wait("the new size", |state| state.model("org/writer").is_some_and(|model| model.size == 3000)).await;
    assert_eq!((world.programs(), &link.state.inference.status), (old, &Status::Ready));
    link.order(Order::Restart { role: Inference }).await;
    link.wait("the restart", |state| state.inference.status != Status::Ready).await;
    link.wait("ready again", |state| state.inference.status == Status::Ready).await;
    assert!(world.log(Inference).contains("snapshots/99ff"));
}

#[tokio::test]
async fn no_model_stays_when_the_server_is_killed() {
    let mut world = World::new();
    world.model("org/judge", "laya", 1000, json!({}));
    world.model("org/writer", "qwen3", 1000, json!({"speed": 1000, "is_stubborn": true}));
    let mut link = world.start().await;
    link.choose(System1, "org/judge").await;
    link.choose(Inference, "org/writer").await;
    assert_eq!(world.programs().len(), 3, "two programs and one child");
    // SAFETY: the process is the server of this test.
    stage::signal(world.server(), libc::SIGKILL);
    until("the model programs end", || world.programs().is_empty()).await;
}
