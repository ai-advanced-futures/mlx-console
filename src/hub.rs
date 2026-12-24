//! The models on Hugging Face: search, sizes, and files.

use crate::library::{self, Skill, TOKENIZERS};
use crate::proto::{Found, Role};
use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use futures_util::future::try_join_all;
use reqwest::{Response, StatusCode, header};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

/// The number of models that one search shows.
const SHOWN: usize = 30;
/// The pause before the second try. Each pause after it is two times as long.
const PAUSE: Duration = Duration::from_millis(if cfg!(debug_assertions) { 5 } else { 1_000 });

pub struct Hub {
    http: reqwest::Client,
    site: String,
    /// Reads the login of the user. `None` if the site is not the real one, because no other site gets it.
    login: Option<fn() -> Option<String>>,
    /// The login in use. The app reads it only after Hugging Face asks for one.
    token: Mutex<Option<String>>,
    /// The sizes that this server knows, so that a new search needs fewer requests.
    sizes: Mutex<BTreeMap<String, u64>>,
}

/// The files of a model.
pub struct Repo {
    pub revision: String,
    pub files: Vec<RemoteFile>,
    pub skill: Skill,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RemoteFile {
    pub name: String,
    pub size: u64,
    /// The name of the content in the cache.
    pub etag: String,
    /// The etag is the SHA-256 of the content.
    pub is_large: bool,
}

#[derive(Deserialize)]
struct Item {
    id: String,
    #[serde(default)]
    sha: String,
    #[serde(default)]
    config: Value,
    #[serde(default)]
    siblings: Vec<Sibling>,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    gated: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sibling {
    rfilename: String,
    size: Option<u64>,
    blob_id: Option<String>,
    lfs: Option<Lfs>,
}

#[derive(Deserialize)]
struct Lfs {
    sha256: String,
}

impl Item {
    fn has(&self, name: &str) -> bool {
        self.siblings.iter().any(|file| file.rfilename == name)
    }

    fn skill(&self) -> Result<Skill, String> {
        library::skill(&self.config, |name| self.has(name))
    }

    /// The size of the weights.
    fn weights(&self) -> u64 {
        let is_weight = |file: &&Sibling| file.rfilename.ends_with(".safetensors") && !file.rfilename.contains('/');
        self.siblings.iter().filter(is_weight).filter_map(|file| file.size).sum()
    }

    /// The files that the model needs.
    fn repo(self) -> Result<Repo> {
        let skill = self.skill().map_err(|reason| anyhow!("{reason}"))?;
        let is_hex = |text: &str| !text.is_empty() && text.chars().all(|letter| letter.is_ascii_hexdigit());
        let mut files = Vec::new();
        for file in self.siblings {
            // The name becomes a path on this Mac, so it must stay in the model folder.
            let is_safe = file.rfilename.split('/').all(|part| !matches!(part, "" | "." | ".."));
            let (etag, is_large) = match (file.lfs, file.blob_id) {
                (Some(lfs), _) => (lfs.sha256, true),
                (None, blob) => (blob.unwrap_or_default(), false),
            };
            if !is_safe || !is_hex(&etag) {
                bail!("the file {} has a name that is not correct", file.rfilename);
            }
            if is_wanted(&file.rfilename) {
                files.push(RemoteFile { name: file.rfilename, size: file.size.unwrap_or(0), etag, is_large });
            }
        }
        if !is_hex(&self.sha) || files.is_empty() {
            bail!("the model has no files");
        }
        Ok(Repo { revision: self.sha, files, skill })
    }
}

impl Hub {
    pub fn new() -> Result<Hub> {
        const REAL: &str = "https://huggingface.co";
        let site = std::env::var("HF_ENDPOINT").unwrap_or(REAL.into());
        let site = site.trim_end_matches('/');
        Hub::at(site, (site == REAL).then_some(saved_token))
    }

    pub fn at(site: &str, login: Option<fn() -> Option<String>>) -> Result<Hub> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .tcp_nodelay(true)
            .build()?;
        Ok(Hub { http, site: site.into(), login, token: Mutex::new(None), sizes: Mutex::new(BTreeMap::new()) })
    }

