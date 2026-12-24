//! One model program: its start, its memory, and its end.

use crate::log::Log;
use crate::machine;
use anyhow::{Context, Result};
use std::net::{Ipv4Addr, TcpListener};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::time::timeout;

pub struct Engine {
    /// The guard process. It is the head of the group of the program.
    guard: Child,
    group: i32,
}

/// A free port for a model program. macOS gives the ports from 49152 to outgoing connections, too, so
/// one of those can be in use when the program opens it. `address` is the port for the clients of this
/// model. Two servers cannot have the same one, so they do not get the same port here.
pub fn free_port(address: u16) -> Result<u16> {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let first = 35_000 + address % 1_400 * 10;
    let mut ports = (0..10).map(|_| first + NEXT.fetch_add(1, Relaxed) % 10);
    let port = ports.find(|port| TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok());
    port.context("no port is free for the model program")
}

impl Engine {
    pub fn start(command: &[String], log: &Arc<Log>) -> Result<Engine> {
        let mut guard = Command::new(std::env::current_exe()?)
            .arg("guard")
            .arg(std::process::id().to_string())
            .args(command)
            .env("PYTHONUNBUFFERED", "1")
            // The model is on this Mac. A model program must not download another one.
            .env("HF_HUB_OFFLINE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .context("cannot start the model program")?;
        follow(guard.stdout.take(), log);
        follow(guard.stderr.take(), log);
        let group = guard.id().context("the model program ended at once")? as i32;
        Ok(Engine { guard, group })
    }

    pub fn memory(&self) -> u64 {
        machine::group_memory(self.group)
    }

    /// Waits for the end of the program and tells how it ended.
    pub async fn end(&mut self) -> String {
        match self.wait().await {
            None | Some(137) => "the model program was stopped by force. Possibly the memory was full".into(),
            Some(code @ 129..=159) => format!("signal {} stopped the model program", code - 128),
            Some(code) => format!("the model program ended with exit code {code}"),
        }
    }

    /// Stops the program. The guard gives it 3 seconds, then stops it by force.
    pub async fn stop(mut self) {
        // Without an id, the guard ended before, and its group is empty.
        if self.guard.id().is_some() {
            self.signal(libc::SIGTERM);
            if timeout(Duration::from_secs(5), self.wait()).await.is_err() {
                self.signal(libc::SIGKILL);
                self.wait().await;
            }
        }
    }

    /// Waits for the guard and gives its exit code.
    async fn wait(&mut self) -> Option<i32> {
        let end = self.guard.wait().await;
        // If another program stopped the guard by force, the model program still runs.
        self.signal(libc::SIGKILL);
        end.ok()?.code()
    }

    fn signal(&self, signal: i32) {
        // SAFETY: the group is the one that this struct started. macOS gives its number to no
        // other group while a program is in it, and not again in the moment after its end.
        unsafe { libc::killpg(self.group, signal) };
    }
}

/// Copies the output of a program to the log.
fn follow(output: Option<impl AsyncRead + Unpin + Send + 'static>, log: &Arc<Log>) {
    let (Some(output), log) = (output, log.clone()) else { return };
    tokio::spawn(async move {
        let mut reader = BufReader::new(output);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line).await.is_ok_and(|size| size > 0) {
            log.add(&String::from_utf8_lossy(&line));
            line.clear();
        }
    });
}
