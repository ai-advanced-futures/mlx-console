//! States of the server for pictures and tests. The numbers are from a real Mac.

use super::proto::{Call, Desk, Download, End, Found, Machine, Measured, Model, Role, State, Status, now};

const GB: f64 = 1e9;
const CLEF: &str = "mlx-community/clef-8bit";
const FLASH: &str = "mlx-community/clef-flash-8bit";
const QWEN: &str = "mlx-community/Qwen3.6-35B-A3B-8bit";

/// Numbers that look random. The same start gives the same ones.
pub struct Dice(pub u64);

impl Dice {
    /// The start for a random test. `SEED=7 cargo test random` does other things than `cargo test`.
    pub fn new() -> Dice {
        Dice(std::env::var("SEED").map_or(1, |seed| seed.parse().unwrap()))
    }

    /// A number below `count`.
    pub fn roll(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % count
    }
}

fn gb(size: f64) -> u64 {
    (size * GB) as u64
}

fn model(id: &str, role: Role, size: f64, memory: f64, speed: f32, decision: f32) -> Model {
    let measured = Measured { memory: gb(memory), speed, decision, requests: 12 };
    Model { id: id.into(), role, size: gb(size), own_program: role == Role::System1, measured }
}

/// The first start: no model runs.
pub fn empty() -> State {
    State {
        version: env!("CARGO_PKG_VERSION").into(),
        machine: Machine {
            chip: "M4 Max".into(),
            memory: 137_438_953_472,
            others: gb(46.0),
            limit: 115_448_725_504,
            keep_free: gb(8.0),
            gpu: 0.03,
            heat: Some(41.0),
        },
        system1: Desk {
            addresses: vec!["http://127.0.0.1:8001".into(), "http://127.0.0.1:8002".into()],
            ..Desk::default()
        },
        inference: Desk { addresses: vec!["http://127.0.0.1:8003".into()], ..Desk::default() },
        models: vec![
            model(CLEF, Role::System1, 29.8, 30.9, 0.0, 663.0),
            model(FLASH, Role::System1, 10.7, 11.7, 0.0, 190.0),
            model(QWEN, Role::Inference, 37.7, 37.9, 71.2, 0.0),
            model("mlx-community/Qwen3-0.6B-4bit", Role::Inference, 0.34, 0.0, 0.0, 0.0),
            model("mlx-community/Qwen4-235B-A22B-4bit", Role::Inference, 132.0, 0.0, 0.0, 0.0),
        ],
        left_out: vec!["convaiinnovations/laya: no config.json".into()],
        ..State::default()
    }
}

/// Both models run and wait for work.
pub fn ready() -> State {
    let mut state = empty();
    state.system1.model = Some(CLEF.into());
    state.system1.status = Status::Ready;
    state.system1.memory = gb(30.9);
    state.system1.remote = Some("https://mac-studio.tail1234.ts.net:8443".into());
    state.inference.model = Some(QWEN.into());
    state.inference.status = Status::Ready;
    state.inference.memory = gb(37.9);
    state
}

/// Both models work, and there is a history.
pub fn busy() -> State {
    let mut state = ready();
    let now = now();
    state.machine.gpu = 0.86;
    state.machine.heat = Some(63.0);
    let mut dice = Dice(11);
    let mut random = |limit| dice.roll(limit) as u64;
    for number in 0..90 {
        let questions = 1 + random(6) as usize;
        let tokens_in = 120 + random(500) + if random(9) == 0 { 2500 } else { 0 };
        let wait = if random(4) == 0 { random(700) } else { 0 };
        let end = match number {
            61 => End::Left,
            77 => End::Failed("at least one question is required".into()),
            _ => End::Done,
        };
        state.system1.calls.push_back(Call {
            id: number,
            at: now - (90 - number) * 47_000,
            wait,
            took: 240 + tokens_in * 4 / 3 + random(60),
            questions,
            tokens_in,
            end,
            ..Call::default()
        });
    }
    state.system1.running = vec![
        Call { id: 200, at: now - 400, started: true, questions: 3, ..Call::default() },
        Call { id: 201, at: now - 150, questions: 1, ..Call::default() },
    ];
    for number in 0..14 {
        let tokens_out = 60 + random(900);
        let speed = 69.0 + random(40) as f32 / 10.0;
        let first = 180 + random(1600);
        let beats = tokens_out * 4 / 70;
        state.inference.flow.extend((0..first / 250).map(|_| -1.0));
        state.inference.flow.extend((0..beats).map(|_| speed - 1.5 + random(30) as f32 / 10.0));
        state.inference.flow.push_back(0.0);
        state.inference.calls.push_back(Call {
            id: 100 + number,
            at: now - (14 - number) * 95_000,
            first: Some(first),
            took: first + tokens_out * 1000 / 71,
            tokens_in: 300 + random(9000),
            tokens_out,
            speed,
            end: End::Done,
            ..Call::default()
        });
    }
    state.inference.flow.extend((0..30).map(|_| 69.5 + random(30) as f32 / 10.0));
    state.inference.speed = 71.3;
    state.inference.running =
        vec![Call { id: 300, at: now - 8000, started: true, first: Some(420), tokens_out: 538, ..Call::default() }];
    while state.inference.flow.len() > 480 {
        state.inference.flow.pop_front();
    }
    state
}

