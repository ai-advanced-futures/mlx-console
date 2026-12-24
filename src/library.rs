//! The models on this Mac: which ones there are, and what each one can do.

use crate::proto::Role;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// The model types that the Python packages can run. `runtime/supported.py` makes this file.
static TYPES: LazyLock<Types> =
    LazyLock::new(|| serde_json::from_str(include_str!("../runtime/supported.json")).expect("the file is correct"));

#[derive(Deserialize)]
struct Types {
    inference: BTreeSet<String>,
    system1: BTreeSet<String>,
    d1: BTreeSet<String>,
    bases: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Local {
    pub id: String,
    pub role: Role,
    /// The folder with `config.json` and the weights.
    pub path: PathBuf,
    /// The size of the weights.
    pub size: u64,
    pub own_program: bool,
}

/// What a model can do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Skill {
    pub role: Role,
    /// The model folder contains the program that runs it.
    pub own_program: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    pub models: Vec<Local>,
    /// The other folders, each with the reason that the list leaves it out.
    pub left_out: Vec<String>,
}

impl Library {
    /// Looks in the Hugging Face cache and in the other model folders.
    pub fn scan(hub: &Path, folders: &[PathBuf], revisions: &BTreeMap<String, String>) -> Library {
        let mut library = Library::default();
        for repo in children(hub) {
            let name = file_name(&repo);
            if let Some(id) = name.strip_prefix("models--").map(|name| name.replace("--", "/")) {
                let revision = revisions.get(&id).map(String::as_str);
                library.add(id, snapshot(&repo, revision));
            }
        }
        for folder in folders {
            for model in model_folders(folder) {
                library.add(model.display().to_string(), look(&model));
            }
        }
        library.models.sort_by_key(|model| model.id.to_lowercase());
        library
    }

    pub fn find(&self, id: &str) -> Option<&Local> {
        self.models.iter().find(|model| model.id == id)
    }

    fn add(&mut self, id: String, found: Result<(PathBuf, Skill, u64), String>) {
        match found {
            Ok((path, Skill { role, own_program }, size)) => {
                self.models.push(Local { id, role, path, size, own_program });
            }
            Err(reason) => self.left_out.push(format!("{id}: {reason}")),
        }
    }
}

/// The role of a model, from its `config.json` and the names of its files.
pub fn skill(config: &Value, has: impl Fn(&str) -> bool) -> Result<Skill, String> {
    let kind = config["model_type"].as_str().unwrap_or_default();
    let lower = kind.to_lowercase();
    let known = |types: &BTreeSet<String>| types.contains(kind) || types.contains(&lower);
    let is_d1 = known(&TYPES.d1)
        && (config["auto_map"]["AutoModel"].as_str().is_some_and(|name| name.ends_with("D1Model"))
            || config["architectures"].as_array().is_some_and(|names| names.iter().any(|name| name == "D1Model")));
    let own_program = has("clef_mlx.py");
    if own_program && known(&TYPES.bases) || is_d1 || known(&TYPES.system1) {
        return Ok(Skill { role: Role::System1, own_program });
    }
    if has("joint_head.safetensors") {
        return Err("a decision model without a program that can run it here".into());
    }
    if known(&TYPES.inference) && !own_program {
        return Ok(Skill { role: Role::Inference, own_program });
    }
    Err(match kind {
        "" => "config.json does not name a model type".into(),
        _ => format!("the type {kind} does not run here"),
    })
}

/// A model needs one of these files to read text.
pub const TOKENIZERS: [&str; 4] = ["tokenizer.json", "tokenizer_config.json", "tokenizer.model", "tiktoken.model"];

/// The complete snapshot of a cached model: the given one, the main one, or the newest one.
fn snapshot(repo: &Path, revision: Option<&str>) -> Result<(PathBuf, Skill, u64), String> {
    let snapshots = repo.join("snapshots");
    // The folder of a snapshot is the commit. A branch or a tag has a file that names its commit.
    let commit = |name: &str| fs::read_to_string(repo.join("refs").join(name)).map(|text| text.trim().to_string());
    if let Some(revision) = revision {
        let folder = snapshots.join(commit(revision).unwrap_or(revision.to_string()));
        return look(&folder).map_err(|reason| format!("revision {revision}: {reason}"));
    }
    let main = commit("main").unwrap_or_default();
    let mut all = children(&snapshots);
    all.sort_by_key(|path| (file_name(path) == main, fs::metadata(path).and_then(|dir| dir.modified()).ok()));
    let mut reason = "no files".to_string();
    for path in all.into_iter().rev() {
        match look(&path) {
            Ok(found) => return Ok(found),
            Err(new) => reason = new,
        }
    }
    Err(reason)
}

