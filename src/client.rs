//! The connection from a screen or a command to the server.

use crate::paths;
use crate::proto::{Order, Reply, State};
use anyhow::{Context, Result, bail};
use std::fs::OpenOptions;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

pub struct Client {
    pub replies: Replies,
    pub orders: Orders,
}

pub struct Replies(Lines<BufReader<OwnedReadHalf>>);

pub struct Orders(OwnedWriteHalf);

/// True while a server runs, also in its last moment.
pub fn is_locked() -> bool {
    std::fs::File::open(paths::lock()).is_ok_and(|file| file.try_lock().is_err())
}

impl Client {
    /// Connects to the server that runs. `None` if there is none.
    pub async fn connect() -> Option<Client> {
        let stream = UnixStream::connect(paths::socket()).await.ok()?;
        let (replies, orders) = stream.into_split();
        Some(Client { replies: Replies(BufReader::new(replies).lines()), orders: Orders(orders) })
    }

    /// Connects to the server, and starts it first if it does not run.
    pub async fn open() -> Result<Client> {
        if let Some(client) = Client::connect().await {
            return Ok(client);
        }
        let log = paths::logs().join("server.log");
        std::fs::create_dir_all(paths::logs())
            .with_context(|| format!("cannot make the folder {}", paths::short(&paths::logs())))?;
        let output = OpenOptions::new().create(true).append(true).open(&log);
        let output = output.with_context(|| format!("cannot write {}", paths::short(&log)))?;
        let mut server = Command::new(std::env::current_exe()?);
        server.arg("serve").stdin(Stdio::null()).stdout(output.try_clone()?).stderr(output);
        // SAFETY: `setsid` is safe to call between fork and exec. The server gets its own
        // session, so it stays when the terminal closes.
        unsafe {
            server.pre_exec(|| {
                libc::setsid();
                Ok(())
            })
        };
        let mut server = server.spawn().context("cannot start the server")?;
        let start = Instant::now();
        // A server that stops at this moment needs some seconds before a new one can start.
        while start.elapsed() < Duration::from_secs(15) {
            // If another screen started a server at the same moment, this one ends after that one is open.
            let has_ended = server.try_wait()?.is_some();
            if let Some(client) = Client::connect().await {
                return Ok(client);
            }
            if has_ended {
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                let reason = text.lines().last().unwrap_or_default();
                bail!("the server does not start: {}", reason.trim_start_matches("mlx-console: "));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        bail!("the server does not answer; read {}", paths::short(&log))
    }

    /// The first state. It tells if the server is from the same version as this program.
    pub async fn first(&mut self) -> Result<State> {
        let line = self.replies.0.next_line().await?.context("the server closed the connection")?;
        let version = serde_json::from_str::<serde_json::Value>(&line)?["state"]["version"].clone();
        match serde_json::from_str(&line) {
            Ok(Reply::State(state)) if version == env!("CARGO_PKG_VERSION") => Ok(*state),
            _ => bail!(
                "the server is from version {}, and this is version {}. Stop the old server: mlx-console stop",
                version.as_str().unwrap_or("?"),
                env!("CARGO_PKG_VERSION"),
            ),
        }
    }
}

impl Replies {
    /// `None` when the server ends.
    pub async fn next(&mut self) -> Option<Reply> {
        loop {
            let line = self.0.next_line().await.ok()??;
            if let Ok(reply) = serde_json::from_str(&line) {
                return Some(reply);
            }
        }
    }
}

impl Orders {
    pub async fn send(&mut self, order: &Order) -> Result<()> {
        let mut line = serde_json::to_vec(order)?;
        line.push(b'\n');
        Ok(self.0.write_all(&line).await?)
    }
}
