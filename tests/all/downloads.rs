//! Search and downloads, with a fake Hugging Face.

use crate::stage::proto::Role::{Inference, System1};
use crate::stage::proto::{Found, Order, Reply, Role, State, Status};
use crate::stage::site::{REVISION, Site, TAGGED};
use crate::stage::{Link, World, until};
use serde_json::json;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

const MB: usize = 1 << 20;

async fn world() -> (World, Arc<Site>) {
    let site = Site::open().await;
    let mut world = World::new();
    world.env.push(("HF_ENDPOINT".into(), site.address()));
    (world, site)
}

async fn search(link: &mut Link, role: Role, text: &str) -> (Vec<Found>, Option<String>) {
    link.order(Order::Search { role, text: text.into() }).await;
    loop {
        if let Reply::Found { models, problem, text: found, .. } = link.reply().await.unwrap()
            && found == text
        {
            return (models, problem);
        }
    }
}

fn download(role: Role, model: &str) -> Order {
    Order::Download { role, model: model.into() }
}

fn is_ready(role: Role) -> impl Fn(&State) -> bool {
    move |state| state.desk(role).status == Status::Ready && state.downloads.is_empty()
}

#[tokio::test]
async fn a_search_shows_the_models_of_one_role() {
    let (mut world, site) = world().await;
    site.model("org/writer-small", "qwen3", 3 * MB, json!({}));
    site.model("org/writer-large-one", "qwen3", 5 * MB, json!({}));
    site.model("org/judge", "laya", 2 * MB, json!({}));
    site.model("org/sound", "whisper", MB, json!({}));
    // The owner closed this model after the list was made.
    site.model("org/writer-closed", "qwen3", 9 * MB, json!({}));
    site.close("org/writer-closed");
    let mut link = world.start().await;
    let (found, problem) = search(&mut link, Inference, "").await;
    let ids: Vec<_> = found.iter().map(|model| (model.id.as_str(), model.size)).collect();
    assert_eq!(problem, None);
    assert_eq!(ids, [("org/writer-large-one", 5 * MB as u64), ("org/writer-small", 3 * MB as u64)]);
    let (found, _) = search(&mut link, Inference, "small").await;
    assert_eq!(found.len(), 1);
    let (found, _) = search(&mut link, System1, "").await;
    assert_eq!(found.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["org/judge"]);
}

#[tokio::test]
async fn a_model_downloads_and_then_runs() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 20 * MB, json!({"speed": 1000}));
    site.pause.store(60, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    let state = link.wait("the progress", |state| {
        state.downloads.first().is_some_and(|download| download.done > MB as u64 && download.rate > 0.0)
    });
    let state = state.await;
    assert_eq!(state.inference.next.as_deref(), Some("org/writer"));
    assert_eq!(state.inference.model, None);
    let total = state.downloads[0].total;
    assert!(total > 20 * MB as u64 && total < 20 * MB as u64 + 1000, "{total}");
    let state = link.wait("the model runs", is_ready(Inference)).await;
    assert_eq!((state.inference.model.as_deref(), &state.inference.next), (Some("org/writer"), &None));
    assert!(world.config().contains("model = \"org/writer\""));

    // The cache has the form that the Hugging Face library uses.
    let repo = world.path(".cache/huggingface/hub/models--org--writer");
    assert_eq!(fs::read_to_string(repo.join("refs/main")).unwrap(), REVISION);
    let snapshot = repo.join("snapshots").join(REVISION);
    for name in ["config.json", "tokenizer.json", "model.safetensors", "extra/notes #1.txt"] {
        assert!(fs::read_link(snapshot.join(name)).unwrap().is_relative());
        assert!(fs::read(snapshot.join(name)).unwrap() == **site.content("org/writer", name), "{name}");
    }
    assert!(!snapshot.join("model.gguf").exists());
    assert_eq!(fs::read_dir(repo.join("blobs")).unwrap().count(), 5);
}

