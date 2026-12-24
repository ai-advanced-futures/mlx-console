//! The settings in `~/.config/mlx-console/config.toml`.

use crate::keys::{Key, Keys};
use crate::paths;
use crate::proto::Role;
use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::thread;
use std::time::{Duration, SystemTime};

/// The file of a new user. It shows each setting with its default value.
const TEMPLATE: &str = include_str!("../assets/config.toml");
const THEME: &str = include_str!("../assets/themes/example.toml");
/// A copy of the last correct settings, in the state folder. It is in use while the file has an error.
pub const LAST: &str = "config.toml";
/// An editor needs less time than this to save a file.
const MOMENT: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub theme: String,
    pub mouse: bool,
    pub motion: bool,
    pub allowed_origins: Vec<String>,
    system1: RoleConfig,
    inference: RoleConfig,
    pub models: BTreeMap<String, ModelConfig>,
    pub library: Library,
    pub runtime: Runtime,
    pub keys: KeyMap,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RoleConfig {
    model: String,
    host: Option<String>,
    ports: Option<Vec<u16>>,
    args: Option<Vec<String>>,
    command: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelConfig {
    pub args: Vec<String>,
    pub revision: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Library {
    pub folders: Vec<String>,
    pub keep_free_gb: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Runtime {
    pub python: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeyMap {
    pub choose: Keys,
    pub switch: Keys,
    pub stop: Keys,
    pub restart: Keys,
    pub log: Keys,
    pub copy: Keys,
    pub settings: Keys,
    pub help: Keys,
    pub close: Keys,
    pub stop_all: Keys,
}

/// The settings of one role, with the defaults of that role.
#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub model: Option<String>,
    pub host: IpAddr,
    pub ports: Vec<u16>,
    pub args: Vec<String>,
    pub command: Option<Vec<String>>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: "auto".into(),
            mouse: true,
            motion: true,
            allowed_origins: vec!["http://localhost".into(), "http://127.0.0.1".into()],
            system1: RoleConfig::default(),
            inference: RoleConfig::default(),
            models: BTreeMap::new(),
            library: Library::default(),
            runtime: Runtime::default(),
            keys: KeyMap::default(),
        }
    }
}

impl Default for Library {
    fn default() -> Self {
        Library { folders: Vec::new(), keep_free_gb: 8.0 }
    }
}

impl Default for KeyMap {
    fn default() -> Self {
        KeyMap {
            choose: Keys::new(&["enter"]),
            switch: Keys::new(&["tab", "left", "right"]),
            stop: Keys::new(&["s"]),
            restart: Keys::new(&["r"]),
            log: Keys::new(&["l"]),
            copy: Keys::new(&["c"]),
            settings: Keys::new(&["e"]),
            help: Keys::new(&["?"]),
            close: Keys::new(&["q", "ctrl+c"]),
            stop_all: Keys::new(&["Q"]),
        }
    }
}

impl KeyMap {
    /// Each action with its name in the settings.
    fn actions(&self) -> [(&'static str, &Keys); 10] {
        [
            ("choose", &self.choose),
            ("switch", &self.switch),
            ("stop", &self.stop),
            ("restart", &self.restart),
            ("log", &self.log),
            ("copy", &self.copy),
            ("settings", &self.settings),
            ("help", &self.help),
            ("close", &self.close),
            ("stop_all", &self.stop_all),
        ]
    }

    fn check(&self) -> Result<(), String> {
        let mut used: Vec<(Key, &str)> = Vec::new();
        for (action, keys) in self.actions() {
            for key in keys.iter() {
                if key.is_fixed() {
                    return Err(format!("[keys] {action} cannot be \"{key}\", because this key has a fixed use"));
                }
                if let Some((_, other)) = used.iter().find(|(known, _)| *known == key) {
                    return Err(format!("[keys] {other} and {action} have the same key, \"{key}\""));
                }
                used.push((key, action));
            }
        }
        Ok(())
    }
}

impl Config {
    pub fn load() -> Result<Config, String> {
        Config::parse(&text().map_err(|error| format!("{error:#}"))?)
    }

    /// The last correct settings.
    pub fn last() -> Option<Config> {
        Config::parse(&fs::read_to_string(paths::state().join(LAST)).ok()?).ok()
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        let config: Config = toml::from_str(text).map_err(|error| format!("config.toml, {}", explain(text, &error)))?;
        config.check().map_err(|problem| format!("config.toml: {problem}"))?;
        Ok(config)
    }

    fn check(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for role in Role::ALL {
            let given = self.given(role);
            if let Some(host) = &given.host
                && address(host).is_none()
            {
                return Err(format!("[{}] host \"{host}\" is not an IP address", role.key()));
            }
            if given.command.as_ref().is_some_and(Vec::is_empty) {
                return Err(format!("[{}] command is empty", role.key()));
            }
            let ports = self.role(role).ports;
            if ports.is_empty() {
                return Err(format!("[{}] ports is empty", role.key()));
            }
            for port in ports {
                if port == 0 {
                    return Err(format!("[{}] a port is a number from 1 to 65535", role.key()));
                }
                if !seen.insert(port) {
                    return Err(format!("[{}] port {port} is used two times", role.key()));
                }
            }
        }
        if !(0.0..1e6).contains(&self.library.keep_free_gb) {
            return Err("[library] keep_free_gb must be 0 or more".into());
        }
        // The name becomes a part of a path.
        let is_name = |name: &String| !name.split('/').any(|part| matches!(part, "" | "." | ".."));
        for (id, own) in &self.models {
            if !own.revision.as_ref().is_none_or(is_name) {
                return Err(format!("[models.\"{id}\"] revision must name a branch, a tag, or a commit"));
            }
        }
        self.keys.check()
    }

    fn given(&self, role: Role) -> &RoleConfig {
        match role {
            Role::System1 => &self.system1,
            Role::Inference => &self.inference,
        }
    }

    /// Uses this model now. `save_model` writes the choice to the file.
    pub fn choose(&mut self, role: Role, model: Option<String>) {
        let given = match role {
            Role::System1 => &mut self.system1,
            Role::Inference => &mut self.inference,
        };
        given.model = model.unwrap_or_default();
    }

    pub fn role(&self, role: Role) -> Setup {
        let given = self.given(role);
        let (ports, args): (&[u16], &[&str]) = match role {
            Role::System1 => (&[8001, 8002], &[]),
            Role::Inference => {
                (&[8003], &["--max-tokens", "16384", "--chat-template-args", r#"{"enable_thinking":true}"#])
            }
        };
        Setup {
            model: Some(given.model.clone()).filter(|model| !model.is_empty()),
            host: given.host.as_deref().and_then(address).unwrap_or(Ipv4Addr::LOCALHOST.into()),
            ports: given.ports.clone().unwrap_or_else(|| ports.to_vec()),
            args: given.args.clone().unwrap_or_else(|| args.iter().map(|arg| arg.to_string()).collect()),
            command: given.command.clone(),
        }
    }

    /// The model folders outside the Hugging Face cache.
    pub fn folders(&self) -> Vec<PathBuf> {
        self.library.folders.iter().map(|folder| paths::expand(folder)).collect()
    }

    pub fn keep_free(&self) -> u64 {
        (self.library.keep_free_gb.max(0.0) * f64::from(1 << 30)) as u64
    }
}

pub fn path() -> PathBuf {
    paths::config().join("config.toml")
}

/// The time of the last change of a file. `None` if there is no file: some editors
/// remove a file for a moment when they save it.
pub fn changed(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|file| file.modified()).ok()
}

/// The first time, this makes the file and an example theme. A link stays, also when its target is away.
pub fn prepare() -> Result<()> {
    let path = path();
    if fs::symlink_metadata(&path).is_ok() {
        return Ok(());
    }
    let themes = paths::config().join("themes");
    fs::create_dir_all(&themes).with_context(|| format!("cannot make {}", paths::short(&themes)))?;
    let example = themes.join("example.toml");
    if !example.exists() {
        fs::write(&example, THEME)?;
    }
    replace(&path, TEMPLATE)
}

/// The text of the settings.
pub fn text() -> Result<String> {
    read(&path())
}

fn read(path: &Path) -> Result<String> {
    let mut text = fs::read_to_string(path);
    for _ in 0..10 {
        if !text.as_ref().is_ok_and(String::is_empty) {
            break;
        }
        // Some editors empty the file for a moment when they save it.
        thread::sleep(MOMENT / 10);
        text = fs::read_to_string(path);
    }
    text.with_context(|| match fs::read_link(path) {
        Ok(target) => format!("cannot read {}, a link to {}", paths::short(path), paths::short(&target)),
        Err(_) => format!("cannot read {}", paths::short(path)),
    })
}

/// Writes the choice of a model and gives the new text. All other text in the file stays the same.
pub fn save_model(role: Role, model: Option<&str>) -> Result<String> {
    prepare()?;
    let text = text()?;
    Config::parse(&text).map_err(|problem| anyhow!("the file does not have your choice. {problem}"))?;
    let text = with_model(&text, role, model.unwrap_or_default())?;
    replace(&path(), &text)?;
    Ok(text)
}

fn with_model(text: &str, role: Role, model: &str) -> Result<String> {
    let mut document: toml_edit::DocumentMut = text.parse().context("config.toml has an error")?;
    let table = document.entry(role.key()).or_insert(toml_edit::table());
    let table = table.as_table_like_mut().with_context(|| format!("{} is not a table", role.key()))?;
    let value = table.entry("model").or_insert(toml_edit::value("")).as_value_mut().context("model is not a text")?;
    let old = std::mem::replace(value, model.into());
    *value.decor_mut() = old.decor().clone();
    let new = document.to_string();
    // The TOML library writes each line end as "\n".
    Ok(if text.contains("\r\n") { new.replace('\n', "\r\n") } else { new })
}

/// The place of an error in a TOML file, and what to write there.
pub fn explain(text: &str, error: &toml::de::Error) -> String {
    let start = error.span().map_or(0, |span| span.start);
    let number = 1 + text.get(..start).unwrap_or_default().matches('\n').count();
    let line = text.lines().nth(number - 1).unwrap_or_default();
    let (name, value) = line.split_once('=').unwrap_or(("this value", ""));
    let (name, value) = (name.trim(), value.split(" #").next().unwrap_or_default().trim());
    let message = error.message().replace('\n', " ");
    let (found, wanted) = message.split_once("expected ").unwrap_or((&message, ""));
    let advice = match wanted {
        "a boolean" => format!("{name} must be true or false"),
        "a string" => format!("{name} must be a text in quotes"),
        "a sequence" => format!("{name} must be a list, such as [{value}]"),
        "u16" => "a port is a number from 1 to 65535".into(),
        "f64" => format!("{name} must be a number"),
        "literal string" | "nothing" if value.is_empty() => format!("{name} has no value"),
        "literal string" | "nothing" => {
            format!("{value} is not a correct value. Write true, false, a number, or a text in quotes")
        }
        _ if wanted.starts_with("struct") || wanted == "a map" => {
            format!("{name} is a group of settings, not one value")
        }
        _ if found.starts_with("unknown field") => {
            let name = found.split('`').nth(1).unwrap_or_default();
            format!("{name} is not a setting. You can use: {}", wanted.replace("one of ", "").replace('`', ""))
        }
        _ if found.starts_with("duplicate key") => {
            format!("{} is here two times", line.split('=').next().unwrap_or(line).trim())
        }
        // The rest of a syntax error is one missing character.
        _ if wanted.starts_with('`') && wanted.len() == 3 => format!("a {} is missing", wanted.replace('`', "")),
        _ => message.clone(),
    };
    format!("line {number}: {advice}")
}

/// Replaces a file in one step, so no reader sees half of it. Follows a link.
pub fn replace(path: &Path, text: &str) -> Result<()> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    // Two writes at the same moment must not use the same new file.
    let new = target.with_file_name(format!(".{name}.{}.{}", std::process::id(), NEXT.fetch_add(1, Relaxed)));
    let result = fs::write(&new, text)
        .and_then(|()| match fs::metadata(&target) {
            Ok(old) => fs::set_permissions(&new, old.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| fs::rename(&new, &target));
    if result.is_err() {
        let _ = fs::remove_file(&new);
    }
    result.with_context(|| format!("cannot write {}", paths::short(&target)))
}

fn address(host: &str) -> Option<IpAddr> {
    match host {
        "localhost" => Some(Ipv4Addr::LOCALHOST.into()),
        _ => host.parse().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn the_file_of_a_new_user_shows_the_defaults() {
        let (new, default) = (Config::parse(TEMPLATE).unwrap(), Config::default());
        for role in Role::ALL {
            assert_eq!(new.role(role), default.role(role));
        }
        assert_eq!(Config { system1: RoleConfig::default(), inference: RoleConfig::default(), ..new }, default);
    }

    #[test]
    fn an_empty_file_gives_the_defaults() {
        assert_eq!(Config::parse("").unwrap(), Config::default());
        assert_eq!(Config::default().role(Role::System1).model, None);
    }

    #[test]
    fn a_missing_line_keeps_the_default_of_its_role() {
        let config = Config::parse("[system1]\nmodel = \"a/b\"\n[inference]\nports = [9000]").unwrap();
        assert_eq!(config.role(Role::System1).ports, [8001, 8002]);
        assert_eq!(config.role(Role::System1).model.as_deref(), Some("a/b"));
        assert_eq!(config.role(Role::Inference).ports, [9000]);
        assert_eq!(config.role(Role::Inference).args.len(), 4);
    }

    #[test]
    fn a_problem_names_its_line_and_the_correct_form() {
        for (text, problem) in [
            ("theme = 5", "line 1: theme must be a text in quotes"),
            ("mouse = \"yes\"", "line 1: mouse must be true or false"),
            ("mouse = yes", "line 1: yes is not a correct value. Write true, false, a number, or a text in quotes"),
            ("mouse = ", "line 1: mouse has no value"),
            ("mouse = true\nmouse = false", "line 2: mouse is here two times"),
            (
                "# a\n\n[system1]\nprot = 5",
                "line 4: prot is not a setting. You can use: model, host, ports, args, command",
            ),
            ("[system1]\nports = 8003", "line 2: ports must be a list, such as [8003]"),
            ("[system1]\nports = [\"8003\"]", "line 2: a port is a number from 1 to 65535"),
            ("[system1]\nports = [70000]", "line 2: a port is a number from 1 to 65535"),
            ("[system1]\nports = [8003", "line 2: a ] is missing"),
            ("[library]\nkeep_free_gb = \"8\"", "line 2: keep_free_gb must be a number"),
            ("inference = \"a/b\"", "line 1: inference is a group of settings, not one value"),
            ("[keys]\nstop = \"hello\"", "line 2: \"hello\" is not a key"),
        ] {
            let found = Config::parse(text).unwrap_err();
            assert!(found.starts_with(&format!("config.toml, {problem}")), "{text:?} gives: {found}");
        }
    }

    #[test]
    fn a_value_that_cannot_work_is_a_problem() {
        for (text, problem) in [
            ("[system1]\nhost = \"my-mac\"", "[system1] host \"my-mac\" is not an IP address"),
            ("[inference]\nports = [8001]", "[inference] port 8001 is used two times"),
            ("[inference]\nports = [0]", "[inference] a port is a number from 1 to 65535"),
            ("[inference]\nports = []", "[inference] ports is empty"),
            ("[inference]\ncommand = []", "[inference] command is empty"),
            ("[library]\nkeep_free_gb = -1", "[library] keep_free_gb must be 0 or more"),
            ("[library]\nkeep_free_gb = nan", "[library] keep_free_gb must be 0 or more"),
            ("[models.\"a/b\"]\nrevision = \"../c\"", "[models.\"a/b\"] revision must name a branch"),
            ("[keys]\nstop = \"r\"", "[keys] stop and restart have the same key, \"r\""),
            ("[keys]\nstop = \"up\"", "[keys] stop cannot be \"up\", because this key has a fixed use"),
        ] {
            let found = Config::parse(text).unwrap_err();
            assert!(found.starts_with(&format!("config.toml: {problem}")), "{text:?} gives: {found}");
        }
        assert!(Config::parse("[keys]\nstop = []\nrestart = \"s\"").is_ok());
    }

    #[test]
    fn a_new_file_follows_a_link_and_leaves_no_other_files() {
        let folder = tempfile::tempdir().unwrap();
        let (real, link) = (folder.path().join("real.toml"), folder.path().join("config.toml"));
        fs::write(&real, "old").unwrap();
        std::os::unix::fs::symlink("real.toml", &link).unwrap();
        thread::scope(|scope| {
            for text in ["one", "two", "three"] {
                scope.spawn(|| (0..50).for_each(|_| replace(&link, text).unwrap()));
            }
        });
        assert!(fs::read_link(&link).is_ok());
        assert!(["one", "two", "three"].contains(&fs::read_to_string(&real).unwrap().as_str()));
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
        assert!(replace(&folder.path().join("no-folder/config.toml"), "text").is_err());
    }

    #[test]
    fn a_choice_changes_one_line_only() {
        let text = with_model(TEMPLATE, Role::Inference, "a/b").unwrap();
        let changed: Vec<_> = TEMPLATE.lines().zip(text.lines()).filter(|(old, new)| old != new).collect();
        assert_eq!(changed, [("model = \"\"", "model = \"a/b\"")]);
        assert_eq!(Config::parse(&text).unwrap().role(Role::Inference).model.as_deref(), Some("a/b"));
        assert_eq!(with_model(&text, Role::Inference, "").unwrap(), TEMPLATE);
    }

    #[test]
    fn a_choice_keeps_the_layout_of_the_user() {
        for (old, new) in [
            ("", "[system1]\nmodel = \"b\"\n"),
            ("theme = \"dark\"", "theme = \"dark\"\n\n[system1]\nmodel = \"b\"\n"),
            ("[system1]\n\tmodel\t=\t\"a\"\t# mine\n", "[system1]\n\tmodel\t=\t\"b\"\t# mine\n"),
            ("[\"system1\"]\n'model'=\"a\"\nports=[ 1, # 1\n]\n", "[\"system1\"]\n'model'=\"b\"\nports=[ 1, # 1\n]\n"),
            ("system1 = { model = \"a\", ports = [1] }\n", "system1 = { model = \"b\", ports = [1] }\n"),
            ("system1.model = \"a\" # one\ntheme = \"dark\"\n", "system1.model = \"b\" # one\ntheme = \"dark\"\n"),
            ("[system1]\nports = [1]\n\n# the end", "[system1]\nports = [1]\nmodel = \"b\"\n\n# the end"),
            ("# note\r\n[system1]\r\nmodel = \"a\"\r\n", "# note\r\n[system1]\r\nmodel = \"b\"\r\n"),
            ("[inference]\r\nports = [2]\r\n", "[inference]\r\nports = [2]\r\n\r\n[system1]\r\nmodel = \"b\"\r\n"),
        ] {
            assert_eq!(with_model(old, Role::System1, "b").unwrap(), new);
            assert_eq!(Config::parse(new).unwrap().role(Role::System1).model.as_deref(), Some("b"));
        }
    }

    #[test]
    fn a_file_that_an_editor_empties_for_a_moment_is_complete() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("config.toml");
        fs::write(&path, "").unwrap();
        assert_eq!(read(&path).unwrap(), "");
        let start = Instant::now();
        let text = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(MOMENT / 5);
                fs::write(&path, "theme = \"dark\"").unwrap();
            });
            read(&path).unwrap()
        });
        // On a very busy Mac, the editor of this test can be too slow.
        assert!(text == "theme = \"dark\"" || start.elapsed() > MOMENT, "an empty text");
    }

    #[test]
    fn a_choice_does_not_change_a_file_with_an_error() {
        assert!(with_model("theme = ", Role::System1, "b").is_err());
        assert!(with_model("inference = \"a/b\"", Role::Inference, "b").is_err());
    }
}
