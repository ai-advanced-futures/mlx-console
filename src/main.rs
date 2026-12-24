//! Runs two MLX models on a Mac: one for decisions, one for text.

mod client;
mod config;
mod download;
mod engine;
mod guard;
mod hub;
mod keys;
mod library;
mod log;
mod machine;
mod paths;
mod proto;
mod runtime;
mod server;
mod ui;

use anyhow::{Context, Result, bail};
use client::Client;
use proto::{Order, Role, State, Status};
use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::time::Duration;

const HELP: &str = "\
mlx-console: two MLX models on your Mac, one for decisions and one for text

  mlx-console                 Open the screen. The models continue when you close it.
  mlx-console status          Show the models and their addresses.
  mlx-console status --json   The same, for scripts.
  mlx-console stop            Stop the models and the server.
  mlx-console serve           Run the server in this terminal, without the screen.
  mlx-console --version";

/// Writes a line for the user. A closed pipe or a full disk must not stop the program.
pub fn say(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

pub fn warn(text: &str) {
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn help() -> String {
    format!("{HELP}\n\nSettings: {}", paths::short(&config::path()))
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            warn(&format!("mlx-console: {problem:#}"));
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        [] => screen()?,
        ["serve"] => server::run()?,
        ["stop"] => with_client(stop)?,
        ["status"] => with_client(async |client| show(client, false).await)?,
        ["status", "--json"] => with_client(async |client| show(client, true).await)?,
        ["guard", process, _, ..] => guard::run(process.parse().context("no process")?, &arguments[2..]),
        ["--help" | "-h" | "help"] => say(&help()),
        ["--version" | "-V"] => say(&format!("mlx-console {}", env!("CARGO_PKG_VERSION"))),
        _ => bail!("unknown command: {}\n\n{}", words.join(" "), help()),
    }
    Ok(())
}

fn screen() -> Result<()> {
    if !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        bail!("the screen needs a terminal; for scripts, use: mlx-console status --json");
    }
    let words = runtime()?.block_on(async {
        let mut client = Client::open().await?;
        let state = client.first().await?;
        ui::run(client, state).await
    })?;
    if !words.is_empty() {
        say(&words);
    }
    Ok(())
}

fn with_client(work: impl AsyncFnOnce(Option<Client>) -> Result<()>) -> Result<()> {
    runtime()?.block_on(async { work(Client::connect().await).await })
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread().enable_all().build()?)
}

async fn stop(client: Option<Client>) -> Result<()> {
    let Some(mut client) = client else {
        say("mlx-console does not run");
        return Ok(());
    };
    client.orders.send(&Order::Shutdown).await?;
    let end = async {
        while client.replies.next().await.is_some() {}
        while client::is_locked() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), end).await.context("the server did not stop in 20 seconds")?;
    say("mlx-console stopped, and the memory is free");
    Ok(())
}

async fn show(client: Option<Client>, as_json: bool) -> Result<()> {
    let state = match client {
        Some(mut client) => Some(client.first().await?),
        None => None,
    };
    match state {
        state if as_json => say(&serde_json::to_string_pretty(&state)?),
        Some(state) => {
            state.problem.iter().for_each(|problem| say(problem));
            Role::ALL.iter().for_each(|role| say(&summary(&state, *role)));
        }
        None => say("mlx-console does not run"),
    }
    Ok(())
}

fn summary(state: &State, role: Role) -> String {
    let desk = state.desk(role);
    let model = desk.model.as_deref().map_or("no model", proto::short_name);
    let status = match &desk.status {
        Status::Empty => String::new(),
        Status::Stopped => " is stopped".into(),
        Status::Preparing => " prepares".into(),
        Status::Loading(share) => format!(" loads, {:.0}%", share * 100.0),
        Status::Ready => {
            let addresses: Vec<&str> = desk.open_addresses().map(String::as_str).collect();
            if addresses.is_empty() { " runs".into() } else { format!(" runs at {}", addresses.join(" and ")) }
        }
        Status::Stopping => " stops".into(),
        Status::Failed(reason) => format!(" does not run: {reason}"),
    };
    let mut text = format!("{}: {model}{status}", role.title());
    for (port, program) in &desk.blocked {
        text += &format!("\n  Port {port} does not give this model: {program}");
    }
    for download in state.downloads.iter().filter(|download| download.role == role) {
        let word = if download.stopped { "stopped" } else { "is" };
        let name = proto::short_name(&download.model);
        text += &format!("\n  The download of {name} {word} at {}%", download.percent());
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use proto::{Desk, Download};

    #[test]
    fn the_status_tells_what_each_model_does() {
        assert_eq!(summary(&State::default(), Role::System1), "System 1: no model");
        let (address, model) = ("http://127.0.0.1:8003".to_string(), Some("org/writer".to_string()));
        for (status, text) in [
            (Status::Stopped, "is stopped"),
            (Status::Preparing, "prepares"),
            (Status::Loading(0.254), "loads, 25%"),
            (Status::Ready, "runs at http://127.0.0.1:8003"),
            (Status::Stopping, "stops"),
            (Status::Failed("no memory".into()), "does not run: no memory"),
        ] {
            let inference = Desk { model: model.clone(), addresses: vec![address.clone()], status, ..Desk::default() };
            let state = State { inference, ..State::default() };
            assert_eq!(summary(&state, Role::Inference), format!("Inference: writer {text}"));
        }
    }

    #[test]
    fn the_status_names_blocked_ports_and_downloads() {
        let download = |stopped| Download {
            model: "org/judge".into(),
            role: Role::System1,
            size: 9,
            own_program: false,
            total: 10,
            done: 4,
            rate: 0.0,
            stopped,
            problem: None,
        };
        let addresses = [8001, 8002].map(|port| format!("http://127.0.0.1:{port}")).to_vec();
        let mut system1 = Desk { model: Some("old".into()), status: Status::Ready, addresses, ..Desk::default() };
        system1.blocked.insert(8001, "nginx uses it (process 7)".into());
        let mut state = State { system1, downloads: vec![download(false), download(true)], ..State::default() };
        let lines = "System 1: old runs at http://127.0.0.1:8002\n  \
                     Port 8001 does not give this model: nginx uses it (process 7)\n  \
                     The download of judge is at 40%\n  The download of judge stopped at 40%";
        assert_eq!(summary(&state, Role::System1), lines);
        assert_eq!(summary(&state, Role::Inference), "Inference: no model");
        // Without a free port, the model has no address.
        state.system1.blocked.insert(8002, "nginx uses it (process 7)".into());
        assert!(summary(&state, Role::System1).starts_with("System 1: old runs\n"));
    }
}
