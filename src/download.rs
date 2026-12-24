//! Downloads into the Hugging Face cache. A stopped download continues where it stopped.

use crate::hub::{Hub, RemoteFile, Source, can_work_later};
use crate::paths;
use crate::proto::{Download, Role};
use crate::server::{Server, read_json, write_json};
use anyhow::{Context, Result, bail};
use aws_lc_rs::digest;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tokio::task::{AbortHandle, block_in_place, yield_now};
use tokio::time::{Instant, sleep};

/// The size of one request, and the number of requests at the same time. The tests have small files.
const PART: u64 = if cfg!(debug_assertions) { 64 << 10 } else { 4 << 20 };
const PARALLEL: usize = 12;
/// Disk space that stays free.
const SPARE: u64 = 2_000_000_000;
/// The pause before a new try when the connection is away.
const PAUSE: Duration = Duration::from_millis(if cfg!(debug_assertions) { 100 } else { 5_000 });

const FILE: &str = "downloads.json";

pub struct Downloads {
    hub: Arc<Hub>,
    jobs: Mutex<BTreeMap<String, Job>>,
}

#[derive(Default)]
struct Job {
    task: Option<AbortHandle>,
    /// The names of the files in the cache, to remove them if you do not want the model.
    blobs: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    #[serde(flatten)]
    download: Download,
    blobs: Vec<String>,
    /// The role waits for this model.
    #[serde(default)]
    is_next: bool,
}

#[derive(Default)]
struct Progress {
    total: AtomicU64,
    done: AtomicI64,
}

impl Downloads {
    pub fn new(hub: Arc<Hub>) -> Downloads {
        Downloads { hub, jobs: Mutex::new(BTreeMap::new()) }
    }

    /// Shows the downloads that did not end before the last stop of the server. The ones that the
    /// user did not stop continue.
    pub fn restore(&self, server: &Arc<Server>) {
        for Saved { download, blobs, is_next } in read_json::<Vec<Saved>>(FILE) {
            let Download { role, stopped, .. } = download;
            let model = download.model.clone();
            self.jobs.lock().unwrap().insert(model.clone(), Job { task: None, blobs });
            server.board.change(|state| {
                state.downloads.push(Download { rate: 0.0, ..download });
                if is_next && !stopped {
                    state.desk_mut(role).next = Some(model.clone());
                }
            });
            if !stopped {
                self.start(server, role, model);
            }
        }
    }

    /// Starts a download, or continues it.
    pub fn start(&self, server: &Arc<Server>, role: Role, model: String) {
        let revision = server.config().models.get(&model).and_then(|own| own.revision.clone());
        let mut jobs = self.jobs.lock().unwrap();
        let job = jobs.entry(model.clone()).or_default();
        if job.task.is_some() {
            return;
        }
        server.board.change(|state| match state.downloads.iter_mut().find(|download| download.model == model) {
            Some(download) => (download.stopped, download.problem) = (false, None),
            None => state.downloads.push(Download::new(&model, role)),
        });
        let server = server.clone();
        let task = tokio::spawn(async move {
            let result = loop {
                match server.downloads.run(&server, &model, revision.as_deref()).await {
                    Err(problem) if can_work_later(&problem) => {
                        let problem = Some(format!("{problem:#}"));
                        server.downloads.edit(&server, &model, |now| (now.rate, now.problem) = (0.0, problem));
                        sleep(PAUSE).await;
                    }
                    result => break result,
                }
            };
            {
                let mut jobs = server.downloads.jobs.lock().unwrap();
                // The user can stop a download at its last moment. Then this is not its result any more, and
                // the order to stop waits for this task. So the task must not wait for an order now.
                if jobs.get_mut(&model).and_then(|job| job.task.take()).is_none() {
                    return;
                }
                if result.is_ok() {
                    jobs.remove(&model);
                }
            }
            match result {
                Ok(()) => {
                    server.board.change(|state| state.downloads.retain(|download| download.model != model));
                    server.downloads.save(&server);
                    server.downloaded(role, &model);
                }
                Err(problem) => {
                    server.downloads.edit(&server, &model, |download| {
                        (download.stopped, download.problem) = (true, Some(format!("{problem:#}")));
                    });
                    server.downloads.stop(&server, &model);
                }
            }
        });
        job.task = Some(task.abort_handle());
    }

