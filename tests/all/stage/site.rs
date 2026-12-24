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
    /// Of 100 requests, this number has a problem, each time another one.
    pub trouble: AtomicU64,
    requests: AtomicU64,
    /// The files arrive with a wrong byte.
    pub is_damaged: AtomicBool,
    /// The site does not answer.
    pub is_away: AtomicBool,
    /// The site waits when it sent this number of bytes. 0 is no limit.
    pub gate: AtomicU64,
    pub address: Mutex<String>,
}

#[derive(Clone)]
struct Model {
    config: Value,
    gated: bool,
    /// The list has this model, but its page is closed.
    closed: bool,
    /// The files of each commit, the newest last.
    commits: Vec<(String, Files)>,
}

type Files = BTreeMap<String, File>;

#[derive(Clone)]
struct File {
    bytes: Arc<Vec<u8>>,
    is_large: bool,
    etag: String,
}

impl File {
    fn new(bytes: Vec<u8>, is_large: bool) -> File {
        let etag = match is_large {
            true => hex(&Sha256::digest(&bytes)),
            false => hex(&Sha1::digest([format!("blob {}\0", bytes.len()).as_bytes(), &bytes].concat())),
        };
        File { bytes: Arc::new(bytes), is_large, etag }
    }
}

impl Model {
    /// The files of a commit. A tag names the newest one.
    fn files(&self, revision: &str) -> Option<&Files> {
        let mut commits = self.commits.iter().rev();
        commits.find(|(name, _)| name == revision || revision == TAGGED).map(|(_, files)| files)
    }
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
            .route("/cdn/{owner}/{name}/{revision}/{*file}", get(file))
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
            ("config.json".to_string(), File::new(config.to_string().into_bytes(), false)),
            ("fake.json".to_string(), File::new(behavior.to_string().into_bytes(), false)),
            ("tokenizer.json".to_string(), File::new(b"{}".to_vec(), false)),
            ("model.safetensors".to_string(), File::new(weights.collect(), true)),
            ("extra/notes #1.txt".to_string(), File::new(b"a note".to_vec(), false)),
            ("model.gguf".to_string(), File::new(b"not wanted".to_vec(), false)),
        ]);
        let model = Model { config, gated: false, closed: false, commits: vec![(REVISION.to_string(), files)] };
        self.models.lock().unwrap().insert(id.to_string(), model);
    }

    /// The owner changes the weights. The files of the old commit stay on the site.
    pub fn change(&self, id: &str) {
        let mut models = self.models.lock().unwrap();
        let commits = &mut models.get_mut(id).unwrap().commits;
        let mut files = commits.last().unwrap().1.clone();
        let weights = files.get_mut("model.safetensors").unwrap();
        *weights = File::new(weights.bytes.iter().rev().chain(&[7; 999]).copied().collect(), true);
        commits.push((format!("{:040x}", commits.len()), files));
    }

    /// The newest commit, and the names of its files.
    pub fn newest(&self, id: &str) -> (String, Vec<String>) {
        let models = self.models.lock().unwrap();
        let (revision, files) = models[id].commits.last().unwrap();
        (revision.clone(), files.keys().cloned().collect())
    }

    /// A random number if this request has a problem.
    fn has_trouble(&self) -> Option<u64> {
        let chance = random(self.requests.fetch_add(1, Relaxed));
        (chance % 100 < self.trouble.load(Relaxed)).then_some(chance / 100)
    }

    /// The content with this etag, from all models and commits.
    pub fn find(&self, etag: &str) -> Option<Arc<Vec<u8>>> {
        let models = self.models.lock().unwrap();
        let mut files = models.values().flat_map(|model| &model.commits).flat_map(|(_, files)| files.values());
        files.find(|file| file.etag == etag).map(|file| file.bytes.clone())
    }

    pub fn lock(&self, id: &str) {
        self.models.lock().unwrap().get_mut(id).unwrap().gated = true;
    }

    pub fn close(&self, id: &str) {
        self.models.lock().unwrap().get_mut(id).unwrap().closed = true;
    }

    pub fn content(&self, id: &str, name: &str) -> Arc<Vec<u8>> {
        self.models.lock().unwrap()[id].commits.last().unwrap().1[name].bytes.clone()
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
        let files = &model.commits.last().unwrap().1;
        let names: Vec<_> = files.keys().map(|name| json!({"rfilename": name})).collect();
        json!({"id": id, "config": model.config, "downloads": id.len(), "gated": model.gated, "siblings": names})
    });
    json_answer(found.collect())
}

