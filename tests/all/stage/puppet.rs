//! A server that does what a test tells it. The screen cannot see the difference.

use super::World;
use super::proto::{Order, Reply, State};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::watch;

/// A line that closes the connection.
const END: &str = "end";

pub struct Puppet {
    orders: Arc<Mutex<Vec<Order>>>,
    lines: watch::Sender<Vec<String>>,
}

impl Puppet {
    pub fn open(world: &World, state: &State) -> Puppet {
        let folder = world.path(".local/state/mlx-console");
        std::fs::create_dir_all(&folder).unwrap();
        let listener = UnixListener::bind(folder.join("server.sock")).unwrap();
        let orders = Arc::new(Mutex::new(Vec::new()));
        let lines = watch::Sender::new(vec![line(&Reply::State(Box::new(state.clone())))]);
        let (kept, shared) = (orders.clone(), lines.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (input, mut output) = stream.into_split();
                let mut input = BufReader::new(input).lines();
                let mut lines = shared.subscribe();
                let orders = kept.clone();
                tokio::spawn(async move {
                    while let Ok(Some(order)) = input.next_line().await {
                        orders.lock().unwrap().push(serde_json::from_str(&order).unwrap());
                    }
                });
                tokio::spawn(async move {
                    let mut sent = 0;
                    loop {
                        let new: Vec<String> = lines.borrow_and_update()[sent..].to_vec();
                        sent += new.len();
                        for line in new {
                            if line == END || output.write_all(line.as_bytes()).await.is_err() {
                                return;
                            }
                        }
                        if lines.changed().await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        Puppet { orders, lines }
    }

    pub fn show(&self, state: &State) {
        self.reply(&Reply::State(Box::new(state.clone())));
    }

    pub fn reply(&self, reply: &Reply) {
        self.lines.send_modify(|lines| lines.push(line(reply)));
    }

    /// Ends all connections, as a server that stops.
    pub fn close(&self) {
        self.lines.send_modify(|lines| lines.push(END.into()));
    }

    /// The orders that came since the last look.
    pub fn orders(&self) -> Vec<Order> {
        std::mem::take(&mut self.orders.lock().unwrap())
    }

    /// Waits for the next order that is not a rescan.
    pub async fn order(&self) -> Order {
        let mut found = None;
        super::until("an order", || {
            let mut orders = self.orders.lock().unwrap();
            orders.retain(|order| *order != Order::Rescan);
            if !orders.is_empty() {
                found = Some(orders.remove(0));
            }
            found.is_some()
        })
        .await;
        found.unwrap()
    }
}

fn line(reply: &Reply) -> String {
    serde_json::to_string(reply).unwrap() + "\n"
}