    pub fn stop(&self, server: &Server, model: &str) {
        let job = self.jobs.lock().unwrap().get_mut(model).map(|job| (job.task.take(), job.blobs.clone()));
        let (task, names) = job.unwrap_or_default();
        if let Some(task) = task {
            end(&task);
        }
        // The parts that were on their way are lost. Only the bytes on the disk count.
        let blobs = model_folder(&paths::hub(), model).join("blobs");
        let kept = |name: &String| size(&blobs.join(name)).or_else(|| size(&blobs.join(format!("{name}.incomplete"))));
        let done = names.iter().filter_map(kept).sum();
        self.edit(server, model, |download| {
            (download.stopped, download.rate, download.done) = (true, 0.0, done);
        });
        self.save(server);
    }

    /// Removes a download and the files that it made.
    pub fn forget(&self, server: &Server, model: &str) {
        self.stop(server, model);
        if let Some(job) = self.jobs.lock().unwrap().remove(model) {
            remove(&model_folder(&paths::hub(), model), &job.blobs);
        }
        server.board.change(|state| state.downloads.retain(|download| download.model != model));
        self.save(server);
    }

    /// Stops all downloads at the end of the server. They continue at the next start.
    pub fn pause(&self, server: &Server) {
        self.save(server);
        self.jobs.lock().unwrap().values_mut().filter_map(|job| job.task.take()).for_each(|task| task.abort());
    }

    async fn run(&self, server: &Arc<Server>, model: &str, revision: Option<&str>) -> Result<()> {
        let progress = Progress::default();
        let work = async {
            let repo = self.hub.repo(model, revision).await?;
            let weights = repo.files.iter().filter(|file| file.name.ends_with(".safetensors"));
            let size = weights.map(|file| file.size).sum();
            let contents = contents(&repo.files);
            let total = contents.iter().map(|file| file.size).sum();
            self.edit(server, model, |download| {
                (download.size, download.total, download.own_program) = (size, total, repo.skill.own_program);
            });
            let folder = model_folder(&paths::hub(), model);
            let blobs: Vec<String> = contents.iter().map(|file| file.etag.clone()).collect();
            // After a stop, the owner can have changed the model. Then the old parts have no use.
            let mut old = {
                let mut jobs = self.jobs.lock().unwrap();
                std::mem::replace(&mut jobs.entry(model.to_string()).or_default().blobs, blobs.clone())
            };
            old.retain(|name| !blobs.contains(name));
            remove(&folder, &old);
            // The next server must know the files, also if this one ends by force.
            self.save(server);
            fetch(&self.hub, &paths::hub(), model, &repo.revision, &repo.files, &progress).await?;
            // The cache keeps the commit of a branch or a tag in a file with that name.
            let name = revision.unwrap_or("main");
            if name != repo.revision {
                let link = folder.join("refs").join(name);
                fs::create_dir_all(link.parent().unwrap_or(&folder))?;
                fs::write(link, &repo.revision)?;
            }
            Ok(())
        };
        tokio::pin!(work);
        let mut last = (Instant::now(), None);
        let mut rate = 0.0;
        for count in 0_u64.. {
            tokio::select! {
                result = &mut work => return result,
                () = sleep(Duration::from_millis(250)) => {}
            }
            let done = progress.done.load(Relaxed);
            let now = Instant::now();
            if let Some(before) = last.1 {
                let new = (done - before) as f64 / (now - last.0).as_secs_f64();
                rate = if rate == 0.0 { new } else { rate * 0.7 + new * 0.3 };
            }
            let total = progress.total.load(Relaxed);
            // The rate starts after the first look, because the size on the disk is not a download.
            last = (now, (total > 0).then_some(done));
            if total > 0 {
                self.edit(server, model, |download| {
                    (download.done, download.rate, download.problem) = (done.max(0) as u64, rate.max(0.0), None);
                });
            }
            if count % 20 == 19 {
                self.save(server);
            }
        }
        unreachable!("the loop ends with the work")
    }