    /// The models for a role that have this text in their name, the most popular first.
    pub async fn search(&self, role: Role, text: &str) -> Result<Vec<Found>> {
        // Decision models have no common tag yet. These are the tags in use.
        let tags: &[&str] = match role {
            Role::System1 => &["mlx,decision-model", "mlx,systemone", "decision-model", "system-one"],
            Role::Inference => &["mlx"],
        };
        let lists = try_join_all(tags.iter().map(|tags| self.list(tags, text))).await?;
        let mut items: Vec<Item> = lists.into_iter().flatten().collect();
        items.sort_by(|a, b| b.downloads.cmp(&a.downloads).then(a.id.cmp(&b.id)));
        items.dedup_by(|a, b| a.id == b.id);

        let fits = |item: &Item| {
            item.skill().is_ok_and(|skill| skill.role == role)
                && TOKENIZERS.iter().any(|name| item.has(name))
                && item.siblings.iter().any(|file| file.rfilename.ends_with(".safetensors"))
        };
        let items: Vec<Item> = items.into_iter().filter(fits).take(SHOWN).collect();
        let sizes: Vec<_> = items.iter().map(|item| self.size(&item.id)).collect();
        let sizes: Vec<_> = futures_util::stream::iter(sizes).buffered(10).collect().await;
        let mut found = Vec::new();
        for (item, size) in items.into_iter().zip(sizes) {
            let size = match size {
                Ok(size) => size,
                // The owner removed or closed this model after the list was made.
                Err(problem) if problem.is::<Refused>() => continue,
                Err(problem) => return Err(problem),
            };
            found.push(Found {
                own_program: item.skill().is_ok_and(|skill| skill.own_program),
                gated: item.gated != Value::Bool(false) && !item.gated.is_null(),
                size,
                downloads: item.downloads,
                id: item.id,
                role,
            });
        }
        found.retain(|model| model.size > 0);
        Ok(found)
    }

    async fn list(&self, tags: &str, text: &str) -> Result<Vec<Item>> {
        let mut query = vec![("search", text), ("sort", "downloads"), ("direction", "-1"), ("limit", "100")];
        query.extend(tags.split(',').map(|tag| ("filter", tag)));
        query.extend(["config", "siblings", "downloads", "gated"].map(|part| ("expand[]", part)));
        let url = reqwest::Url::parse_with_params(&format!("{}/api/models", self.site), query)?;
        let list = self.get(url.as_str(), None).await?;
        serde_json::from_slice(&list.bytes().await?).context("Hugging Face sent an answer that the app cannot read")
    }

    async fn size(&self, id: &str) -> Result<u64> {
        if let Some(size) = self.sizes.lock().unwrap().get(id) {
            return Ok(*size);
        }
        let size = self.item(id, None).await?.weights();
        self.sizes.lock().unwrap().insert(id.to_string(), size);
        Ok(size)
    }

    async fn item(&self, id: &str, revision: Option<&str>) -> Result<Item> {
        let mut path = vec!["api", "models"];
        path.extend(id.split('/'));
        path.extend(revision.into_iter().flat_map(|revision| ["revision", revision]));
        let answer = self.get(&format!("{}?blobs=true", self.url(path)), None).await?;
        serde_json::from_slice(&answer.bytes().await?).context("Hugging Face sent an answer that the app cannot read")
    }

    /// An address of the site. A name can contain characters that have a meaning in an address, such as #.
    fn url<'a>(&self, path: impl IntoIterator<Item = &'a str>) -> String {
        let mut url = reqwest::Url::parse(&self.site).expect("the address of the site is correct");
        if let Ok(mut parts) = url.path_segments_mut() {
            parts.pop_if_empty().extend(path);
        }
        url.into()
    }

    pub async fn repo(&self, id: &str, revision: Option<&str>) -> Result<Repo> {
        self.item(id, revision).await?.repo()
    }

    pub fn file(&self, id: &str, revision: &str, name: &str) -> Source {
        let path = id.split('/').chain(["resolve", revision]).chain(name.split('/'));
        Source { page: self.url(path), direct: Mutex::new(None) }
    }