async fn files(State(site): State<Arc<Site>>, Path((owner, name)): Path<(String, String)>) -> Response {
    list(&site, &owner, &name, None)
}

async fn files_of_tag(
    State(site): State<Arc<Site>>,
    Path((owner, name, _)): Path<(String, String, String)>,
) -> Response {
    list(&site, &owner, &name, Some(TAGGED))
}

fn list(site: &Site, owner: &str, name: &str, tag: Option<&str>) -> Response {
    if site.is_away.load(Relaxed) || site.has_trouble().is_some() {
        return StatusCode::BAD_GATEWAY.into_response();
    }
    let Some(model) = site.get(owner, name) else { return StatusCode::NOT_FOUND.into_response() };
    if model.closed {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (newest, files) = model.commits.last().unwrap();
    let files = files.iter().map(|(name, File { bytes, is_large, etag })| match is_large {
        true => json!({"rfilename": name, "size": bytes.len(), "blobId": "ab", "lfs": {"sha256": etag}}),
        false => json!({"rfilename": name, "size": bytes.len(), "blobId": etag}),
    });
    let (files, sha) = (files.collect::<Vec<_>>(), tag.unwrap_or(newest));
    json_answer(json!({"id": format!("{owner}/{name}"), "sha": sha, "config": model.config, "siblings": files}))
}

/// As Hugging Face does, this sends the client to another address.
async fn page(
    State(site): State<Arc<Site>>,
    Path((owner, name, revision, file)): Path<(String, String, String, String)>,
) -> Response {
    match site.get(&owner, &name) {
        Some(model) if model.gated => StatusCode::UNAUTHORIZED.into_response(),
        Some(_) => {
            let file = file.replace(' ', "%20").replace('#', "%23");
            (StatusCode::FOUND, [(header::LOCATION, format!("/cdn/{owner}/{name}/{revision}/{file}"))]).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn file(
    State(site): State<Arc<Site>>,
    Path((owner, name, revision, file)): Path<(String, String, String, String)>,
    headers: HeaderMap,
) -> Response {
    if site.failures.load(Relaxed) > 0 {
        site.failures.fetch_sub(1, Relaxed);
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let model = site.get(&owner, &name).unwrap();
    let Some(files) = model.files(&revision) else { return StatusCode::NOT_FOUND.into_response() };
    let content = files[&file].bytes.clone();
    let range = headers[header::RANGE].to_str().unwrap().strip_prefix("bytes=").unwrap().to_string();
    let (from, to) = range.split_once('-').unwrap();
    let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
    let mut bytes = content[from..=to].to_vec();
    if site.is_damaged.load(Relaxed) {
        bytes[0] ^= 1;
    }
    let mut is_cut = false;
    if let Some(kind) = site.has_trouble() {
        match kind % 7 {
            0 => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            1 => return StatusCode::TOO_MANY_REQUESTS.into_response(),
            // The direct address is too old.
            2 => return StatusCode::FORBIDDEN.into_response(),
            // The answer is too short, or it is the complete file.
            3 => bytes.truncate(bytes.len() / 2),
            4 => return (StatusCode::OK, content.to_vec()).into_response(),
            // The connection closes.
            5 => is_cut = true,
            _ => {
                let page =
                    format!("/{owner}/{name}/resolve/{revision}/{}", file.replace(' ', "%20").replace('#', "%23"));
                return (StatusCode::FOUND, [(header::LOCATION, page)]).into_response();
            }
        }
    }
    let mut parts: Vec<_> = bytes.chunks(16 << 10).map(|part| Ok(part.to_vec())).collect();
    if is_cut {
        parts.truncate(parts.len() / 2);
        parts.push(Err(std::io::Error::other("the connection closes")));
    }
    let stream = futures_util::stream::unfold((site, parts.into_iter()), |(site, mut parts)| async {
        let part = parts.next()?;
        while (1..=site.sent.load(Relaxed)).contains(&site.gate.load(Relaxed)) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        site.sent.fetch_add(part.as_ref().map_or(0, Vec::len) as u64, Relaxed);
        Some((part, (site, parts)))
    });
    (StatusCode::PARTIAL_CONTENT, Body::from_stream(stream)).into_response()
}

/// A number that looks random, and is always the same for the same input.
pub fn random(number: u64) -> u64 {
    let mut mix = number.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    mix = (mix ^ (mix >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mix = (mix ^ (mix >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    mix ^ (mix >> 31)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
