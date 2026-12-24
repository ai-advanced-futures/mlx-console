//! The record of the requests: who waits, what runs, and how fast each one was.

use super::Server;
use crate::proto::{Call, End, Measured, Role};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// The screen shows at most this number of finished calls and speed samples.
const CALLS: usize = 240;
const SAMPLES: usize = 480;
/// The time between two speed samples, in milliseconds.
const BEAT: u64 = 250;

/// One request, from its arrival to its end. If the client leaves, this value drops, and that ends the call.
pub struct Ticket {
    server: Arc<Server>,
    role: Role,
    /// The model that works on this call. `None` while the call is in the line.
    model: Option<String>,
    call: Call,
    arrived: Instant,
    started: Instant,
    first: Option<Instant>,
    last: Instant,
}

impl Ticket {
    pub fn new(server: &Arc<Server>, role: Role, questions: usize) -> Ticket {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let call = Call { id: NEXT.fetch_add(1, Relaxed), at, questions, ..Call::default() };
        let now = Instant::now();
        server.board.change(|state| state.desk_mut(role).running.push(call.clone()));
        Ticket { server: server.clone(), role, model: None, call, arrived: now, started: now, first: None, last: now }
    }

    /// The wait is over: this model works on the call now.
    pub fn start(&mut self, model: &str) {
        self.model = Some(model.to_string());
        self.started = Instant::now();
        self.edit(true, |call, ticket| {
            call.wait = millis(ticket.arrived, ticket.started);
            call.started = true;
        });
    }

    /// The model read this share of the prompt.
    pub fn read(&mut self, share: f32) {
        self.edit(true, |call, _| call.reading = Some(share));
    }

    /// The model wrote one token.
    pub fn token(&mut self) {
        self.last = Instant::now();
        let is_first = self.first.is_none();
        self.first.get_or_insert(self.last);
        self.server.worker(self.role).tokens.fetch_add(1, Relaxed);
        self.edit(is_first, |call, ticket| {
            call.tokens_out += 1;
            call.reading = None;
            call.first = ticket.first.map(|first| millis(ticket.started, first));
        });
    }

    /// The model program tells the exact numbers at the end.
    pub fn usage(&mut self, tokens_in: u64, tokens_out: u64) {
        self.call.tokens_in = tokens_in;
        self.call.tokens_out = tokens_out;
    }

    pub fn end(&mut self, end: End) {
        if self.call.end != End::Open {
            return;
        }
        let now = Instant::now();
        let call = &mut self.call;
        call.took = millis(self.started, now);
        call.reading = None;
        call.end = end;
        let time = self.first.map_or(now - self.started, |first| self.last - first).as_secs_f32();
        // With a stream, the time starts at the first token, so that token does not count.
        let tokens = call.tokens_out.saturating_sub(self.first.is_some() as u64) as f32;
        if tokens > 0.0 && time > 0.0 {
            call.speed = tokens / time;
        }
        let call = call.clone();
        if matches!(call.end, End::Failed(_)) {
            self.server.worker(self.role).doubt.notify_one();
        }
        self.server.worker(self.role).log.add(&line(&call));
        self.server.board.change(|state| {
            let desk = state.desk_mut(self.role);
            desk.running.retain(|running| running.id != call.id);
            // The screen shows only the calls of the model in use.
            if self.model.is_some() && self.model != desk.model {
                return;
            }
            if self.first.is_none() && call.speed > 0.0 {
                // The answer came in one piece. The chart shows its average speed for all of its time.
                while desk.flow.back().is_some_and(|speed| *speed < 0.0) {
                    desk.flow.pop_back();
                }
                desk.flow.extend((0..(call.took / BEAT).clamp(1, 80)).map(|_| tenth(call.speed)));
                desk.flow.push_back(0.0);
            }
            keep_last(&mut desk.flow, SAMPLES);
            desk.calls.push_back(call.clone());
            keep_last(&mut desk.calls, CALLS);
        });
        if let (End::Done, Some(model)) = (&call.end, &self.model) {
            learn(&self.server, self.role, model, &call);
        }
    }

