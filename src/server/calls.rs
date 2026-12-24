//! The record of the requests: who waits, what runs, and how fast each one was.

use super::Server;
use super::stream::News;
use crate::proto::{Call, Desk, End, Measured, Role, State};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// The screen shows at most this number of finished calls and speed samples.
const CALLS: usize = 240;
const SAMPLES: usize = 480;
/// The time between two speed samples, in milliseconds.
const BEAT: u64 = 250;
/// Tokens can arrive together, so less time than this does not tell the speed. In seconds.
const SHORTEST: f32 = 0.02;

/// One request, from its arrival to its end. If the client leaves, this value drops, and that ends the call.
pub struct Ticket {
    server: Arc<Server>,
    role: Role,
    /// The model that works on this call. `None` while the call is in the line.
    model: Option<String>,
    record: Record,
}

impl Ticket {
    pub fn new(server: &Arc<Server>, role: Role, questions: usize) -> Ticket {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let call = Call { id: NEXT.fetch_add(1, Relaxed), at, questions, ..Call::default() };
        server.board.change(|state| state.desk_mut(role).running.push(call.clone()));
        Ticket { server: server.clone(), role, model: None, record: Record::new(call, Instant::now()) }
    }

    /// The wait is over: this model works on the call now.
    pub fn start(&mut self, model: &str) {
        self.model = Some(model.to_string());
        self.record.start(Instant::now());
        self.show(true);
    }

    pub fn hear(&mut self, news: News) {
        let wakes = match news {
            News::Read(share) => {
                self.record.call.reading = Some(share);
                true
            }
            News::Token => {
                self.server.worker(self.role).tokens.fetch_add(1, Relaxed);
                self.record.token(Instant::now())
            }
            News::Usage(usage) => return self.record.usage(&usage),
            News::Done => return self.end(End::Done),
        };
        self.show(wakes);
    }

    pub fn end(&mut self, end: End) {
        if self.record.call.end != End::Open {
            return;
        }
        self.record.end(end, Instant::now());
        let (call, worker) = (&self.record.call, self.server.worker(self.role));
        if matches!(call.end, End::Failed(_)) {
            worker.doubt.notify_one();
        }
        worker.log.add(&line(call));
        self.server.board.change(|state| keep(state.desk_mut(self.role), call, self.model.as_deref()));
        // A short answer does not tell the usual speed.
        let tells = self.role == Role::System1 || call.tokens_out >= 32 && call.speed > 0.0;
        if let (End::Done, Some(model), true) = (&call.end, &self.model, tells) {
            self.server.measure(model, |measured| learn(measured, self.role, call));
        }
    }

