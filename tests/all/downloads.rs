//! Search and downloads, with a fake Hugging Face.

use crate::stage::proto::Role::{Inference, System1};
use crate::stage::proto::{Found, Order, Reply, Role, State, Status};
use crate::stage::scenes::Dice;
use crate::stage::site::{REVISION, Site, TAGGED};
use crate::stage::{self, Link, World, until};
use serde_json::json;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

const KB: usize = 1 << 10;
/// The size of one request of the program, and of all requests at the same time.
const PART: usize = if cfg!(debug_assertions) { 64 * KB } else { 4096 * KB };
const PARTS: usize = 12 * PART;

/// The bytes that the first download has.
fn done(state: &State) -> usize {
    state.downloads.first().map_or(0, |download| download.done as usize)
}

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
    site.model("org/writer-small", "qwen3", 3 * KB, json!({}));
    site.model("org/writer-large-one", "qwen3", 5 * KB, json!({}));
    site.model("org/judge", "laya", 2 * KB, json!({}));
    site.model("org/sound", "whisper", KB, json!({}));
    // The owner closed this model after the list was made.
    site.model("org/writer-closed", "qwen3", 9 * KB, json!({}));
    site.close("org/writer-closed");
    let mut link = world.start().await;
    let (found, problem) = search(&mut link, Inference, "").await;
    let ids: Vec<_> = found.iter().map(|model| (model.id.as_str(), model.size)).collect();
    assert_eq!(problem, None);
    assert_eq!(ids, [("org/writer-large-one", 5 * KB as u64), ("org/writer-small", 3 * KB as u64)]);
    let (found, _) = search(&mut link, Inference, "small").await;
    assert_eq!(found.len(), 1);
    let (found, _) = search(&mut link, System1, "").await;
    assert_eq!(found.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["org/judge"]);
}

#[tokio::test]
async fn a_model_downloads_and_then_runs() {
    let (mut world, site) = world().await;
    let size = 1000 * KB;
    site.model("org/writer", "qwen3", size, json!({"speed": 1000}));
    site.gate.store(200 * KB as u64, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the progress", |state| done(state) >= 200 * KB).await;
    site.gate.store(400 * KB as u64, Relaxed);
    let state = link.wait("the speed", |state| done(state) >= 400 * KB && state.downloads[0].rate > 0.0).await;
    assert_eq!(state.inference.next.as_deref(), Some("org/writer"));
    assert_eq!(state.inference.model, None);
    let total = state.downloads[0].total;
    assert!(total > size as u64 && total < size as u64 + 1000, "{total}");
    site.gate.store(0, Relaxed);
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
    let size = 4 * PARTS;
    site.model("org/writer", "qwen3", size, json!({"speed": 1000}));
    site.gate.store(2 * PARTS as u64, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("one half is here", |state| done(state) >= 2 * PARTS).await;
    link.order(Order::StopDownload { model: "org/writer".into() }).await;
    let state = link.wait("stopped", |state| state.downloads[0].stopped).await;
    // The number shows what is on the disk.
    let blobs = fs::read_dir(world.path(".cache/huggingface/hub/models--org--writer/blobs")).unwrap();
    let kept: u64 = blobs.map(|file| file.unwrap().metadata().unwrap().len()).sum();
    assert_eq!(done(&state) as u64, kept);
    assert!(kept > (PARTS - 2 * PART) as u64 && state.models.is_empty(), "{kept}");
    // It does not start by itself, also not after a restart.
    world.stop();
    let mut link = world.start().await;
    let state = link.wait("the list", |state| !state.version.is_empty()).await;
    assert!(state.downloads[0].stopped && state.models.is_empty());
    site.gate.store(0, Relaxed);
    let sent = site.sent.load(Relaxed);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(site.sent.load(Relaxed), sent);

    link.order(download(Inference, "org/writer")).await;
    link.wait("the model runs", is_ready(Inference)).await;
    let again = site.sent.load(Relaxed);
    let file =
        world.path(".cache/huggingface/hub/models--org--writer/snapshots").join(REVISION).join("model.safetensors");
    assert!(fs::read(file).unwrap() == **site.content("org/writer", "model.safetensors"));
    assert!(again < sent + (size - PARTS / 2) as u64, "it started from zero: {sent} then {again}");
}

#[tokio::test]
async fn a_download_continues_after_a_restart_of_the_server() {
    let (mut world, site) = world().await;
    let size = 4 * PARTS;
    site.model("org/writer", "qwen3", size, json!({"speed": 1000}));
    site.gate.store(2 * PARTS as u64, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("one half is here", |state| done(state) >= 2 * PARTS).await;
    world.stop();
    let mut link = world.start().await;
    let state = link.wait("the download", |state| !state.downloads.is_empty()).await;
    assert_eq!((state.downloads[0].stopped, state.inference.next.as_deref()), (false, Some("org/writer")));
    site.gate.store(0, Relaxed);
    link.wait("the model runs", is_ready(Inference)).await;
    // The parts that were on their way at the stop come two times.
    let sent = site.sent.load(Relaxed);
    assert!(sent < (size + PARTS + 6 * PART) as u64, "it started from zero: {sent}");
}

#[tokio::test]
async fn a_download_waits_for_the_connection() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", KB, json!({"speed": 1000}));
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
    site.model("org/writer", "qwen3", KB, json!({"speed": 1000}));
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
    site.model("org/writer", "qwen3", 100 * KB, json!({"speed": 1000}));
    site.gate.store(1, Relaxed);
    world.model("org/other", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the download runs", |state| state.inference.next.is_some()).await;
    world.edit(&world.config().replace("[inference]", "[inference]\nmodel = \"org/other\""));
    let state = link.wait("the other model", |state| state.inference.model.is_some()).await;
    assert_eq!((state.inference.model.as_deref(), &state.inference.next), (Some("org/other"), &None));
    assert_eq!(state.downloads.len(), 1);
    site.gate.store(0, Relaxed);
    let state = link.wait("the download ends", |state| state.downloads.is_empty() && state.models.len() == 2).await;
    assert_eq!(state.inference.model.as_deref(), Some("org/other"));
}

#[tokio::test]
async fn a_short_failure_does_not_stop_a_download() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 200 * KB, json!({"speed": 1000}));
    site.failures.store(3, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the model runs", is_ready(Inference)).await;
}

#[tokio::test]
async fn a_damaged_file_is_not_used() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 200 * KB, json!({"speed": 1000}));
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
    site.model("org/writer", "qwen3", 100 * KB, json!({"speed": 1000}));
    site.gate.store(1, Relaxed);
    world.model("org/other", "qwen3", 1000, json!({"speed": 1000}));
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the download runs", |state| state.downloads.len() == 1).await;
    link.choose(Inference, "org/other").await;
    assert_eq!(link.state.downloads.len(), 1);
    site.gate.store(0, Relaxed);
    let state = link.wait("the download ends", |state| state.downloads.is_empty() && state.models.len() == 2).await;
    assert_eq!(state.inference.model.as_deref(), Some("org/other"));
    assert_eq!(state.inference.next, None);
}