    fn edit(&self, server: &Server, model: &str, edit: impl FnOnce(&mut Download)) {
        server.board.change(|state| {
            if let Some(download) = state.downloads.iter_mut().find(|download| download.model == model) {
                edit(download);
            }
        });
    }

    fn save(&self, server: &Server) {
        // The lock also keeps the writes in their order.
        let jobs = self.jobs.lock().unwrap();
        let blobs = |model: &str| jobs.get(model).map(|job| job.blobs.clone()).unwrap_or_default();
        let saved: Vec<_> = server.board.read(|state| {
            let saved = |download: &Download| Saved {
                blobs: blobs(&download.model),
                is_next: state.desk(download.role).next.as_ref() == Some(&download.model),
                download: download.clone(),
            };
            state.downloads.iter().map(saved).collect()
        });
        write_json(FILE, &saved);
    }
}

fn model_folder(cache: &Path, id: &str) -> PathBuf {
    cache.join(format!("models--{}", id.replace('/', "--")))
}

/// The files without copies, the small ones first.
fn contents(files: &[RemoteFile]) -> Vec<&RemoteFile> {
    let mut contents: Vec<&RemoteFile> = files.iter().collect();
    contents.sort_by_key(|file| (file.size, &file.etag));
    contents.dedup_by_key(|file| &file.etag);
    contents
}

/// Downloads the files into the cache. The model appears there when all files are complete.
async fn fetch(
    hub: &Hub,
    cache: &Path,
    id: &str,
    revision: &str,
    files: &[RemoteFile],
    progress: &Progress,
) -> Result<()> {
    let folder = model_folder(cache, id);
    let blobs = folder.join("blobs");
    fs::create_dir_all(&blobs).with_context(|| format!("cannot make {}", paths::short(&blobs)))?;

    let contents = contents(files);
    let part = |file: &RemoteFile| blobs.join(format!("{}.incomplete", file.etag));
    let is_complete = |file: &RemoteFile| size(&blobs.join(&file.etag)) == Some(file.size);
    let here = |file: &&RemoteFile| match is_complete(file) {
        true => file.size,
        // A part that is too large starts from zero.
        false => size(&part(file)).filter(|size| *size <= file.size).unwrap_or(0),
    };
    let total: u64 = contents.iter().map(|file| file.size).sum();
    let done: u64 = contents.iter().map(here).sum();
    progress.done.store(done as i64, Relaxed);
    progress.total.store(total, Relaxed);
    for file in contents {
        if !is_complete(file) {
            // Before each file, because other downloads use the same disk.
            check_space(total - progress.done.load(Relaxed) as u64, free_space(cache))?;
            let source = hub.file(id, revision, &file.name);
            let part = part(file);
            fetch_file(hub, &source, file, &part, progress).await?;
            fs::rename(&part, blobs.join(&file.etag)).context("cannot write to the disk")?;
        }
    }
    let snapshot = folder.join("snapshots").join(revision);
    for file in files {
        let link = snapshot.join(&file.name);
        fs::create_dir_all(link.parent().unwrap_or(&snapshot))?;
        if fs::symlink_metadata(&link).is_ok() {
            fs::remove_file(&link)?;
        }
        let up = "../".repeat(2 + file.name.matches('/').count());
        symlink(format!("{up}blobs/{}", file.etag), &link)?;
    }
    Ok(())
}

/// Stops a task and waits for its end. It can write one more part, and the next task must not start before that.
fn end(task: &AbortHandle) {
    task.abort();
    block_in_place(|| {
        while !task.is_finished() {
            thread::sleep(Duration::from_millis(1))
        }
    });
}

/// An error if the missing bytes do not leave some free space.
fn check_space(missing: u64, free: u64) -> Result<()> {
    if missing + SPARE > free {
        bail!(
            "the disk has {} free. The download needs {}, and {} must stay free",
            gigabytes(free),
            gigabytes(missing),
            gigabytes(SPARE)
        );
    }
    Ok(())
}

