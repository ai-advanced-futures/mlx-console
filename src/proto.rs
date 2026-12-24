//! The messages between the server and the screen. Each message is one line of JSON.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Answers typed questions: `POST /v1/systemone`.
    System1,
    /// Writes text: `POST /v1/chat/completions`.
    Inference,
}

impl Role {
    pub const ALL: [Role; 2] = [Role::System1, Role::Inference];

    /// The name in the settings, in the log file names, and in the commands.
    pub fn key(self) -> &'static str {
        match self {
            Role::System1 => "system1",
            Role::Inference => "inference",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Role::System1 => "System 1",
            Role::Inference => "Inference",
        }
    }

    pub fn other(self) -> Role {
        match self {
            Role::System1 => Role::Inference,
            Role::Inference => Role::System1,
        }
    }
}

/// From the screen to the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    /// Use this model from now on. `None` clears the choice.
    Choose {
        role: Role,
        model: Option<String>,
    },
    /// Download this model, then use it.
    Download {
        role: Role,
        model: String,
    },
    StopDownload {
        model: String,
    },
    /// Remove a stopped download and its files.
    ForgetDownload {
        model: String,
    },
    Start {
        role: Role,
    },
    Stop {
        role: Role,
    },
    Restart {
        role: Role,
    },
    /// Look for models on Hugging Face.
    Search {
        role: Role,
        text: String,
    },
    /// Send the log of this role from now on. `None` stops that.
    Log {
        role: Option<Role>,
    },
    /// Look again for models on this Mac.
    Rescan,
    /// Stop the models and the server.
    Shutdown,
}

/// From the server to the screen.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    State(Box<State>),
    Found { role: Role, text: String, models: Vec<Found>, problem: Option<String> },
    Log { role: Role, fresh: bool, lines: Vec<String> },
}

/// All that the screen shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub version: String,
    pub machine: Machine,
    pub system1: Desk,
    pub inference: Desk,
    pub models: Vec<Model>,
    /// Models on this Mac that the list leaves out, each with the reason.
    pub left_out: Vec<String>,
    pub downloads: Vec<Download>,
    /// A problem in `config.toml`.
    pub problem: Option<String>,
}

impl State {
    pub fn desk(&self, role: Role) -> &Desk {
        match role {
            Role::System1 => &self.system1,
            Role::Inference => &self.inference,
        }
    }

    pub fn desk_mut(&mut self, role: Role) -> &mut Desk {
        match role {
            Role::System1 => &mut self.system1,
            Role::Inference => &mut self.inference,
        }
    }

    pub fn model(&self, id: &str) -> Option<&Model> {
        self.models.iter().find(|model| model.id == id)
    }
}

/// Memory is in bytes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub chip: String,
    pub memory: u64,
    /// The memory that all other programs use.
    pub others: u64,
    /// The memory that all models together can use.
    pub limit: u64,
    /// Memory that stays free for other apps.
    pub keep_free: u64,
    /// The share of time that the GPU works, from 0 to 1.
    pub gpu: f32,
    /// The GPU temperature in °C.
    pub heat: Option<f32>,
}

/// One role, its model, and its work.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Desk {
    pub model: Option<String>,
    /// The model that starts when its download ends.
    pub next: Option<String>,
    pub status: Status,
    /// The memory that the model program uses now.
    pub memory: u64,
    pub addresses: Vec<String>,
    /// The address for your other devices, from `tailscale serve`.
    pub remote: Option<String>,
    /// The ports that another program uses, each with that program.
    pub blocked: BTreeMap<u16, String>,
    /// Tokens each second at this moment.
    pub speed: f32,
    /// The speed 4 times each second, while the model works. -1 is a moment without text, such as
    /// when the model reads the prompt. 0 ends the work.
    pub flow: VecDeque<f32>,
    pub running: Vec<Call>,
    /// The finished calls of this model, the newest last.
    pub calls: VecDeque<Call>,
}

impl Desk {
    /// The program that uses the port of this address in place of the model.
    pub fn blocker(&self, address: &str) -> Option<(u16, &str)> {
        let port = address.rsplit(':').next()?.parse().ok()?;
        self.blocked.get(&port).map(|program| (port, program.as_str()))
    }

    /// The addresses that give this model.
    pub fn open_addresses(&self) -> impl Iterator<Item = &String> {
        self.addresses.iter().filter(|address| self.blocker(address).is_none())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Empty,
    Stopped,
    /// The Python packages install.
    Preparing,
    /// The share of the model in memory, from 0 to 1.
    Loading(f32),
    Ready,
    Stopping,
    Failed(String),
}

impl Status {
    /// True while a model program runs or starts.
    pub fn is_on(&self) -> bool {
        matches!(self, Status::Preparing | Status::Loading(_) | Status::Ready)
    }
}

/// One request to a model. Times are in milliseconds.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: u64,
    /// The start, in Unix time.
    pub at: u64,
    /// The time in the line before the model started.
    pub wait: u64,
    /// The model works on this call. Before that, the call is in the line.
    pub started: bool,
    /// The time until the first token.
    pub first: Option<u64>,
    /// The time of the work. For a running call: until now.
    pub took: u64,
    /// The number of questions for a decision.
    pub questions: usize,
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// How much of the prompt the model read, from 0 to 1. A short prompt does not tell it.
    pub reading: Option<f32>,
    /// Tokens each second.
    pub speed: f32,
    pub end: End,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    #[default]
    Open,
    Done,
    /// The client closed the connection.
    Left,
    Failed(String),
}

/// A model on this Mac.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub role: Role,
    /// The size of the weights.
    pub size: u64,
    /// The model folder contains the program that runs it.
    pub own_program: bool,
    pub measured: Measured,
}

/// What this Mac measured for a model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Measured {
    pub memory: u64,
    /// Tokens each second.
    pub speed: f32,
    /// Milliseconds for one decision.
    pub decision: f32,
    /// The number of requests in the two values above. Without requests, they are from the start of the model.
    pub requests: u32,
}

impl Model {
    /// The memory that the model needs: measured, or the size of its weights.
    pub fn needs(&self) -> u64 {
        self.measured.memory.max(self.size)
    }
}

/// A model on Hugging Face.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub id: String,
    pub role: Role,
    /// The size of the weights.
    pub size: u64,
    pub downloads: u64,
    pub own_program: bool,
    /// The owner asks for a login and a consent.
    pub gated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Download {
    pub model: String,
    pub role: Role,
    /// The size of the weights.
    pub size: u64,
    pub own_program: bool,
    pub total: u64,
    pub done: u64,
    /// Bytes each second.
    pub rate: f64,
    pub stopped: bool,
    pub problem: Option<String>,
}

impl Download {
    /// A download that starts now.
    pub fn new(model: &str, role: Role) -> Download {
        Download {
            model: model.into(),
            role,
            size: 0,
            own_program: false,
            total: 0,
            done: 0,
            rate: 0.0,
            stopped: false,
            problem: None,
        }
    }

    /// How much is here, from 0 to 1.
    pub fn share(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.done as f32 / self.total as f32).min(1.0) }
    }

    /// The same in percent. Only a complete download has 100.
    pub fn percent(&self) -> u8 {
        let percent = (self.share() * 100.0).round() as u8;
        if self.done < self.total { percent.min(99) } else { percent }
    }
}

/// A message as one line of JSON.
pub fn line(message: &impl Serialize) -> Vec<u8> {
    let mut line = serde_json::to_vec(message).unwrap_or_default();
    line.push(b'\n');
    line
}

/// The Unix time in milliseconds.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// The last part of a model name, without the owner or the folder.
pub fn short_name(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}