#[tokio::test]
async fn a_download_that_nobody_wants_leaves_no_files() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 4 * PARTS, json!({}));
    site.model("org/half", "qwen3", 4 * PARTS, json!({}));
    // An older version of the second model is complete. It must stay.
    let old = world.model("org/half", "qwen3", 1000, json!({}));
    let mut link = world.start().await;
    for model in ["org/writer", "org/half"] {
        site.gate.store(site.sent.load(Relaxed) + 2 * PARTS as u64, Relaxed);
        link.order(download(Inference, model)).await;
        link.wait("bytes arrive", |state| {
            state.downloads.last().is_some_and(|one| one.model == model && one.done > PARTS as u64)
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
    site.model("org/private", "qwen3", KB, json!({}));
    site.lock("org/private");
    site.model("org/sound", "whisper", KB, json!({}));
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

/// Ends the server by force, as a power failure does.
async fn kill(world: &World) {
    let server = world.server();
    // The number 0 only asks if it runs.
    let signal = |number| stage::signal(server, number);
    signal(libc::SIGKILL);
    until("the server is gone", || !signal(0)).await;
}

fn folder(world: &World, id: &str) -> PathBuf {
    world.path(".cache/huggingface/hub").join(format!("models--{}", id.replace('/', "--")))
}

/// Compares the files of a stopped download with the site. The result is the names of the files.
fn check_blobs(world: &World, site: &Site, id: &str) -> BTreeSet<String> {
    let files = fs::read_dir(folder(world, id).join("blobs")).into_iter().flatten().map(|file| file.unwrap().path());
    let check = |path: PathBuf| {
        let name = path.file_name().unwrap().to_str().unwrap().to_string();
        let (bytes, etag) = (fs::read(&path).unwrap(), name.trim_end_matches(".incomplete"));
        let content = site.find(etag).unwrap();
        assert!(content.starts_with(&bytes) && (etag != name || content.len() == bytes.len()), "{id} {name}");
        name
    };
    files.map(check).collect()
}

/// All links of the complete models lead to a file, and no other file is in the cache.
fn check_models(world: &World, site: &Site, id: &str) {
    let mut used = BTreeSet::new();
    let mut folders = vec![folder(world, id).join("snapshots")];
    while let Some(folder) = folders.pop() {
        for path in fs::read_dir(folder).into_iter().flatten().map(|entry| entry.unwrap().path()) {
            match fs::read_link(&path) {
                Ok(link) => {
                    assert!(path.exists(), "{} leads to nothing", path.display());
                    used.insert(link.file_name().unwrap().to_str().unwrap().to_string());
                }
                Err(_) if path.is_dir() => folders.push(path),
                Err(_) => {}
            }
        }
    }
    assert_eq!(check_blobs(world, site, id), used, "{id}");
}

#[tokio::test]
async fn a_download_continues_after_the_server_ends_by_force() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", 300 * KB, json!({"speed": 1000}));
    site.gate.store(200 * KB as u64, Relaxed);
    let mut link = world.start().await;
    link.order(download(Inference, "org/writer")).await;
    link.wait("the first bytes", |state| done(state) > 0).await;
    kill(&world).await;
    let mut link = world.start().await;
    link.settle().await;
    assert_eq!(link.state.inference.next.as_deref(), Some("org/writer"));
    link.order(Order::ForgetDownload { model: "org/writer".into() }).await;
    link.settle().await;
    assert!(link.state.downloads.is_empty() && !folder(&world, "org/writer").exists());
}

#[tokio::test]
async fn a_download_that_ends_when_nobody_wants_it_is_complete_or_gone() {
    let (mut world, site) = world().await;
    site.model("org/writer", "qwen3", KB, json!({"speed": 1000}));
    let mut link = world.start().await;
    let mut dice = Dice(1);
    for _ in 0..60 {
        link.order(download(Inference, "org/writer")).await;
        // The critical moment is short, so the pauses are in microseconds.
        tokio::time::sleep(Duration::from_micros(dice.roll(12_000) as u64)).await;
        link.order(Order::ForgetDownload { model: "org/writer".into() }).await;
        link.settle().await;
        assert!(link.state.downloads.is_empty());
        check_models(&world, &site, "org/writer");
        let _ = fs::remove_dir_all(folder(&world, "org/writer"));
    }
}

/// Random orders, failures of the site, new commits, and new starts of the server.
#[tokio::test]
async fn a_storm_ends_with_correct_files() {
    let mut dice = Dice(std::env::var("SEED").map_or(1, |seed| seed.parse().unwrap()));
    let (mut world, site) = world().await;
    let models = ["org/one", "org/two"];
    for model in models {
        site.model(model, "qwen3", (dice.roll(900) + 1) * KB, json!({"speed": 1000}));
    }
    // An older version of this model is complete. It must stay.
    let old = world.model("org/two", "qwen3", 1000, json!({}));
    site.trouble.store(dice.roll(50) as u64, Relaxed);
    let mut link = world.start().await;
    for _ in 0..14 {
        let model = models[dice.roll(2)].to_string();
        let start = Order::Download { role: Inference, model: model.clone() };
        match dice.roll(14) {
            0..5 => link.order(start).await,
            5..7 => {
                link.order(Order::StopDownload { model: model.clone() }).await;
                link.settle().await;
                check_blobs(&world, &site, &model);
            }
            // A stop and a start in one moment.
            7..9 => {
                for _ in 0..dice.roll(20) {
                    link.order(Order::StopDownload { model: model.clone() }).await;
                    link.order(start.clone()).await;
                }
            }
            9..11 => link.order(Order::ForgetDownload { model }).await,
            11 => site.change(&model),
            12 => {
                world.stop();
                link = world.start().await;
            }
            _ => {
                kill(&world).await;
                link = world.start().await;
            }
        }
        tokio::time::sleep(Duration::from_millis(dice.roll(60) as u64)).await;
    }
    site.trouble.store(0, Relaxed);
    for model in models {
        link.order(Order::ForgetDownload { model: model.into() }).await;
    }
    link.order(download(Inference, "org/one")).await;
    link.settle().await;
    let is_one = |state: &State| is_ready(Inference)(state) && state.inference.model.as_deref() == Some("org/one");
    link.wait("the model runs", is_one).await;
    for model in models {
        check_models(&world, &site, model);
    }
    let (revision, files) = site.newest("org/one");
    let one = folder(&world, "org/one");
    assert_eq!(fs::read_to_string(one.join("refs/main")).unwrap(), revision);
    for name in files.iter().filter(|name| *name != "model.gguf") {
        assert!(fs::read(one.join("snapshots").join(&revision).join(name)).unwrap() == **site.content("org/one", name));
    }
    assert!(old.join("model.safetensors").exists());
}