/// Adds the missing end of a file, in order, so that the file can grow later from where it stopped.
async fn fetch_file(hub: &Hub, source: &Source, file: &RemoteFile, path: &Path, progress: &Progress) -> Result<()> {
    let mut output = OpenOptions::new().read(true).append(true).create(true).open(path)?;
    if output.metadata()?.len() > file.size {
        output.set_len(0)?;
    }
    // The name of a large file is its SHA-256. The name of a small file is its Git checksum.
    let mut hash = digest::Context::new(match file.is_large {
        true => &digest::SHA256,
        false => &digest::SHA1_FOR_LEGACY_USE_ONLY,
    });
    if !file.is_large {
        hash.update(format!("blob {}\0", file.size).as_bytes());
    }
    let have = read_into(&mut output, &mut hash).await?;
    let count = |bytes: i64| {
        progress.done.fetch_add(bytes, Relaxed);
    };
    let starts = (have..file.size).step_by(PART as usize);
    let parts = starts.map(|from| hub.read(source, from, (from + PART).min(file.size), &count));
    let mut parts = futures_util::stream::iter(parts).buffered(PARALLEL);
    while let Some(bytes) = parts.next().await {
        let bytes = bytes?;
        block_in_place(|| {
            hash.update(&bytes);
            output.write_all(&bytes)
        })
        .context("cannot write to the disk")?;
    }
    if hex(hash.finish().as_ref()) != file.etag {
        fs::remove_file(path)?;
        progress.done.fetch_sub(file.size as i64, Relaxed);
        bail!("the file {} arrived with an error; try again", file.name);
    }
    Ok(())
}

/// Adds a file to the hash. This takes some time for a large file, so a stop of the download can end it.
async fn read_into(file: &mut File, hash: &mut digest::Context) -> Result<u64> {
    let mut buffer = vec![0; 4 << 20];
    let mut total = 0;
    loop {
        let count = block_in_place(|| {
            let count = file.read(&mut buffer)?;
            hash.update(&buffer[..count]);
            std::io::Result::Ok(count)
        })?;
        if count == 0 {
            return Ok(total);
        }
        total += count as u64;
        yield_now().await;
    }
}

/// Removes the files of a download that no complete model uses.
fn remove(folder: &Path, blobs: &[String]) {
    let mut used = BTreeSet::new();
    collect_links(&folder.join("snapshots"), &mut used);
    for name in blobs.iter().filter(|name| !used.contains(*name)) {
        let _ = fs::remove_file(folder.join("blobs").join(name));
        let _ = fs::remove_file(folder.join("blobs").join(format!("{name}.incomplete")));
    }
    // This removes only empty folders.
    for name in ["blobs", "refs", "snapshots", ""] {
        let _ = fs::remove_dir(folder.join(name));
    }
}

fn collect_links(folder: &Path, names: &mut BTreeSet<String>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        match fs::read_link(&path) {
            Ok(target) => names.extend(target.file_name().map(|name| name.to_string_lossy().into_owned())),
            Err(_) => collect_links(&path, names),
        }
    }
}

fn size(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().map(|file| file.len())
}

fn free_space(path: &Path) -> u64 {
    let path = std::ffi::CString::new(path.display().to_string()).unwrap_or_default();
    // SAFETY: all zeros is a correct struct, and the call writes only to it.
    unsafe {
        let mut disk: libc::statvfs = std::mem::zeroed();
        match libc::statvfs(path.as_ptr(), &mut disk) {
            0 => u64::from(disk.f_bavail) * disk.f_frsize,
            _ => u64::MAX,
        }
    }
}

