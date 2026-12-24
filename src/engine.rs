//! One model program: its start, its memory, and its end.

use crate::log::Log;
use crate::machine;
use anyhow::{Context, Result};
use std::io::ErrorKind;
use std::net::{Ipv4Addr, TcpStream};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};
use tokio::task::JoinSet;
use tokio::time::timeout;

pub struct Engine {
    /// The guard process. It is the head of the group of the program.
    guard: Child,
    group: i32,
    log: Arc<Log>,
    /// The number of lines in the log before this program.
    start: u64,
    /// The tasks that copy the output to the log.
    output: JoinSet<()>,
}

/// A free port for a model program. macOS gives the ports from 49152 to outgoing connections, too, so
/// one of those can be in use when the program opens it. `address` is the port for the clients of this
/// model. Two servers cannot have the same one, so they do not get the same port here.
pub fn free_port(address: u16) -> Result<u16> {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let mut ports = (0..10).map(|_| first_port(address) + NEXT.fetch_add(1, Relaxed) % 10);
    // A look must not open the port: a program that starts at this moment gets a copy of each open port, and
    // then the port is in use until that program ends.
    let is_free = |port: &u16| {
        let answer = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, *port).into(), Duration::from_millis(100));
        answer.is_err_and(|error| error.kind() == ErrorKind::ConnectionRefused)
    };
    ports.find(is_free).context("no port is free for the model program")
}

/// The first one of the 10 ports for this address.
fn first_port(address: u16) -> u16 {
    35_000 + address % 1_400 * 10
}

impl Engine {
    pub fn start(command: &[String], log: &Arc<Log>) -> Result<Engine> {
        let start = log.count();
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
        let mut output = JoinSet::new();
        guard.stdout.take().map(|pipe| output.spawn(follow(pipe, log.clone())));
        guard.stderr.take().map(|pipe| output.spawn(follow(pipe, log.clone())));
        let group = guard.id().context("the model program ended at once")? as i32;
        Ok(Engine { guard, group, log: log.clone(), start, output })
    }

    pub fn memory(&self) -> u64 {
        machine::group_memory(self.group)
    }

    /// Waits for the end of the program and tells how it ended.
    pub async fn end(&mut self) -> String {
        describe(self.wait().await)
    }

    /// Stops the program if it still runs, and gives the last error in its output. The guard gives the
    /// program 3 seconds, then stops it by force.
    pub async fn stop(mut self) -> Option<String> {
        // Without an id, the guard ended before, and its group is empty.
        if self.guard.id().is_some() {
            self.signal(libc::SIGTERM);
            if timeout(Duration::from_secs(5), self.wait()).await.is_err() {
                self.signal(libc::SIGKILL);
                self.wait().await;
            }
        }
        // The last lines can come after the end. A helper program that left the group can keep the pipe open.
        let rest = async { while self.output.join_next().await.is_some() {} };
        let _ = timeout(Duration::from_secs(1), rest).await;
        self.log.last_error(self.start)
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

/// How a program ended, from the exit code of its guard. Without a code, someone stopped the guard.
fn describe(code: Option<i32>) -> String {
    match code {
        None | Some(137) => "the model program was stopped by force. Possibly the memory was full".into(),
        Some(code @ 129..=159) => format!("signal {} stopped the model program", code - 128),
        Some(code) => format!("the model program ended with exit code {code}"),
    }
}

/// Copies the output of a program to the log.
async fn follow(output: impl AsyncRead + Unpin, log: Arc<Log>) {
    let mut reader = BufReader::new(output);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line).await.is_ok_and(|size| size > 0) {
        log.add(&String::from_utf8_lossy(&line));
        line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn the_exit_code_tells_how_a_program_ended() {
        assert_eq!(describe(Some(1)), "the model program ended with exit code 1");
        assert_eq!(describe(Some(128 + libc::SIGSEGV)), "signal 11 stopped the model program");
        for code in [None, Some(128 + libc::SIGKILL)] {
            assert!(describe(code).contains("by force"), "{code:?}");
        }
    }

    #[tokio::test]
    async fn the_reason_can_come_after_the_end() {
        crate::area::close();
        let log = Arc::new(Log::default());
        log.add("ValueError: of the program before");
        let mut guard = Command::new("/usr/bin/true").process_group(0).spawn().unwrap();
        let group = guard.id().unwrap() as i32;
        guard.wait().await.unwrap();
        let (mut output, late) = (JoinSet::new(), log.clone());
        output.spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            late.add("RuntimeError: out of memory");
        });
        let engine = Engine { guard, group, start: log.count(), log, output };
        assert_eq!(engine.stop().await.as_deref(), Some("RuntimeError: out of memory"));
    }

    #[test]
    fn a_model_gets_a_free_port_that_no_other_server_uses() {
        let in_use = TcpListener::bind((Ipv4Addr::LOCALHOST, first_port(8001) + 5)).unwrap();
        let ports = [8001, 8003].map(|address| (0..20).map(|_| free_port(address).unwrap()).collect::<Vec<_>>());
        assert!(ports[0].iter().all(|port| !ports[1].contains(port)), "{ports:?}");
        assert!(!ports[0].contains(&in_use.local_addr().unwrap().port()), "{ports:?}");
        assert!((0..=u16::MAX).all(|address| (35_000..49_000).contains(&first_port(address))));
    }
}