    /// Puts the numbers into the state. Without `wakes`, the screens see them with the next change.
    fn show(&self, wakes: bool) {
        let call = &self.record.call;
        let put = |state: &mut State| {
            if let Some(running) = state.desk_mut(self.role).running.iter_mut().find(|running| running.id == call.id) {
                running.clone_from(call);
            }
        };
        match wakes {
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

/// The numbers and the times of one call.
struct Record {
    call: Call,
    arrived: Instant,
    started: Instant,
    first: Option<Instant>,
    last: Instant,
}

impl Record {
    fn new(call: Call, now: Instant) -> Record {
        Record { call, arrived: now, started: now, first: None, last: now }
    }

    fn start(&mut self, now: Instant) {
        self.started = now;
        self.call.wait = millis(self.arrived, now);
        self.call.started = true;
    }

    /// Counts one token. True for the first one.
    fn token(&mut self, now: Instant) -> bool {
        let is_first = self.first.is_none();
        self.last = now;
        self.call.first = Some(millis(self.started, *self.first.get_or_insert(now)));
        self.call.tokens_out += 1;
        self.call.reading = None;
        is_first
    }

    /// The model program tells the exact numbers. Each API has its own names for them.
    fn usage(&mut self, usage: &Value) {
        let count = |names: [&str; 2]| names.iter().find_map(|name| usage[name].as_u64());
        let call = &mut self.call;
        call.tokens_in = count(["prompt_tokens", "input_tokens"]).unwrap_or(call.tokens_in);
        call.tokens_out = count(["completion_tokens", "output_tokens"]).unwrap_or(call.tokens_out);
    }

    fn end(&mut self, end: End, now: Instant) {
        let time = self.first.map_or(now - self.started, |first| self.last - first).as_secs_f32();
        let call = &mut self.call;
        // With a stream, the time starts at the first token, so that token does not count.
        let tokens = call.tokens_out.saturating_sub(self.first.is_some() as u64) as f32;
        if time >= SHORTEST {
            call.speed = tokens / time;
        }
        call.took = millis(self.started, now);
        call.reading = None;
        call.end = end;
    }
}

/// Puts a finished call into the list. `model` is the one that worked on it.
fn keep(desk: &mut Desk, call: &Call, model: Option<&str>) {
    desk.running.retain(|running| running.id != call.id);
    // The screen shows only the calls of the model in use.
    if model.is_some() && model != desk.model.as_deref() {
        return;
    }
    if call.speed > 0.0 && !desk.flow.back().is_some_and(|speed| *speed > 0.0) {
        // The answer came in one piece, or before the meter had two marks. The chart shows its average speed.
        while call.first.is_none() && desk.flow.back().is_some_and(|speed| *speed < 0.0) {
            desk.flow.pop_back();
        }
        let beats = (call.took - call.first.unwrap_or(0)) / BEAT;
        desk.flow.extend((0..beats.clamp(1, 80)).map(|_| tenth(call.speed)));
        desk.flow.push_back(0.0);
    }
    keep_last(&mut desk.flow, SAMPLES);
    desk.calls.push_back(call.clone());
    keep_last(&mut desk.calls, CALLS);
}

/// The model list shows the usual speed of each model on this Mac.
fn learn(measured: &mut Measured, role: Role, call: &Call) {
    let (usual, new) = match role {
        Role::System1 => (&mut measured.decision, call.took as f32),
        Role::Inference => (&mut measured.speed, call.speed),
    };
    // The first request replaces the value from the start. Each later one changes it less.
    measured.requests += 1;
    *usual += (new - *usual) * (1.0 / measured.requests as f32).max(0.1);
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
        let speed = if call.speed > 0.0 { format!(" at {:.1} tokens/s", call.speed) } else { String::new() };
        parts.push(format!("wrote {} tokens{speed}", call.tokens_out));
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
        let tokens = server.worker(role).tokens.load(Relaxed);
        let speed = server.board.read(|state| self.speed(state.desk(role), tokens, Instant::now()));
        let Some(speed) = speed else { return };
        server.board.change(|state| {
            let desk = state.desk_mut(role);
            desk.speed = speed.max(0.0);
            desk.flow.push_back(speed);
            keep_last(&mut desk.flow, SAMPLES);
        });
    }

    /// The next value of the chart. `None` if the chart stays as it is.
    fn speed(&mut self, desk: &Desk, tokens: u64, now: Instant) -> Option<f32> {
        if desk.running.iter().any(|call| call.first.is_some()) {
            self.marks.push_back((now, tokens));
            keep_last(&mut self.marks, 5);
            let (start, old) = self.marks[0];
            return (self.marks.len() > 1).then(|| tenth((tokens - old) as f32 / (now - start).as_secs_f32()));
        }
        self.marks.clear();
        let works = desk.running.iter().any(|call| call.started);
        let was_quiet = desk.flow.back().is_none_or(|speed| *speed == 0.0);
        if works { Some(-1.0) } else { (!was_quiet).then_some(0.0) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    /// A call that arrives at the start, waits, writes a token at each of these times, and ends.
    fn call(wait: u64, tokens: &[u64], usage: Value, end: u64) -> Call {
        let start = Instant::now();
        let at = |time| start + Duration::from_millis(time);
        let mut record = Record::new(Call { id: 1, ..Call::default() }, start);
        record.start(at(wait));
        for (count, time) in tokens.iter().enumerate() {
            record.call.reading = Some(0.5);
            assert_eq!(record.token(at(*time)), count == 0);
        }
        record.usage(&usage);
        record.end(End::Done, at(end));
        record.call
    }

    #[test]
    fn a_call_has_the_times_and_the_speed_of_its_work() {
        let stream = call(100, &[150, 160, 170, 180, 190], Value::Null, 300);
        assert_eq!((stream.wait, stream.first, stream.took, stream.tokens_out), (100, Some(50), 200, 5));
        assert!((stream.speed - 100.0).abs() < 0.1 && stream.reading.is_none(), "{stream:?}");
        // The program knows the numbers best, but it does not always tell all of them.
        let exact = call(0, &[10, 60], json!({"prompt_tokens": 9, "completion_tokens": 11}), 70);
        assert!(exact.tokens_in == 9 && exact.tokens_out == 11 && (exact.speed - 200.0).abs() < 0.1, "{exact:?}");
        let other = call(0, &[10, 20], json!({"total_tokens": 12}), 30);
        assert_eq!((other.tokens_in, other.tokens_out), (0, 2));
        // Two tokens in one packet do not make a speed of a million tokens each second.
        assert_eq!(call(0, &[10, 10], Value::Null, 11).speed, 0.0);
        // An answer in one piece: the speed is the average for the complete time.
        let piece = call(0, &[], json!({"input_tokens": 9, "output_tokens": 50}), 500);
        assert!(piece.first.is_none() && (piece.speed - 100.0).abs() < 0.1, "{piece:?}");
    }

    #[test]
    fn the_list_has_the_calls_of_the_model_in_use() {
        let mut desk = Desk { model: Some("new".into()), ..Desk::default() };
        let answer = call(0, &[], json!({"output_tokens": 50}), 500);
        desk.running = vec![answer.clone(), Call { id: 2, ..Call::default() }];
        desk.flow = [0.0, -1.0, -1.0].into();
        keep(&mut desk, &answer, Some("old"));
        assert_eq!((desk.running.len(), desk.calls.len(), desk.flow.len()), (1, 0, 3));
        // An answer in one piece draws its speed for its time. A call that no model took has no time.
        keep(&mut desk, &answer, Some("new"));
        assert_eq!(desk.flow, [0.0, 100.0, 100.0, 0.0]);
        keep(&mut desk, &Call { end: End::Left, ..Call::default() }, None);
        assert_eq!((desk.calls.len(), desk.flow.len()), (2, 4));
        // The meter had no time for a short text, so the chart gets its average speed, too. The time to read stays.
        desk.flow = [0.0, -1.0].into();
        let short = call(0, &[300, 325, 350], Value::Null, 360);
        keep(&mut desk, &short, Some("new"));
        assert_eq!(desk.flow, [0.0, -1.0, 40.0, 0.0]);
        desk.flow = [0.0, -1.0, 41.0].into();
        keep(&mut desk, &short, Some("new"));
        assert_eq!(desk.flow, [0.0, -1.0, 41.0]);
        desk.flow = [0.0].into();
        for _ in 0..600 {
            keep(&mut desk, &answer, Some("new"));
        }
        assert_eq!((desk.calls.len(), desk.flow.len()), (CALLS, SAMPLES));
    }

    #[test]
    fn the_usual_speed_follows_the_requests() {
        let mut measured = Measured { speed: 500.0, decision: 90.0, ..Measured::default() };
        let answer = |speed| Call { speed, took: 200, ..Call::default() };
        learn(&mut measured, Role::Inference, &answer(100.0));
        assert_eq!((measured.speed, measured.decision, measured.requests), (100.0, 90.0, 1));
        learn(&mut measured, Role::Inference, &answer(60.0));
        assert_eq!(measured.speed, 80.0);
        for _ in 0..100 {
            learn(&mut measured, Role::Inference, &answer(40.0));
        }
        assert!((measured.speed - 40.0).abs() < 0.1, "{measured:?}");
        learn(&mut measured, Role::System1, &answer(0.0));
        assert!((80.0..210.0).contains(&measured.decision));
    }

    #[test]
    fn the_chart_follows_the_work() {
        let (start, mut meter, mut desk) = (Instant::now(), Meter::default(), Desk::default());
        let mut beat = |desk: &mut Desk, count: u64, tokens: u64| {
            let speed = meter.speed(desk, tokens, start + Duration::from_millis(count * 250));
            desk.flow.extend(speed);
            speed
        };
        assert_eq!(beat(&mut desk, 0, 0), None);
        // The model reads, then writes 100 tokens each second, then stops.
        desk.running.push(Call { started: true, ..Call::default() });
        assert_eq!(beat(&mut desk, 1, 0), Some(-1.0));
        desk.running[0].first = Some(5);
        assert_eq!([2, 3, 4].map(|count| beat(&mut desk, count, (count - 2) * 25)), [None, Some(100.0), Some(100.0)]);
        // The speed is the one of the last second.
        let faster = [5, 6, 7, 8].map(|count| beat(&mut desk, count, 50 + (count - 4) * 50).unwrap());
        assert_eq!(faster, [133.3, 150.0, 175.0, 200.0]);
        desk.running.clear();
        assert_eq!([9, 10].map(|count| beat(&mut desk, count, 250)), [Some(0.0), None]);
        // The next answer does not start with the marks of the one before.
        desk.running.push(Call { started: true, first: Some(1), ..Call::default() });
        assert_eq!([11, 12].map(|count| beat(&mut desk, count, 250 + (count - 11) * 10)), [None, Some(40.0)]);
    }

    #[test]
    fn the_log_has_one_line_for_each_call() {
        let text = |call: &Call| line(call).split_once(' ').unwrap().1.to_string();
        let stream = call(1500, &[1510, 1560], json!({"prompt_tokens": 9}), 3500);
        let answer = "call answered, waited 1.5 s, took 2.0 s, read 9 tokens, wrote 2 tokens at 20.0 tokens/s";
        assert_eq!(text(&stream), answer);
        assert_eq!(text(&call(0, &[10], Value::Null, 20)), "call answered, took 20 ms, wrote 1 tokens");
        let failed = Call { end: End::Failed("no memory".into()), took: 5, ..Call::default() };
        assert_eq!(text(&failed), "call failed: no memory, took 5 ms");
    }
}