/// The skill and the size of the model in this folder.
fn look(folder: &Path) -> Result<(PathBuf, Skill, u64), String> {
    let config = fs::read(folder.join("config.json")).map_err(|_| "no config.json")?;
    let config: Value = serde_json::from_slice(&config).map_err(|_| "config.json has an error")?;
    let size = weights(folder)?;
    let has = |name: &str| folder.join(name).exists();
    if !TOKENIZERS.iter().any(|name| has(name)) {
        return Err("no tokenizer".into());
    }
    Ok((folder.to_path_buf(), skill(&config, has)?, size))
}

/// The size of the weight files. An error if one of them is not here.
fn weights(folder: &Path) -> Result<u64, String> {
    if let Ok(index) = fs::read(folder.join("model.safetensors.index.json")) {
        let index: Value = serde_json::from_slice(&index).map_err(|_| "the list of weight files has an error")?;
        let names: BTreeSet<&str> =
            index["weight_map"].as_object().into_iter().flatten().filter_map(|(_, name)| name.as_str()).collect();
        if names.iter().any(|name| !folder.join(name).exists()) {
            return Err("some weight files are missing".into());
        }
    }
    let sizes: Vec<u64> = children(folder)
        .iter()
        .filter(|path| path.extension().is_some_and(|end| end == "safetensors"))
        .filter_map(|path| fs::metadata(path).ok().map(|file| file.len()))
        .collect();
    match sizes.is_empty() {
        true => Err("no MLX weights".into()),
        false => Ok(sizes.iter().sum()),
    }
}

/// The model folders in a folder: `folder/model` or `folder/owner/model`. The folder can also be a model.
fn model_folders(folder: &Path) -> Vec<PathBuf> {
    let is_model = |path: &PathBuf| path.join("config.json").exists();
    if is_model(&folder.to_path_buf()) {
        return vec![folder.to_path_buf()];
    }
    let (mut models, others): (Vec<_>, Vec<_>) = children(folder).into_iter().partition(is_model);
    models.extend(others.iter().flat_map(|owner| children(owner)).filter(is_model));
    models
}

