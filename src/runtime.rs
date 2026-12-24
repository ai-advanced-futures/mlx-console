//! The Python packages that run the models, and the commands that use them.

use crate::library::Local;
use crate::log::Log;
use crate::paths;
use crate::proto::{Role, short_name};
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;

const FILES: [(&str, &str); 4] = [
    ("pyproject.toml", include_str!("../runtime/pyproject.toml")),
    ("uv.lock", include_str!("../runtime/uv.lock")),
    ("system1.py", include_str!("../runtime/system1.py")),
    ("inference.py", include_str!("../runtime/inference.py")),
];
/// This file appears when the installation is complete. It holds the installed list of packages.
const DONE: &str = "installed.lock";

/// The settings of a model program.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Launch {
    pub args: Vec<String>,
    /// A program of the user in place of the built-in one.
    pub command: Option<Vec<String>>,
    /// The Python of the user in place of the installed one.
    pub python: String,
}

/// The command that runs a model on a port.
pub async fn command(role: Role, model: &Local, launch: &Launch, port: u16, log: &Log) -> Result<Vec<String>> {
    let path = model.path.display().to_string();
    let port = port.to_string();
    if let Some(own) = &launch.command {
        // The user writes the complete command, because the options are for the built-in programs.
        let fill = |part: &String| part.replace("{model}", &path).replace("{port}", &port);
        return Ok(own.iter().map(|part| paths::expand(&fill(part)).display().to_string()).collect());
    }
    let python = install(&launch.python, log).await?.display().to_string();
    let program = paths::runtime().join(format!("{}.py", role.key())).display().to_string();
    let mut command = vec![python, program, "--model".into(), path, "--port".into(), port];
    if role == Role::System1 {
        command.extend(["--name".into(), short_name(&model.id).into()]);
    }
    command.extend(launch.args.iter().cloned());
    Ok(command)
}

/// The Python program with the packages. The first time, this installs them.
async fn install(own: &str, log: &Log) -> Result<PathBuf> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());
    let _turn = ONE_AT_A_TIME.lock().await;

    let folder = paths::runtime();
    fs::create_dir_all(&folder).with_context(|| format!("cannot make {}", paths::short(&folder)))?;
    for (name, text) in FILES {
        if fs::read_to_string(folder.join(name)).ok().as_deref() != Some(text) {
            fs::write(folder.join(name), text).with_context(|| format!("cannot write {name}"))?;
        }
    }
    if !own.is_empty() {
        let python = paths::expand(own);
        if !python.exists() {
            bail!("config.toml, [runtime]: {} does not exist", paths::short(&python));
        }
        return Ok(python);
    }
    let python = folder.join(".venv/bin/python");
    let lock = FILES[1].1;
    if python.exists() && fs::read_to_string(folder.join(DONE)).ok().as_deref() == Some(lock) {
        return Ok(python);
    }

    let uv = find("uv").context("the program uv is not on this Mac. Install it with: brew install uv")?;
    log.add("Python packages: installation starts");
    let mut child = Command::new(uv)
        .args(["sync", "--frozen", "--no-progress", "--directory"])
        .arg(&folder)
        .env_remove("VIRTUAL_ENV")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("cannot start uv")?;
    let mut said = Vec::new();
    if let Some(output) = child.stderr.take() {
        let mut lines = BufReader::new(output).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            log.add(&line);
            said.push(line);
        }
    }
    if !child.wait().await?.success() {
        bail!("the Python packages did not install: {}", reason(&said));
    }
    fs::write(folder.join(DONE), lock)?;
    log.add("Python packages: installation is complete");
    Ok(python)
}

/// Why `uv` failed. It writes one line for each cause.
fn reason(said: &[String]) -> &str {
    let has = |sign: &str| said.iter().any(|line| line.contains(sign));
    if ["dns error", "client error (Connect)", "timed out"].into_iter().any(has) {
        return "there is no connection to the internet";
    }
    let error = said.iter().find_map(|line| line.trim().strip_prefix("error: "));
    error.or(said.last().map(|line| line.trim())).unwrap_or("uv gave no reason")
}

/// A program in PATH, or in the usual folders when PATH is short.
fn find(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let usual = ["/opt/homebrew/bin", "/usr/local/bin", "~/.local/bin", "~/.cargo/bin"];
    std::env::split_paths(&path)
        .chain(usual.map(paths::expand))
        .map(|folder| folder.join(name))
        .find(|program| program.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_installation_has_a_short_reason() {
        let said = |text: &str| text.lines().map(str::to_string).collect::<Vec<_>>();
        let offline = "error: Failed to fetch: `https://pypi.org/simple/mlx/`\n  Caused by: client error (Connect)\n  \
                       Caused by: dns error: failed to lookup address information";
        assert_eq!(reason(&said(offline)), "there is no connection to the internet");
        assert_eq!(
            reason(&said("Using CPython 3.12\nerror: No space left on device\n  Caused by: x")),
            "No space left on device"
        );
        assert_eq!(reason(&said("killed")), "killed");
        assert_eq!(reason(&[]), "uv gave no reason");
    }
}