    fn edit(&mut self, wake: bool, edit: impl FnOnce(&mut Call, &Ticket)) {
        let mut call = self.call.clone();
        edit(&mut call, self);
        self.call = call.clone();
        let role = self.role;
        let put = |state: &mut crate::proto::State| {
            if let Some(running) = state.desk_mut(role).running.iter_mut().find(|running| running.id == call.id) {
                *running = call;
            }
        };
        match wake {
            true => self.server.board.change(put),
            false => self.server.board.note(put),
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.end(End::Left);
    }
}

/// The model list shows the usual speed of each model on this Mac.
fn learn(server: &Server, role: Role, model: &str, call: &Call) {
    let edit = |measured: &mut Measured| {
        let (usual, new) = match role {
            Role::System1 => (&mut measured.decision, call.took as f32),
            Role::Inference => (&mut measured.speed, call.speed),
        };
        // The first request replaces the value from the start. Each later one changes it less.
        measured.requests += 1;
        *usual += (new - *usual) * (1.0 / measured.requests as f32).max(0.1);
    };
    // A short answer does not tell the speed.
    if role == Role::System1 || call.tokens_out >= 32 {
        server.measure(model, edit);
    }
}

/// One line for the log. It never contains the text of a request or an answer.
fn line(call: &Call) -> String {
    let seconds = |millis: u64| format!("{:.1} s", millis as f64 / 1000.0);
    let mut parts = vec![match &call.end {
        End::Done | End::Open => "answered".to_string(),
        End::Left => "the client left".to_string(),
        End::Failed(reason) => format!("failed: {reason}"),
    }];
    if call.wait > 100 {
        parts.push(format!("waited {}", seconds(call.wait)));
    }
    parts.push(match call.took {
        took @ 0..1000 => format!("took {took} ms"),
        took => format!("took {}", seconds(took)),
    });
    if call.tokens_in > 0 {
        parts.push(format!("read {} tokens", call.tokens_in));
    }
    if call.tokens_out > 0 {
        parts.push(format!("wrote {} tokens at {:.1} tokens/s", call.tokens_out, call.speed));
    }
    let end = (call.at + call.wait + call.took) / 1000;
    format!("{} call {}", crate::log::clock(end), parts.join(", "))
}

fn millis(from: Instant, to: Instant) -> u64 {
    to.saturating_duration_since(from).as_millis() as u64
}

fn tenth(speed: f32) -> f32 {
    (speed * 10.0).round() / 10.0
}

fn keep_last<T>(list: &mut VecDeque<T>, count: usize) {
    list.drain(..list.len().saturating_sub(count));
}

/// Measures the tokens each second of the inference model, over the last second.
#[derive(Default)]
pub struct Meter {
    /// The time and the token count of the last beats.
    marks: VecDeque<(Instant, u64)>,
}

impl Meter {
    /// The server calls this each 250 ms.
    pub fn beat(&mut self, server: &Server) {
        let role = Role::Inference;
        let (works, writes, was_quiet) = server.board.read(|state| {
            let desk = state.desk(role);
            let has = |check: fn(&Call) -> bool| desk.running.iter().any(check);
            let was_quiet = desk.flow.back().is_none_or(|speed| *speed == 0.0);
            (has(|call| call.started), has(|call| call.first.is_some()), was_quiet)
        });
        if !writes {
            self.marks.clear();
        }
        if !works && was_quiet {
            return;
        }
        let speed = if writes {
            let now = (Instant::now(), server.worker(role).tokens.load(Relaxed));
            self.marks.push_back(now);
            keep_last(&mut self.marks, 5);
            let old = self.marks[0];
            if self.marks.len() == 1 {
                return;
            }
            tenth((now.1 - old.1) as f32 / (now.0 - old.0).as_secs_f32())
        } else if works {
            -1.0
        } else {
            0.0
        };
        server.board.change(|state| {
            let desk = state.desk_mut(role);
            desk.speed = speed.max(0.0);
            desk.flow.push_back(speed);
            keep_last(&mut desk.flow, SAMPLES);
        });
    }
}