/// A model loads, and another one downloads.
pub fn loading() -> State {
    let mut state = empty();
    state.system1.model = Some(CLEF.into());
    state.system1.status = Status::Loading(0.43);
    state.system1.memory = gb(12.8);
    state.inference.next = Some("mlx-community/Qwen3.8-27B-4bit".into());
    state.downloads = vec![Download {
        size: gb(16.1),
        total: gb(16.12),
        done: gb(7.4),
        rate: 84e6,
        ..Download::new("mlx-community/Qwen3.8-27B-4bit", Role::Inference)
    }];
    state
}

/// The download has a problem.
pub fn failed() -> State {
    let mut state = loading();
    state.downloads[0].stopped = true;
    state.downloads[0].problem = Some("the download needs 8.7 GB, but the disk has only 3.1 GB free".into());
    state
}

/// One model has a problem, the other one is stopped, and a port is in use.
pub fn trouble() -> State {
    let mut state = ready();
    (state.system1.memory, state.inference.memory) = (0, 0);
    state.system1.status = Status::Failed("ValueError: Model type clef9 not supported.".into());
    state.system1.remote = None;
    state.inference.status = Status::Stopped;
    state.inference.blocked.insert(8003, "Python uses it (process 4242)".into());
    let problem = "config.toml, line 12: prots is not a setting. You can use: model, host, ports, args, command.";
    state.problem = Some(format!("{problem} The last correct settings stay in use."));
    state
}

pub fn found(role: Role) -> Vec<Found> {
    let one = |id: &str, size: f64, downloads: u64, gated: bool| Found {
        id: id.into(),
        role,
        size: gb(size),
        downloads,
        own_program: role == Role::System1 && id.contains("clef"),
        gated,
    };
    match role {
        Role::System1 => vec![
            one("mlx-community/clef-2-4bit", 21.4, 18_204, false),
            one("LiquidAI/d1-3B", 3.4, 12_930, false),
            one("mlx-community/clef-flash-4bit", 5.9, 9_120, false),
            one("nativ-community/laya", 2.1, 4_077, false),
        ],
        Role::Inference => vec![
            one("mlx-community/Qwen3.8-27B-4bit", 16.1, 412_233, false),
            one("lmstudio-community/Qwen4-35B-A3B-MLX-4bit", 32.1, 301_118, false),
            one("mlx-community/gemma-4-31b-it-4bit", 18.4, 154_310, true),
            one("mlx-community/gpt-oss-120b-MXFP4-Q8", 63.4, 98_204, false),
            one("mlx-community/GLM-5-4bit", 418.0, 40_811, false),
        ],
    }
}

pub fn log() -> Vec<String> {
    let text = "Inference starts: python -m mlx_lm.server --model Qwen3.6-35B-A3B-8bit --port 52114 --max-tokens 16384
2026-12-23 17:58:12,302 - INFO - Starting httpd at 127.0.0.1 on port 52114...
UserWarning: mlx_lm.server is not recommended for production as it only implements basic security checks.
127.0.0.1 - - [23/Dec/2026 17:58:29] \"POST /v1/completions HTTP/1.1\" 200 -
17:59:01 call answered, took 1.4 s, read 5812 tokens, wrote 81 tokens at 71.4 tokens/s
2026-12-23 18:00:22,107 - INFO - Prompt processing progress: 4096/9267
18:00:36 call answered, took 13.7 s, read 9268 tokens, wrote 877 tokens at 71.7 tokens/s
Traceback (most recent call last):
  File \"/opt/runtime/mlx_lm/server.py\", line 1204, in do_POST
    self.handle_completion(request)
ValueError: the prompt is longer than the context of the model
18:01:44 call failed: the prompt is longer than the context of the model, took 12 ms";
    (0..3).flat_map(|_| text.lines().map(str::to_string)).collect()
}

/// A scene by its name.
pub fn scene(name: &str) -> State {
    match name {
        "empty" => empty(),
        "ready" => ready(),
        "busy" => busy(),
        "loading" => loading(),
        "failed" => failed(),
        "trouble" => trouble(),
        _ => panic!("no scene {name}"),
    }
}