    /// Reads the bytes `from..to` of a file. `count` gets the size of each part that arrives.
    pub async fn read(&self, source: &Source, from: u64, to: u64, count: &impl Fn(i64)) -> Result<Vec<u8>> {
        let mut wait = PAUSE;
        loop {
            let mut bytes = Vec::with_capacity((to - from) as usize);
            let direct = source.direct.lock().unwrap().clone();
            let result = async {
                let url = direct.as_deref().unwrap_or(&source.page);
                let mut answer = self.get(url, Some((from, to))).await?;
                source.direct.lock().unwrap().replace(answer.url().to_string());
                while let Some(part) = answer.chunk().await? {
                    count(part.len() as i64);
                    bytes.extend(part);
                    // A site without ranges sends the complete file each time.
                    if bytes.len() as u64 > to - from {
                        break;
                    }
                }
                if bytes.len() as u64 != to - from {
                    bail!(Busy(format!("Hugging Face sent {} bytes, not {}", bytes.len(), to - from)));
                }
                Ok(())
            };
            let Err(problem) = result.await else { return Ok(bytes) };
            count(-(bytes.len() as i64));
            // A direct address works for one hour only.
            *source.direct.lock().unwrap() = None;
            let final_answer = problem.is::<Refused>() && direct.is_none();
            if final_answer || wait > PAUSE * 16 {
                return Err(problem);
            }
            tokio::time::sleep(wait).await;
            wait *= 2;
        }
    }

    async fn get(&self, url: &str, range: Option<(u64, u64)>) -> Result<Response> {
        let ask = |token: Option<String>| {
            let mut ask = self.http.get(url);
            if let Some((from, to)) = range {
                ask = ask.header(header::RANGE, format!("bytes={from}-{}", to - 1));
            }
            if let Some(token) = token.filter(|_| url.starts_with(&self.site)) {
                ask = ask.bearer_auth(token);
            }
            ask.send()
        };
        let known = self.token.lock().unwrap().clone();
        let offline = "no connection to Hugging Face";
        let mut answer = ask(known.clone()).await.context(offline)?;
        let needs_login = |status| matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN);
        // The user can log in while the server runs.
        if needs_login(answer.status())
            && let Some(token) = self.login.and_then(|login| login()).filter(|token| known.as_ref() != Some(token))
        {
            *self.token.lock().unwrap() = Some(token.clone());
            answer = ask(Some(token)).await.context(offline)?;
        }
        match answer.status() {
            status if status.is_success() => Ok(answer),
            status if needs_login(status) => Err(Refused(
                "the owner asks for a login. Accept the terms on the model page, then run: uvx hf auth login".into(),
            ))?,
            StatusCode::NOT_FOUND => Err(Refused("Hugging Face does not have this model".into()))?,
            StatusCode::TOO_MANY_REQUESTS => Err(Busy("Hugging Face got too many requests".into()))?,
            status => Err(Busy(format!("Hugging Face answered {status}")))?,
        }
    }
}

/// The address of a file, and the direct address that Hugging Face gives for it.
pub struct Source {
    page: String,
    direct: Mutex<Option<String>>,
}

/// An answer that stays the same, so a second try does not help.
#[derive(Debug)]
struct Refused(String);

/// A problem of the site that ends after some time.
#[derive(Debug)]
struct Busy(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}
impl std::error::Error for Busy {}

/// True if the same request can work later, for example when the connection is back.
pub fn can_work_later(problem: &anyhow::Error) -> bool {
    problem.chain().any(|cause| cause.is::<reqwest::Error>() || cause.is::<Busy>())
}

/// False for weights of other programs, which can be very large.
fn is_wanted(name: &str) -> bool {
    let other = [".gguf", ".bin", ".pt", ".pth", ".ckpt", ".onnx", ".onnx_data", ".h5", ".msgpack", ".tflite", ".ot"];
    !other.iter().any(|end| name.to_lowercase().ends_with(end))
}