fn children(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect()
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::symlink;

    fn put(path: PathBuf, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn model(folder: &Path, kind: &str, files: &[&str]) {
        put(folder.join("config.json"), &json!({ "model_type": kind }).to_string());
        put(folder.join("tokenizer.json"), "{}");
        for file in files {
            put(folder.join(file), "12345");
        }
    }

    fn scan(hub: &Path) -> Library {
        Library::scan(hub, &[], &BTreeMap::new())
    }

    #[test]
    fn each_model_has_one_role() {
        let role = |config: Value, files: &[&str]| skill(&config, |name| files.contains(&name));
        let system1 = |own_program| Ok(Skill { role: Role::System1, own_program });
        let inference = Ok(Skill { role: Role::Inference, own_program: false });
        assert_eq!(role(json!({"model_type": "qwen3_5_moe"}), &[]), inference);
        assert_eq!(role(json!({"model_type": "Klear"}), &[]), inference);
        assert_eq!(role(json!({"model_type": "mistral"}), &[]), inference);
        assert_eq!(role(json!({"model_type": "qwen3_5"}), &["clef_mlx.py", "joint_head.safetensors"]), system1(true));
        assert_eq!(role(json!({"model_type": "qwen4_moe"}), &["clef_mlx.py"]), system1(true));
        assert_eq!(role(json!({"model_type": "laya"}), &[]), system1(false));
        let d1 = json!({"model_type": "lfm2_vl", "auto_map": {"AutoModel": "modeling_d1.D1Model"}});
        assert_eq!(role(d1, &[]), system1(false));
        assert!(role(json!({"model_type": "qwen3_5"}), &["joint_head.safetensors"]).is_err());
        assert!(role(json!({"model_type": "whisper"}), &[]).is_err());
        assert!(role(json!({"model_type": "whisper"}), &["clef_mlx.py"]).is_err());
        assert!(role(json!({}), &[]).unwrap_err().contains("does not name"));
    }

    #[test]
    fn the_cache_gives_complete_models_only() {
        let hub = tempfile::tempdir().unwrap();
        let at = |path: &str| hub.path().join(path);
        model(&at("models--org--chat/snapshots/abc"), "qwen3", &["model.safetensors"]);
        put(at("models--org--chat/refs/main"), "abc\n");
        model(&at("models--org--half/snapshots/abc"), "qwen3", &["model-1.safetensors"]);
        put(
            at("models--org--half/snapshots/abc/model.safetensors.index.json"),
            r#"{"weight_map": {"a": "model-1.safetensors", "b": "model-2.safetensors"}}"#,
        );
        put(at("models--org--gguf/snapshots/abc/model.gguf"), "");
        put(at("datasets--org--data/snapshots/abc/config.json"), "{}");

        let library = scan(hub.path());
        assert_eq!(library.models.len(), 1);
        let chat = library.find("org/chat").unwrap();
        assert_eq!((chat.role, chat.size), (Role::Inference, 5));
        assert_eq!(library.left_out.len(), 2);
        assert!(library.left_out.contains(&"org/half: some weight files are missing".to_string()));
    }

    #[test]
    fn the_size_follows_the_links_of_the_cache() {
        let hub = tempfile::tempdir().unwrap();
        let folder = hub.path().join("models--org--chat/snapshots/abc");
        model(&folder, "qwen3", &[]);
        put(hub.path().join("blobs/one"), "1234567");
        symlink(hub.path().join("blobs/one"), folder.join("model.safetensors")).unwrap();
        assert_eq!(scan(hub.path()).models[0].size, 7);
        fs::remove_file(hub.path().join("blobs/one")).unwrap();
        assert_eq!(scan(hub.path()).models, []);
    }

    #[test]
    fn the_main_revision_wins_and_a_setting_wins_over_it() {
        let hub = tempfile::tempdir().unwrap();
        let repo = hub.path().join("models--org--chat");
        for revision in ["old", "main", "new"] {
            model(&repo.join("snapshots").join(revision), "qwen3", &["model.safetensors"]);
        }
        put(repo.join("refs/main"), "main");
        assert!(scan(hub.path()).models[0].path.ends_with("main"));
        fs::remove_file(repo.join("snapshots/main/model.safetensors")).unwrap();
        assert!(!scan(hub.path()).models[0].path.ends_with("main"));
        let revision = |name: &str| BTreeMap::from([("org/chat".to_string(), name.to_string())]);
        assert!(Library::scan(hub.path(), &[], &revision("old")).models[0].path.ends_with("old"));
        assert_eq!(Library::scan(hub.path(), &[], &revision("gone")).models, []);
        // A tag or a branch.
        put(repo.join("refs/v1"), "old");
        put(repo.join("refs/pr/7"), "new");
        assert!(Library::scan(hub.path(), &[], &revision("v1")).models[0].path.ends_with("old"));
        assert!(Library::scan(hub.path(), &[], &revision("pr/7")).models[0].path.ends_with("new"));
    }

    #[test]
    fn odd_folders_do_no_harm() {
        let hub = tempfile::tempdir().unwrap();
        let at = |path: &str| hub.path().join(path);
        put(at("models--org--file"), "");
        fs::create_dir(at("models--org--empty")).unwrap();
        put(at("models--org--flat/snapshots"), "");
        put(at("models--org--deep/snapshots/abc/config.json/a"), "");
        fs::create_dir_all(at("models--org--loop/snapshots")).unwrap();
        symlink("abc", at("models--org--loop/snapshots/abc")).unwrap();
        model(&at("models--org--text/snapshots/abc"), "qwen3", &["model.safetensors"]);
        put(at("models--org--text/snapshots/abc/config.json"), "{");
        assert_eq!((scan(hub.path()).models, scan(hub.path()).left_out.len()), (vec![], 6));

        // Without a correct name of the main version, the newest complete one is in use.
        for revision in ["old", "new"] {
            model(&at("models--org--chat/snapshots").join(revision), "qwen3", &["model.safetensors"]);
        }
        put(at("models--org--chat/snapshots/.DS_Store"), "");
        put(at("models--org--chat/refs/main/a"), "old");
        let time = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        fs::File::open(at("models--org--chat/snapshots/new")).unwrap().set_modified(time).unwrap();
        assert!(scan(hub.path()).models[0].path.ends_with("new"));
        fs::remove_file(at("models--org--chat/snapshots/new/tokenizer.json")).unwrap();
        assert!(scan(hub.path()).models[0].path.ends_with("old"));
    }

    #[test]
    fn other_folders_give_models_too() {
        let folder = tempfile::tempdir().unwrap();
        model(&folder.path().join("mine"), "qwen3", &["model.safetensors"]);
        model(&folder.path().join("owner/clef"), "qwen3_5", &["model.safetensors", "clef_mlx.py"]);
        let library = Library::scan(Path::new("/nothing"), &[folder.path().to_path_buf()], &BTreeMap::new());
        let roles: BTreeSet<_> = library.models.iter().map(|model| model.role.key()).collect();
        assert_eq!(roles, BTreeSet::from(["inference", "system1"]));
        assert!(library.models[0].id.starts_with('/'));
        let one = Library::scan(Path::new("/nothing"), &[folder.path().join("mine")], &BTreeMap::new());
        assert_eq!(one.models.len(), 1);
    }
}
