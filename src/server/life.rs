//! The life of a model program: start, load, warm up, work, stop.

use super::Server;
use super::stream::Events;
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

/// The times when the model program stopped by itself, since the last order of a person.
#[derive(Default)]
struct Crashes(Vec<Instant>);

impl Crashes {
    /// Adds one, and tells if the program can start again.
    fn add(&mut self, now: Instant) -> bool {
        self.0.retain(|crash| now - *crash < CRASH_TIME);
        self.0.push(now);
        self.0.len() <= CRASHES
    }
}

pub async fn run(server: Arc<Server>, role: Role) {
    let mut wishes = server.worker(role).wish.subscribe();
    let mut crashes = Crashes::default();
    loop {
        let wish = wishes.borrow_and_update().clone();
        let mut life = Life { server: &server, role, wish: &wish, engine: None, was_ready: false };
        if wish.is_last {
            return life.show(if wish.model.is_some() { Status::Stopped } else { Status::Empty });
        }
        let problem = tokio::select! {
            problem = life.live() => Some(problem),
            _ = wishes.changed() => None,
        };
        // The requests that come now wait for the next start, or for the reason of the problem.
        let can_wait = problem.is_some() || wishes.borrow().runs();
        let mut said = None;
        if let Some(engine) = life.engine.take() {
            life.show(Status::Stopping);
            life.aim(if can_wait { Target::Starting } else { Target::Off });
            said = engine.stop().await;
        }
        if let Some(problem) = problem {
            // The program itself knows the reason best.
            let problem = said.unwrap_or(problem);
            server.worker(role).log.add(&format!("{} stopped: {problem}", role.title()));
            if life.was_ready && crashes.add(Instant::now()) {
                continue;
            }
            life.show(Status::Failed(problem));
            let _ = wishes.changed().await;
        }
        crashes = Crashes::default();
    }
}

struct Life<'a> {
    server: &'a Arc<Server>,
    role: Role,
    wish: &'a Wish,
    engine: Option<Engine>,
    was_ready: bool,
}

impl Life<'_> {
    /// Does what the wish says. Ends only with a problem.
    async fn live(&mut self) -> String {
        let status = match &self.wish.model {
            None => Status::Empty,
            Some(_) if !self.wish.on => Status::Stopped,
            Some(model) => match self.work(model).await {
                Ok(problem) => return problem,
                Err(problem) => return format!("{problem:#}"),
            },
        };
        self.show(status);
        pending().await
    }

    async fn work(&mut self, id: &str) -> Result<String> {
        self.show(Status::Preparing);
        let wish = self.wish;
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
        let command = runtime::command(self.role, model, &wish.launch, port, log).await?;
        self.show(Status::Loading(0.0));
        let engine = self.engine.insert(Engine::start(&command, log)?);

        let ready = Ready {
            address: format!("http://127.0.0.1:{port}"),
            model: id.into(),
            built_in: wish.launch.command.is_none(),
        };
        load(self.server, self.role, engine, model.size, &ready).await?;
        self.was_ready = true;
        self.aim(Target::Ready(ready.clone()));
        self.server.board.show(self.role, Some(id), |desk| desk.status = Status::Ready);

        let engine = self.engine.as_mut().context("no model program")?;
        let mut most = 0;
        loop {
            tokio::select! {
                end = engine.end() => return Ok(end),
                () = self.server.worker(self.role).doubt.notified() => {
                    if health(self.server, &ready).await == Health::Dead {
                        return Ok(DEAD.into());
                    }
                    continue;
                }
                () = sleep(Duration::from_secs(1)) => {}
            }
            let memory = engine.memory();
            self.server.board.show(self.role, Some(id), |desk| desk.memory = memory);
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
        self.server.board.show(self.role, self.wish.model.as_deref(), |desk| {
            match &status {
                Status::Empty => self.aim(Target::Empty),
                Status::Preparing | Status::Loading(_) => self.aim(Target::Starting),
                Status::Stopped | Status::Failed(_) => self.aim(Target::Off),
                Status::Stopping | Status::Ready => {}
            }
            if status != Status::Stopping {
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
        server.board.show(role, Some(&ready.model), |desk| {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_starts_again_three_times_in_ten_minutes() {
        let start = Instant::now();
        let mut crashes = Crashes::default();
        let mut add = |minutes: u64| crashes.add(start + Duration::from_secs(minutes * 60));
        assert_eq!([0, 4, 8, 9].map(&mut add), [true, true, true, false]);
        // The two crashes at the start are too old to count.
        assert_eq!([15, 15].map(&mut add), [true, false]);
    }

    #[test]
    fn only_a_wish_that_changes_something_starts_a_model_again() {
        let local = |folder: &str| {
            Some(Local { id: "org/a".into(), role: Role::Inference, path: folder.into(), size: 1, own_program: false })
        };
        let old = Wish { model: Some("org/a".into()), on: true, local: local("1"), ..Wish::default() };
        assert!(!old.differs(&old));
        assert!(!Wish { local: local("2"), ..old.clone() }.differs(&old), "a new version waits for the next start");
        assert!(!Wish { local: None, ..old.clone() }.differs(&old), "the folder is away for a moment");
        assert!(old.differs(&Wish { local: None, ..old.clone() }), "the files are here now");
        let args = Launch { args: vec!["--more".into()], ..Launch::default() };
        let changes = [
            Wish { model: Some("org/b".into()), ..old.clone() },
            Wish { on: false, ..old.clone() },
            Wish { turn: 1, ..old.clone() },
            Wish { launch: args, ..old.clone() },
            Wish { revision: Some("v1".into()), ..old.clone() },
            Wish { is_last: true, ..old.clone() },
        ];
        assert!(changes.iter().all(|new| new.differs(&old)));
    }
}
