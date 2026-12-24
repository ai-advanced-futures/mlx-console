//! The socket between the server and its screens.

use super::Server;
use crate::paths;
use crate::proto::{Order, Reply, Role};
use anyhow::{Context, Result};
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio::time::{MissedTickBehavior, interval};

/// A screen gets at most 10 updates each second.
const BEAT: Duration = Duration::from_millis(100);

pub fn bind() -> Result<UnixListener> {
    let path = paths::socket();
    // The lock tells that no other server runs, so an old socket has no owner.
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("cannot open {}", paths::short(&path)))?;
    fs::set_permissions(&path, Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub async fn listen(server: Arc<Server>, listener: UnixListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                tokio::spawn(screen(server.clone(), stream));
            }
            Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
        }
    }
}

/// Talks with one screen until it closes.
async fn screen(server: Arc<Server>, stream: UnixStream) {
    let (orders, mut screen) = stream.into_split();
    let mut orders = BufReader::new(orders).lines();
    let mut changes = server.board.watch();
    let mut beat = interval(BEAT);
    beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let (found, mut results) = mpsc::unbounded_channel();
    let mut searches: [Option<AbortHandle>; 2] = [None, None];
    let mut log: Option<(Role, u64)> = None;
    let mut last = String::new();
    tokio::spawn(server.clone().find_remote());
    changes.mark_changed();

    let work = async {
        loop {
            tokio::select! {
                order = orders.next_line() => {
                    let Some(order) = order? else { return Ok::<_, std::io::Error>(()) };
                    match serde_json::from_str(&order) {
                        Ok(Order::Search { role, text }) => {
                            let search = &mut searches[role as usize];
                            search.take().inspect(AbortHandle::abort);
                            let (hub, found) = (server.hub.clone(), found.clone());
                            *search = Some(tokio::spawn(async move {
                                let (models, problem) = match hub.search(role, &text).await {
                                    Ok(models) => (models, None),
                                    Err(problem) => (Vec::new(), Some(format!("{problem:#}"))),
                                };
                                let _ = found.send(Reply::Found { role, text, models, problem });
                            }).abort_handle());
                        }
                        Ok(Order::Log { role }) => log = role.map(|role| (role, 0)),
                        Ok(order) => server.order(order),
                        Err(_) => {}
                    }
                }
                Some(result) = results.recv() => {
                    send(&mut screen, &result).await?;
                    continue;
                }
                _ = beat.tick() => {}
            }
            if changes.has_changed().unwrap_or(false) {
                changes.mark_unchanged();
                let state = server.board.read(|state| Reply::State(Box::new(state.clone())));
                let state = serde_json::to_string(&state).unwrap_or_default();
                if state != last {
                    screen.write_all(state.as_bytes()).await?;
                    screen.write_all(b"\n").await?;
                    last = state;
                }
            }
            if let Some((role, seen)) = &mut log {
                let (lines, count) = server.worker(*role).log.since(*seen);
                if !lines.is_empty() || *seen == 0 {
                    let reply = Reply::Log { role: *role, fresh: *seen == 0, lines };
                    *seen = count.max(1);
                    send(&mut screen, &reply).await?;
                }
            }
        }
    };
    let _ = work.await;
    searches.iter().flatten().for_each(AbortHandle::abort);
}

async fn send(screen: &mut OwnedWriteHalf, reply: &Reply) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(reply)?;
    line.push(b'\n');
    screen.write_all(&line).await
}
