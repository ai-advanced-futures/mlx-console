//! The installer `apply.sh`, with fake tools and its own home folder.

use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// A folder with `apply.sh`, the fake tools in `bin`, and a home folder.
struct Place(TempDir);

impl Place {
    fn new(tools: &[&str]) -> Place {
        crate::stage::close();
        let place = Place(tempfile::tempdir().unwrap());
        for file in
            ["repo/Cargo.toml", "repo/Cargo.lock", "repo/src/main.rs", "repo/assets/a", "repo/runtime/a.py", "home/a"]
        {
            place.write(file, "", 0o644);
        }
        fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("apply.sh"), place.path("repo/apply.sh")).unwrap();
        // The fake Cargo makes a program that tells that no server runs. As the real one, it uses the
        // folder in its arguments, or the one in the environment.
        let cargo = r#"#!/bin/sh
for word in "$@"; do
  [ "$last" = --target-dir ] && CARGO_TARGET_DIR="$word"
  last="$word"
done
mkdir -p "$CARGO_TARGET_DIR/release"
printf '#!/bin/sh\necho mlx-console does not run\n' > "$CARGO_TARGET_DIR/release/mlx-console"
chmod +x "$CARGO_TARGET_DIR/release/mlx-console"
"#;
        for tool in tools {
            let text = match *tool {
                "cargo" => cargo.to_string(),
                _ => format!("#!/bin/sh\necho {tool} \"$@\"\n"),
            };
            place.write(&format!("bin/{tool}"), &text, 0o755);
        }
        place
    }

    fn path(&self, name: &str) -> PathBuf {
        // The folder for temporary files is a link on a Mac.
        self.0.path().canonicalize().unwrap().join(name)
    }

    fn write(&self, name: &str, text: &str, mode: u32) {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(mode)).unwrap();
    }

    /// Runs the installer. Gives its exit code and all changes that it tells.
    fn apply(&self, arguments: &[&str]) -> (Option<i32>, Vec<String>, String) {
        let mut command = Command::new("/bin/bash");
        command.arg(self.path("repo/apply.sh")).args(arguments).env_clear();
        command.env("HOME", self.path("home")).env("PATH", format!("{}:/usr/bin:/bin", self.path("bin").display()));
        command.env("CARGO_TARGET_DIR", self.path("other"));
        let output = command.output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
        let changes = text.lines().filter_map(|line| line.strip_prefix("change: ")).map(str::to_string).collect();
        (output.status.code(), changes, text.into_owned())
    }

    fn link(&self) -> PathBuf {
        self.path("home/.local/bin/mlx-console")
    }
}

#[test]
fn the_installer_changes_only_what_is_different() {
    let place = Place::new(&["cargo", "uv"]);
    let (code, changes, text) = place.apply(&["--check"]);
    assert_eq!((code, changes.len()), (Some(1), 2), "{text}");
    assert!(!place.path("repo/target").exists() && !place.path("home/.local").exists());

    let (code, changes, text) = place.apply(&[]);
    assert_eq!((code, changes.len()), (Some(0), 2), "{text}");
    assert_eq!(fs::read_link(place.link()).unwrap(), place.path("repo/target/release/mlx-console"));
    assert!(Command::new(place.link()).status().unwrap().success());
    let (code, changes, text) = place.apply(&["--check"]);
    assert_eq!((code, changes.len()), (Some(0), 0), "{text}");

    // Only the program is old.
    std::thread::sleep(std::time::Duration::from_millis(20));
    place.write("repo/src/main.rs", "new", 0o644);
    assert_eq!(place.apply(&["--check"]).1, ["build the program"]);
    assert_eq!(place.apply(&[]).1, ["build the program"]);
    assert_eq!(place.apply(&[]).1.len(), 0);
}

#[test]
fn the_installer_replaces_a_link_but_not_a_file() {
    let place = Place::new(&["cargo", "uv"]);
    place.write("old/mlx-console", "the old app", 0o755);
    fs::create_dir_all(place.link().parent().unwrap()).unwrap();
    symlink(place.path("old/mlx-console"), place.link()).unwrap();
    assert_eq!(place.apply(&[]).0, Some(0));
    assert_eq!(fs::read_link(place.link()).unwrap(), place.path("repo/target/release/mlx-console"));
    assert_eq!(fs::read_to_string(place.path("old/mlx-console")).unwrap(), "the old app");

    fs::remove_file(place.link()).unwrap();
    fs::write(place.link(), "a file of the user").unwrap();
    let (code, _, text) = place.apply(&[]);
    assert!(code == Some(1) && text.contains("conflict: "), "{text}");
    assert_eq!(fs::read_to_string(place.link()).unwrap(), "a file of the user");
}

#[test]
fn the_installer_gets_missing_tools() {
    let place = Place::new(&["cargo", "brew"]);
    let (_, changes, text) = place.apply(&["--check"]);
    assert_eq!(changes[0], "install uv with Homebrew");
    assert!(!text.contains("brew install"), "{text}");
    let (_, _, text) = place.apply(&[]);
    assert!(text.contains("brew install uv"), "{text}");
    assert_eq!(place.apply(&["--wrong"]).0, Some(2));
}
