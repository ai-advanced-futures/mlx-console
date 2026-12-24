//! The life of a model program: start, load, warm up, work, stop.

use super::Server;
use super::front::Events;
use crate::engine::{Engine, free_port};
use crate::library::Local;
use crate::proto::{Role, Status, short_name};
use crate::runtime::{self, Launch};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::future::pending;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, sleep};

/// What a role must do now. A new wish stops the model program that runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wish {
    pub model: Option<String>,
    pub on: bool,
    /// The files of the model.
    pub local: Option<Local>,
    /// The version of the model that the settings name.
    pub revision: Option<String>,
    pub launch: Launch,
    /// A new number starts the model again.
    pub turn: u64,
    /// The server ends, so no other wish follows.
    pub is_last: bool,
}

impl Wish {
    /// True if a model program must run.
    fn runs(&self) -> bool {
        self.on && self.model.is_some()
    }

    /// True if this wish needs another start than `old`. New files of the same model wait for the next start.
    pub fn differs(&self, old: &Wish) -> bool {
        let had_files = old.local.is_some() || self.local.is_none();
        !had_files || *self != Wish { local: self.local.clone(), ..old.clone() }
    }
}

/// Where the requests go.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// No model is chosen.
    Empty,
    /// The model is stopped or has a problem.
    Off,
    /// The model starts. A request can wait for it.
    Starting,
    Ready(Ready),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ready {
    /// `http://127.0.0.1:port`
    pub address: String,
    pub model: String,
    /// The program is the built-in one, not a `command` from the settings.
    pub built_in: bool,
}

/// A model that stops by itself starts again, but not more than this in `CRASH_TIME`.
const CRASHES: usize = 3;
const CRASH_TIME: Duration = Duration::from_secs(600);
/// A model that takes no more memory in this time does not start.
const LOAD_TIME: Duration = Duration::from_secs(300);

pub async fn run(server: Arc<Server>, role: Role) {
    let mut wishes = server.worker(role).wish.subscribe();
    let mut crashes: Vec<Instant> = Vec::new();
    loop {
        let wish = wishes.borrow_and_update().clone();
        let mut life = Life { server: &server, role, engine: None, was_ready: false };
        if wish.is_last {
            return life.show(if wish.model.is_some() { Status::Stopped } else { Status::Empty });
        }
        let problem = tokio::select! {
            problem = life.live(&wish) => Some(problem),
            _ = wishes.changed() => None,
        };
        crashes.retain(|crash| crash.elapsed() < CRASH_TIME);
        let starts_again = match &problem {
            Some(_) => life.was_ready && crashes.len() < CRASHES,
            None => wishes.borrow().runs(),
        };
        // The requests that come now wait for the next start.
        life.aim(if starts_again { Target::Starting } else { Target::Off });
        if let Some(engine) = life.engine.take() {
            if problem.is_none() {
                life.show(Status::Stopping);
            }
            engine.stop().await;
        }
        let Some(problem) = problem else { continue };
        server.worker(role).log.add(&format!("{} stopped: {problem}", role.title()));
        if starts_again {
            crashes.push(Instant::now());
            continue;
        }
        life.show(Status::Failed(problem));
        let _ = wishes.changed().await;
        crashes.clear();
    }
}

struct Life<'a> {
    server: &'a Arc<Server>,
    role: Role,
    engine: Option<Engine>,
    was_ready: bool,
}

impl Life<'_> {
    /// Does what the wish says. Ends only with a problem.
    async fn live(&mut self, wish: &Wish) -> String {
        let status = match &wish.model {
            None => Status::Empty,
            Some(_) if !wish.on => Status::Stopped,
            Some(model) => match self.work(model, wish).await {
                Ok(problem) => return problem,
                Err(problem) => return format!("{problem:#}"),
            },
        };
        self.show(status);
        pending().await
    }

    async fn work(&mut self, id: &str, wish: &Wish) -> Result<String> {
        self.show(Status::Preparing);
        let is_here = |model: &&Local| model.path.exists();
        let model = wish.local.as_ref().filter(is_here).with_context(|| match &wish.revision {
            Some(revision) => format!("{}, revision {revision}, is not on this Mac", short_name(id)),
            None => format!("{} is not on this Mac", short_name(id)),
        })?;
        if model.role != self.role {
            bail!("{} is a model for {}", short_name(id), model.role.title());
        }
        let log = &self.server.worker(self.role).log;
        let port = free_port(self.server.config().role(self.role).ports.first().copied().unwrap_or(0))?;
        let start = log.count();
        let command = runtime::command(self.role, model, &wish.launch, port, log).await?;
        self.show(Status::Loading(0.0));
        let engine = self.engine.insert(Engine::start(&command, log)?);

        let ready = Ready {
            address: format!("http://127.0.0.1:{port}"),
            model: id.into(),
            built_in: wish.launch.command.is_none(),
        };
        if let Err(problem) = load(self.server, self.role, engine, model.size, &ready).await {
            // The program itself knows the reason best.
            sleep(Duration::from_millis(100)).await;
            return Ok(log.last_error(start).unwrap_or(format!("{problem:#}")));
        }
        self.was_ready = true;
        self.aim(Target::Ready(ready.clone()));
        self.server.board.change(|state| state.desk_mut(self.role).status = Status::Ready);

        let engine = self.engine.as_mut().context("no model program")?;
        let mut most = 0;
        loop {
            tokio::select! {
                end = engine.end() => return Ok(log.last_error(start).unwrap_or(end)),
                () = self.server.worker(self.role).doubt.notified() => {
                    if health(self.server, &ready).await == Health::Dead {
                        return Ok(log.last_error(start).unwrap_or(DEAD.into()));
                    }
                    continue;
                }
                () = sleep(Duration::from_secs(1)) => {}
            }
            let memory = engine.memory();
            self.server.board.change(|state| state.desk_mut(self.role).memory = memory);
            // The first requests make the memory grow. Small changes after that do not count.
            if memory > most + most / 50 {
                most = memory;
                self.server.measure(id, |measured| measured.memory = most);
            }
        }
    }

    fn aim(&self, target: Target) {
        self.server.worker(self.role).target.send_replace(target);
    }

    fn show(&self, status: Status) {
        match &status {
            Status::Empty => self.aim(Target::Empty),
            Status::Preparing | Status::Loading(_) => self.aim(Target::Starting),
            Status::Stopped | Status::Failed(_) => self.aim(Target::Off),
            Status::Stopping | Status::Ready => {}
        }
        self.server.board.change(|state| {
            let desk = state.desk_mut(self.role);
            if !status.is_on() && status != Status::Stopping {
                desk.memory = 0;
            }
            desk.status = status;
        });
    }
}