/// The login that `hf auth login` saved.
fn saved_token() -> Option<String> {
    let set = |name| std::env::var(name).ok().filter(|text| !text.trim().is_empty());
    let token = set("HF_TOKEN").or_else(|| {
        let file = set("HF_TOKEN_PATH").map_or_else(
            || set("HF_HOME").map_or(crate::paths::home().join(".cache/huggingface"), Into::into).join("token"),
            Into::into,
        );
        std::fs::read_to_string(file).ok()
    });
    token.map(|token| token.trim().to_string()).filter(|token| !token.is_empty())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::HeaderMap;
    use serde_json::json;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::Relaxed};

    /// Starts a site with these pages. The result is its address.
    pub async fn site(pages: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async { axum::serve(listener, pages).await });
        address
    }

    #[tokio::test]
    async fn a_new_login_works_without_a_restart() {
        static LOGINS: AtomicUsize = AtomicUsize::new(0);
        let page = |headers: HeaderMap| async move {
            match headers.get("authorization").and_then(|login| login.to_str().ok()) {
                Some("Bearer new") => (axum::http::StatusCode::OK, "[]"),
                _ => (axum::http::StatusCode::UNAUTHORIZED, ""),
            }
        };
        let site = site(Router::new().fallback(page)).await;
        let login = || Some(["old", "new"][LOGINS.fetch_add(1, Relaxed).min(1)].to_string());
        let hub = Hub::at(&site, Some(login)).unwrap();
        let problem = hub.search(Role::Inference, "").await.err().unwrap();
        assert!(problem.to_string().starts_with("the owner asks for a login"), "{problem}");
        assert_eq!(hub.search(Role::Inference, "").await.unwrap().len(), 0);
        // The site of another company never gets the login.
        let other = Hub::at(&site, None).unwrap();
        assert!(other.search(Role::Inference, "").await.is_err());
    }

    #[tokio::test]
    async fn a_site_without_ranges_does_not_fill_the_memory() {
        let endless = || async {
            Body::from_stream(futures_util::stream::repeat_with(|| Ok::<_, std::io::Error>(vec![0_u8; 1000])))
        };
        let hub = Hub::at(&site(Router::new().fallback(endless)).await, None).unwrap();
        let count = AtomicI64::new(0);
        let add = |bytes| assert!(count.fetch_add(bytes, Relaxed) < 100_000, "the answer has no end");
        let source = hub.file("org/name", "abc", "model.safetensors");
        let end = tokio::time::timeout(Duration::from_secs(60), hub.read(&source, 5_000, 9_000, &add)).await;
        let problem = end.expect("the read must end").unwrap_err();
        assert!(can_work_later(&problem) && problem.to_string().ends_with("bytes, not 4000"), "{problem}");
        assert_eq!(count.into_inner(), 0);
    }

    #[test]
    fn the_files_of_a_model_stay_in_its_folder() {
        let repo = |name: &str, etag: &str| {
            let files = json!([
                {"rfilename": name, "size": 7, "blobId": etag},
                {"rfilename": "model.safetensors", "size": 9, "blobId": "1", "lfs": {"sha256": "ff00"}},
                {"rfilename": "model.gguf", "size": 5, "blobId": "2"},
            ]);
            let item = json!({"id": "org/name", "sha": "abc", "config": {"model_type": "qwen3"}, "siblings": files});
            serde_json::from_value::<Item>(item).unwrap().repo()
        };
        let good = repo("a/b.json", "0a").unwrap();
        let files: Vec<_> =
            good.files.iter().map(|file| (file.name.as_str(), file.etag.as_str(), file.is_large)).collect();
        assert_eq!(files, [("a/b.json", "0a", false), ("model.safetensors", "ff00", true)]);
        for name in ["../a", "a/../../b", "/etc/a", "a//b", "", ".", "a/"] {
            assert!(repo(name, "0a").is_err(), "{name}");
        }
        for etag in ["", "../a", "0a/b", "x"] {
            assert!(repo("a.json", etag).is_err(), "{etag}");
        }
    }

    #[test]
    fn a_name_keeps_its_meaning_in_an_address() {
        let hub = Hub::at("https://site.test", None).unwrap();
        let source = hub.file("org/name", "v1/2", "extra/notes #1?.txt");
        assert_eq!(source.page, "https://site.test/org/name/resolve/v1%2F2/extra/notes%20%231%3F.txt");
    }
}