#[tokio::test]
async fn a_stopped_download_continues_after_a_restart() {
    let (mut world, site) = world().await;
    let size = 90 * MB;
    site.model("org/writer", "qwen3", size, json!({"speed": 1000}));
    site.pause.store(15, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    let part = |state: &State| state.downloads.first().map_or(0, |download| download.done);
    link.wait("most of it is here", |state| part(state) > 65 * MB as u64).await;
    link.order(Order::StopDownload { model: "org/writer".into() }).await;
    let state = link.wait("stopped", |state| state.downloads[0].stopped).await;
    // The number shows what is on the disk. One more part can still arrive there.
    let blobs = fs::read_dir(world.path(".cache/huggingface/hub/models--org--writer/blobs")).unwrap();
    let kept: u64 = blobs.map(|file| file.unwrap().metadata().unwrap().len()).sum();
    let shown = part(&state);
    assert!(shown > 9 * MB as u64 && shown <= kept && kept <= shown + 4 * MB as u64, "{shown} of {kept}");
    // It does not start by itself, also not after a restart.
    world.stop();
    let mut link = world.start().await;
    let state = link.wait("the list", |state| !state.version.is_empty()).await;
    assert!(state.downloads[0].stopped && state.models.is_empty());
    let sent = site.sent.load(Relaxed);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(site.sent.load(Relaxed), sent);

    link.order(download(Inference, "org/writer")).await;
    link.wait("the model runs", is_ready(Inference)).await;
    let again = site.sent.load(Relaxed);
    let file =
        world.path(".cache/huggingface/hub/models--org--writer/snapshots").join(REVISION).join("model.safetensors");
    assert!(fs::read(file).unwrap() == **site.content("org/writer", "model.safetensors"));
    assert!(again < sent + size as u64 - 8 * MB as u64, "it started from zero: {sent} then {again}");
}

#[tokio::test]
async fn a_download_continues_after_a_restart_of_the_server() {
    let (mut world, site) = world().await;
    let size = 130 * MB;
    site.model("org/writer", "qwen3", size, json!({"speed": 1000}));
    site.pause.store(20, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    let done = |state: &State| state.downloads.first().map_or(0, |download| download.done);
    link.wait("most of it is here", |state| done(state) > 70 * MB as u64).await;
    world.stop();
    let mut link = world.start().await;
    let state = link.wait("the download", |state| !state.downloads.is_empty()).await;
    assert_eq!((state.downloads[0].stopped, state.inference.next.as_deref()), (false, Some("org/writer")));
    link.wait("the model runs", is_ready(Inference)).await;
    // The parts that were on their way at the stop, 12 with 4 MB each, come two times.
    let sent = site.sent.load(Relaxed);
    assert!(sent < (size + 52 * MB) as u64, "it started from zero: {sent}");
}

#[tokio::test]
async fn a_download_waits_for_the_connection() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", MB, json!({"speed": 1000}));
    site.is_away.store(true, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    let state = link.wait("the reason", |state| state.downloads.iter().any(|one| one.problem.is_some())).await;
    assert_eq!(state.downloads[0].problem.as_deref(), Some("Hugging Face answered 502 Bad Gateway"));
    assert!(!state.downloads[0].stopped && state.inference.next.is_some());
    let status = String::from_utf8(world.run(&["status"]).stdout).unwrap();
    assert!(status.contains("Inference: no model\n  The download of writer is at 0%"), "{status}");
    site.is_away.store(false, Relaxed);
    link.wait("the model runs", is_ready(Inference)).await;
}

#[tokio::test]
async fn a_revision_can_be_a_tag() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", MB, json!({"speed": 1000}));
    world.settings("[models.\"org/writer\"]\nrevision = \"v1.0\"");
    let mut link = world.start().await;
    link.order(Order::Choose { role: Inference, model: Some("org/writer".into()) }).await;
    let reason = Status::Failed("writer, revision v1.0, is not on this Mac".into());
    link.wait("the reason", |state| state.inference.status == reason).await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the model runs", is_ready(Inference)).await;
    let repo = world.path(".cache/huggingface/hub/models--org--writer");
    assert_eq!(fs::read_to_string(repo.join("refs/v1.0")).unwrap(), TAGGED);
    assert!(!repo.join("refs/main").exists() && repo.join("snapshots").join(TAGGED).exists());
    assert!(world.log(Inference).contains(TAGGED));
}

#[tokio::test]
async fn a_choice_in_the_settings_wins_over_a_download() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 20 * MB, json!({"speed": 1000}));
    site.pause.store(80, Relaxed);
    world.model("org/other", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the download runs", |state| state.inference.next.is_some()).await;
    world.edit(&world.config().replace("[inference]", "[inference]\nmodel = \"org/other\""));
    let state = link.wait("the other model", |state| state.inference.model.is_some()).await;
    assert_eq!((state.inference.model.as_deref(), &state.inference.next), (Some("org/other"), &None));
    let state = link.wait("the download ends", |state| state.downloads.is_empty() && state.models.len() == 2).await;
    assert_eq!(state.inference.model.as_deref(), Some("org/other"));
}

