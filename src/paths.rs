//! The folders that mlx-console uses.

use std::env;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// `config.toml` and `themes/`.
pub fn config() -> PathBuf {
    folder("MLX_CONSOLE_CONFIG_DIR", "XDG_CONFIG_HOME", ".config")
}

/// The socket, the lock, the last measurements, and the list of downloads.
pub fn state() -> PathBuf {
    folder("MLX_CONSOLE_STATE_DIR", "XDG_STATE_HOME", ".local/state")
}

/// Makes a folder that only its owner can open.
pub fn private_folder(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, Permissions::from_mode(0o700))
}

/// The Python packages that run the models.
pub fn runtime() -> PathBuf {
    folder("MLX_CONSOLE_DATA_DIR", "XDG_DATA_HOME", ".local/share").join("runtime")
}

pub fn logs() -> PathBuf {
    set("MLX_CONSOLE_LOG_DIR").unwrap_or_else(|| home().join("Library/Logs/mlx-console"))
}

pub fn socket() -> PathBuf {
    state().join("server.sock")
}

/// The file that a server locks while it runs.
pub fn lock() -> PathBuf {
    state().join("server.lock")
}

/// The Hugging Face cache, by the rules of the Hugging Face library.
pub fn hub() -> PathBuf {
    set("HF_HUB_CACHE")
        .or_else(|| set("HF_HOME").map(|dir| dir.join("hub")))
        .or_else(|| set("XDG_CACHE_HOME").map(|dir| dir.join("huggingface/hub")))
        .unwrap_or_else(|| home().join(".cache/huggingface/hub"))
}

/// A path as a person writes it: `~` in place of the home folder.
pub fn short(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// The path for text that can start with `~/`.
pub fn expand(text: &str) -> PathBuf {
    match text.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(text),
    }
}

fn folder(own: &str, xdg: &str, default: &str) -> PathBuf {
    set(own).unwrap_or_else(|| set(xdg).unwrap_or_else(|| home().join(default)).join("mlx-console"))
}

/// The path in an environment variable. It must be complete, because the server works in its own folder.
fn set(name: &str) -> Option<PathBuf> {
    env::var(name).ok().map(|value| expand(&value)).filter(|path| path.is_absolute())
}