/// Waits until the model can answer, and shows how much of it is in memory.
async fn load(server: &Arc<Server>, role: Role, engine: &mut Engine, size: u64, ready: &Ready) -> Result<()> {
    let warm_up = warm_up(server, role, ready);
    tokio::pin!(warm_up);
    let mut most = 0;
    let mut grown = Instant::now();
    loop {
        tokio::select! {
            result = &mut warm_up => return result,
            end = engine.end() => bail!(end),
            () = sleep(Duration::from_millis(100)) => {}
        }
        let memory = engine.memory();
        if memory > most + most / 100 {
            (most, grown) = (memory, Instant::now());
        } else if grown.elapsed() > LOAD_TIME {
            bail!("the model did not start in 5 minutes");
        }
        let share = (memory as f64 / size.max(1) as f64).min(0.99) as f32;
        server.board.change(|state| {
            let desk = state.desk_mut(role);
            desk.memory = memory;
            desk.status = Status::Loading(share);
        });
    }
}

/// Asks the model for a first answer and measures how fast it is.
async fn warm_up(server: &Arc<Server>, role: Role, ready: &Ready) -> Result<()> {
    let Ready { address, model, built_in } = ready;
    loop {
        match health(server, ready).await {
            Health::Good => break,
            Health::Dead => bail!(DEAD),
            Health::Unknown => sleep(Duration::from_millis(100)).await,
        }
    }
    if !built_in {
        // The program of a user can have other requests.
        return Ok(());
    }
    match role {
        Role::System1 => {
            let question = json!({"type": "noul", "instructions": "Is this a test?"});
            let ask = json!({"state": "This is a test.", "questions": {"test": question}}).to_string();
            let mut took = Duration::ZERO;
            // The first answer takes longer, because the program prepares the GPU. The second one counts.
            for _ in 0..2 {
                let start = Instant::now();
                post(server, address, "/v1/systemone", ask.clone()).await?.bytes().await?;
                took = start.elapsed();
            }
            server.measure(model, |measured| {
                if measured.requests == 0 {
                    measured.decision = took.as_secs_f32() * 1000.0;
                }
            });
        }
        Role::Inference => {
            let ask = json!({"model": "default_model", "prompt": "1, 2, 3, 4, 5,", "max_tokens": 40, "stream": true});
            let mut answer = post(server, address, "/v1/completions", ask.to_string()).await?;
            let mut events = Events::default();
            let mut times: Vec<Instant> = Vec::new();
            while let Some(bytes) = answer.chunk().await? {
                times.extend(events.split(&bytes).iter().filter(|event| event.is_token()).map(|_| Instant::now()));
                // A slow model does not have to write all of the text.
                if times.len() > 2 && times[0].elapsed() > Duration::from_secs(2) {
                    break;
                }
            }
            // The first tokens take longer, because the program prepares the GPU.
            let skip = 8.min(times.len() / 2);
            if let [first, .., last] = times[skip..] {
                let speed = (times.len() - skip - 1) as f32 / (last - first).as_secs_f32();
                server.measure(model, |measured| {
                    if measured.requests == 0 {
                        measured.speed = speed;
                    }
                });
            }
        }
    }
    Ok(())
}

#[derive(PartialEq)]
enum Health {
    Good,
    Unknown,
    /// The program runs, but it cannot answer until it starts again.
    Dead,
}

const DEAD: &str = "the model program cannot answer until it starts again";

async fn health(server: &Server, ready: &Ready) -> Health {
    let ask = server.http.get(format!("{}/health", ready.address)).timeout(Duration::from_secs(5));
    match ask.send().await.map(|answer| answer.status().as_u16()) {
        // A program without this page is good, too.
        Ok(200..300 | 404) => Health::Good,
        // mlx_lm.server says this only when the part that writes text ended with an error.
        Ok(503) if ready.built_in => Health::Dead,
        _ => Health::Unknown,
    }
}

async fn post(server: &Server, address: &str, path: &str, body: String) -> Result<reqwest::Response> {
    let ask = server.http.post(format!("{address}{path}")).header("content-type", "application/json").body(body);
    let answer = ask.send().await?;
    let status = answer.status();
    if status.is_success() {
        return Ok(answer);
    }
    let body: Value = serde_json::from_slice(&answer.bytes().await?).unwrap_or_default();
    bail!("the model does not answer: {}", super::front::reason(&body).unwrap_or(status.to_string()))
}