#[tokio::test]
async fn a_short_failure_does_not_stop_a_download() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 9 * MB, json!({"speed": 1000}));
    site.failures.store(3, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the model runs", is_ready(Inference)).await;
}

#[tokio::test]
async fn a_damaged_file_is_not_used() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 9 * MB, json!({"speed": 1000}));
    site.is_damaged.store(true, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    let state = link.wait("a problem", |state| state.downloads.first().is_some_and(|one| one.problem.is_some())).await;
    assert!(state.downloads[0].problem.as_ref().unwrap().contains("arrived with an error"));
    assert!(state.downloads[0].stopped && state.models.is_empty());
    site.is_damaged.store(false, Relaxed);
    link.order(download(Inference, "org/writer")).await;
    link.wait("the model runs", is_ready(Inference)).await;
}

#[tokio::test]
async fn a_later_choice_wins_over_a_download() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 10 * MB, json!({"speed": 1000}));
    site.pause.store(40, Relaxed);
    world.model("org/other", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the download runs", |state| state.downloads.len() == 1).await;
    link.choose(Inference, "org/other").await;
    let state = link.wait("the download ends", |state| state.downloads.is_empty() && state.models.len() == 2).await;
    assert_eq!(state.inference.model.as_deref(), Some("org/other"));
    assert_eq!(state.inference.next, None);
}

#[tokio::test]
async fn a_download_that_nobody_wants_leaves_no_files() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 30 * MB, json!({}));
    site.model("org/half", "qwen3", 30 * MB, json!({}));
    site.pause.store(30, Relaxed);
    // An older version of the second model is complete. It must stay.
    let old = world.model("org/half", "qwen3", 1000, json!({}));
    let mut link = world.start().await;
    for model in ["org/writer", "org/half"] {
        link.order(download(Inference, model)).await;
        link.wait("bytes arrive", |state| {
            state.downloads.last().is_some_and(|one| one.model == model && one.done > 9 * MB as u64)
        })
        .await;
        link.order(Order::ForgetDownload { model: model.into() }).await;
        let state = link.wait("the list is empty", |state| state.downloads.is_empty()).await;
        assert_eq!(state.inference.next, None);
    }
    let hub = world.path(".cache/huggingface/hub");
    until("the files are gone", || !hub.join("models--org--writer").exists()).await;
    assert!(old.join("model.safetensors").exists());
    assert!(!hub.join("models--org--half/blobs").exists());
}

#[tokio::test]
async fn a_download_that_cannot_work_tells_the_reason() {
    let (mut world, site) = world().await;
    site.model("org/private", "qwen3", MB, json!({}));
    site.lock("org/private");
    site.model("org/sound", "whisper", MB, json!({}));
    let mut link = world.start().await;
    for (model, reason) in [
        ("org/private", "the owner asks for a login"),
        ("org/nothing", "Hugging Face does not have this model"),
        ("org/sound", "the type whisper does not run here"),
    ] {
        link.order(download(Inference, model)).await;
        let problem = |state: &State| {
            state
                .downloads
                .iter()
                .find(|one| one.model == model)
                .and_then(|one| one.problem.clone())
                .unwrap_or_default()
        };
        link.wait(reason, |state| problem(state).contains(reason)).await;
    }
    drop(world.env.pop());
}

#[tokio::test]
async fn a_search_without_a_connection_says_so() {
    let mut world = World::new();
    // No program uses this port.
    world.env.push(("HF_ENDPOINT".into(), "http://127.0.0.1:1".into()));
    let mut link = world.start().await;
    let (found, problem) = search(&mut link, Inference, "a").await;
    assert_eq!(
        (found.len(), problem.as_deref().unwrap_or_default().contains("no connection to Hugging Face")),
        (0, true)
    );
}
