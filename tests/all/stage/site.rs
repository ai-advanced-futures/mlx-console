//! A fake Hugging Face: a search, file lists, and files that arrive in ranges.

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const REVISION: &str = "00ff00ff00ff00ff00ff00ff00ff00ff00ff00ff";
/// The commit that each other branch or tag names.
pub const TAGGED: &str = "11ee11ee11ee11ee11ee11ee11ee11ee11ee11ee";

#[derive(Default)]
pub struct Site {
    models: Mutex<BTreeMap<String, Model>>,
    /// All bytes that the site sent for files.
    pub sent: AtomicU64,
    /// The next requests for files fail.
    pub failures: AtomicU64,
    /// The files arrive with a wrong byte.
    pub is_damaged: AtomicBool,
    /// The site does not answer.
    pub is_away: AtomicBool,
    /// The time to send 1 MB to all clients together, in milliseconds.
    pub pause: AtomicU64,
    turn: tokio::sync::Mutex<()>,
    pub address: Mutex<String>,
}

#[derive(Clone)]
struct Model {
    config: Value,
    gated: bool,
    /// The list has this model, but its page is closed.
    closed: bool,
    files: BTreeMap<String, Arc<Vec<u8>>>,
}

impl Site {
    /// Starts the site on a free port.
    pub async fn open() -> Arc<Site> {
        let site = Arc::new(Site::default());
        let app = Router::new()
            .route("/api/models", get(search))
            .route("/api/models/{owner}/{name}", get(files))
            .route("/api/models/{owner}/{name}/revision/{revision}", get(files_of_tag))
            .route("/{owner}/{name}/resolve/{revision}/{*file}", get(page))
            .route("/cdn/{owner}/{name}/{*file}", get(file))
            .with_state(site.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        *site.address.lock().unwrap() = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async { axum::serve(listener, app).await });
        site
    }

    pub fn address(&self) -> String {
        self.address.lock().unwrap().clone()
    }

    /// Adds a model with weights of this size. The fake program reads `behavior`.
    pub fn model(&self, id: &str, kind: &str, size: usize, behavior: Value) {
        let mut seed = 7_u32;
        let weights = (0..size).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        });
        let config = json!({"model_type": kind});
        let files = BTreeMap::from([
            ("config.json".to_string(), Arc::new(config.to_string().into_bytes())),
            ("fake.json".to_string(), Arc::new(behavior.to_string().into_bytes())),
            ("tokenizer.json".to_string(), Arc::new(b"{}".to_vec())),
            ("model.safetensors".to_string(), Arc::new(weights.collect())),
            ("extra/notes #1.txt".to_string(), Arc::new(b"a note".to_vec())),
            ("model.gguf".to_string(), Arc::new(b"not wanted".to_vec())),
        ]);
        self.models.lock().unwrap().insert(id.to_string(), Model { config, gated: false, closed: false, files });
    }

    pub fn lock(&self, id: &str) {
        self.models.lock().unwrap().get_mut(id).unwrap().gated = true;
    }

    pub fn close(&self, id: &str) {
        self.models.lock().unwrap().get_mut(id).unwrap().closed = true;
    }

    pub fn content(&self, id: &str, name: &str) -> Arc<Vec<u8>> {
        self.models.lock().unwrap()[id].files[name].clone()
    }

    fn get(&self, owner: &str, name: &str) -> Option<Model> {
        self.models.lock().unwrap().get(&format!("{owner}/{name}")).cloned()
    }
}

fn json_answer(value: Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], value.to_string()).into_response()
}

async fn search(State(site): State<Arc<Site>>, RawQuery(query): RawQuery) -> Response {
    let query = query.unwrap_or_default();
    let text = query.split('&').find_map(|part| part.strip_prefix("search=")).unwrap_or_default().to_lowercase();
    let models = site.models.lock().unwrap();
    let found = models.iter().filter(|(id, _)| id.to_lowercase().contains(&text)).map(|(id, model)| {
        let names: Vec<_> = model.files.keys().map(|name| json!({"rfilename": name})).collect();
        json!({"id": id, "config": model.config, "downloads": id.len(), "gated": model.gated, "siblings": names})
    });
    json_answer(found.collect())
}

async fn files(State(site): State<Arc<Site>>, Path((owner, name)): Path<(String, String)>) -> Response {
    list(&site, &owner, &name, REVISION)
}

async fn files_of_tag(
    State(site): State<Arc<Site>>,
    Path((owner, name, _)): Path<(String, String, String)>,
) -> Response {
    list(&site, &owner, &name, TAGGED)
}

fn list(site: &Site, owner: &str, name: &str, revision: &str) -> Response {
    if site.is_away.load(Relaxed) {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let Some(model) = site.get(owner, name) else { return StatusCode::NOT_FOUND.into_response() };
    if model.closed {
        return StatusCode::FORBIDDEN.into_response();
    }
    let files = model.files.iter().map(|(name, content)| {
        match name.ends_with(".safetensors") {
            true => json!({"rfilename": name, "size": content.len(), "blobId": "ab", "lfs": {"sha256": hex(&Sha256::digest(&**content))}}),
            false => {
                let git = [format!("blob {}\0", content.len()).as_bytes(), content].concat();
                json!({"rfilename": name, "size": content.len(), "blobId": hex(&Sha1::digest(git))})
            }
        }
    });
    let files = files.collect::<Vec<_>>();
    json_answer(json!({"id": format!("{owner}/{name}"), "sha": revision, "config": model.config, "siblings": files}))
}

/// As Hugging Face does, this sends the client to another address.
async fn page(
    State(site): State<Arc<Site>>,
    Path((owner, name, _, file)): Path<(String, String, String, String)>,
) -> Response {
    match site.get(&owner, &name) {
        Some(model) if model.gated => StatusCode::UNAUTHORIZED.into_response(),
        Some(_) => {
            let file = file.replace(' ', "%20").replace('#', "%23");
            (StatusCode::FOUND, [(header::LOCATION, format!("/cdn/{owner}/{name}/{file}"))]).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn file(
    State(site): State<Arc<Site>>,
    Path((owner, name, file)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if site.failures.load(Relaxed) > 0 {
        site.failures.fetch_sub(1, Relaxed);
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let content = site.get(&owner, &name).unwrap().files[&file].clone();
    let range = headers[header::RANGE].to_str().unwrap().strip_prefix("bytes=").unwrap().to_string();
    let (from, to) = range.split_once('-').unwrap();
    let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
    let mut bytes = content[from..=to].to_vec();
    if site.is_damaged.load(Relaxed) {
        bytes[0] ^= 1;
    }
    let parts: Vec<Vec<u8>> = bytes.chunks(1 << 20).map(<[u8]>::to_vec).collect();
    let stream = futures_util::stream::unfold((site, parts.into_iter()), |(site, mut parts)| async {
        let part = parts.next()?;
        let turn = site.turn.lock().await;
        tokio::time::sleep(Duration::from_millis(site.pause.load(Relaxed))).await;
        site.sent.fetch_add(part.len() as u64, Relaxed);
        drop(turn);
        Some((Ok::<_, std::io::Error>(part), (site, parts)))
    });
    (StatusCode::PARTIAL_CONTENT, Body::from_stream(stream)).into_response()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