fn gigabytes(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::tests::site;
    use axum::Router;
    use axum::http::HeaderMap;
    use std::sync::atomic::AtomicBool;
    use tempfile::TempDir;

    const SIZE: usize = 5 * PART as usize + 321;

    fn bytes() -> Vec<u8> {
        (0..SIZE).map(|at| (at * 7 + at / 251) as u8).collect()
    }

    /// A folder for a model with one file, and a site that has this file.
    async fn world() -> (TempDir, Hub, RemoteFile) {
        let page = |headers: HeaderMap| async move {
            let range = headers["range"].to_str().unwrap().strip_prefix("bytes=").unwrap().split_once('-').unwrap();
            bytes()[range.0.parse().unwrap()..=range.1.parse().unwrap()].to_vec()
        };
        let hub = Hub::at(&site(Router::new().fallback(page)).await, None).unwrap();
        let etag = hex(digest::digest(&digest::SHA256, &bytes()).as_ref());
        let name = "model.safetensors".to_string();
        (tempfile::tempdir().unwrap(), hub, RemoteFile { name, size: SIZE as u64, etag, is_large: true })
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_continues_from_each_size() {
        let (cache, hub, file) = world().await;
        let blobs = cache.path().join("models--org--name/blobs");
        let (part, blob) = (blobs.join(format!("{}.incomplete", file.etag)), blobs.join(&file.etag));
        fs::create_dir_all(&blobs).unwrap();
        // The last one is too large, so it starts from zero.
        for have in [0, 1, PART as usize, SIZE, SIZE + 1] {
            fs::write(&part, [bytes(), vec![0]].concat().split_at(have).0).unwrap();
            let progress = Progress::default();
            fetch(&hub, cache.path(), "org/name", "abc", std::slice::from_ref(&file), &progress).await.unwrap();
            assert_eq!((progress.done.into_inner(), progress.total.into_inner()), (SIZE as i64, SIZE as u64), "{have}");
            assert!(
                fs::read(cache.path().join("models--org--name/snapshots/abc").join(&file.name)).unwrap() == bytes()
            );
            assert!(!part.exists());
            fs::remove_file(&blob).unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stopped_task_writes_nothing_more() {
        static WRITES: AtomicBool = AtomicBool::new(false);
        let task = tokio::spawn(async {
            loop {
                WRITES.store(true, Relaxed);
                // A slow disk.
                thread::sleep(Duration::from_millis(50));
                WRITES.store(false, Relaxed);
                yield_now().await;
            }
        });
        while !WRITES.load(Relaxed) {
            yield_now().await;
        }
        end(&task.abort_handle());
        assert!(!WRITES.load(Relaxed));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_stop_ends_the_check_of_a_large_file() {
        let (cache, hub, mut file) = world().await;
        let folder = cache.path().to_path_buf();
        let part = folder.join(format!("models--org--name/blobs/{}.incomplete", file.etag));
        file.size = 16 << 30;
        fs::create_dir_all(part.parent().unwrap()).unwrap();
        // These zeros use no space on the disk.
        File::create(&part).unwrap().set_len(file.size).unwrap();
        let task = tokio::spawn(async move {
            let _ = fetch(&hub, &folder, "org/name", "abc", &[file], &Progress::default()).await;
        });
        sleep(Duration::from_millis(100)).await;
        assert!(!task.is_finished());
        let start = Instant::now();
        end(&task.abort_handle());
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }

    #[test]
    fn only_the_files_of_the_download_go_away() {
        let folder = tempfile::tempdir().unwrap();
        let model = folder.path().join("models--org--name");
        let at = |name: &str| model.join(name);
        let list = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        fs::create_dir_all(at("blobs")).unwrap();
        fs::create_dir_all(at("snapshots/old/extra")).unwrap();
        for name in ["both", "new", "half.incomplete", "other"] {
            fs::write(at("blobs").join(name), "").unwrap();
        }
        symlink("../../../blobs/both", at("snapshots/old/extra/a")).unwrap();
        remove(&model, &list(&["both", "new", "half", "gone"]));
        let left = fs::read_dir(at("blobs")).unwrap().map(|file| file.unwrap().file_name().into_string().unwrap());
        assert_eq!(left.collect::<BTreeSet<_>>(), list(&["both", "other"]).into_iter().collect());
        assert!(at("snapshots/old/extra/a").exists());
        // Without another model, the folder goes away.
        fs::remove_dir_all(at("snapshots/old")).unwrap();
        remove(&model, &list(&["both", "other"]));
        assert!(!model.exists() && folder.path().exists());
    }

    #[test]
    fn some_space_stays_free() {
        assert!(check_space(5_000_000_000, 7_000_000_000).is_ok());
        assert_eq!(
            check_space(5_000_000_001, 7_000_000_000).unwrap_err().to_string(),
            "the disk has 7.0 GB free. The download needs 5.0 GB, and 2.0 GB must stay free"
        );
    }
}
