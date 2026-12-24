//! The background server: it owns the models, the ports, and all that the screen shows.

mod calls;
mod control;
mod front;
mod life;
mod stream;

use crate::config::{self, Config};
use crate::download::Downloads;
use crate::hub::Hub;
use crate::library::Library;
use crate::log::Log;
use crate::proto::{Desk, Machine, Measured, Model, Order, Role, State, Status};
use crate::runtime::Launch;
use crate::{machine, paths, say, warn};
use anyhow::{Context, Result, bail};
use life::{Target, Wish};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::net::IpAddr;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{Notify, Semaphore, watch};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{MissedTickBehavior, interval, timeout};

pub struct Server {
    pub board: Board,
    workers: [Worker; 2],
    /// The settings in use, and the problem in the file if it has one.
    settings: Mutex<(Config, Option<String>)>,
    /// One change of the settings at a time, because each one starts from the one before.
    turn: Mutex<()>,
    library: Mutex<Library>,
    measured: Mutex<BTreeMap<String, Measured>>,
    /// The values above are not in their file yet.
    has_new_values: AtomicBool,
    ports: Mutex<BTreeMap<(Role, IpAddr, u16), AbortHandle>>,
    /// The tasks that run the model programs.
    lives: Mutex<Vec<JoinHandle<()>>>,
    pub downloads: Downloads,
    hub: Arc<Hub>,
    /// For the model programs on this Mac.
    http: reqwest::Client,
    end: Notify,
}

/// The parts of one role that its tasks share.
struct Worker {
    wish: watch::Sender<Wish>,
    target: watch::Sender<Target>,
    log: Arc<Log>,
    /// One decision at a time. The first call in the line is the first one served.
    turn: Arc<Semaphore>,
    /// All tokens that the model wrote.
    tokens: AtomicU64,
    /// A call failed, so possibly the model program cannot answer.
    doubt: Notify,
}

/// All that the screens show. A change wakes the screens.
pub struct Board {
    state: Mutex<State>,
    changes: watch::Sender<()>,
    /// The thread that measures the Mac.
    watcher: OnceLock<Thread>,
}

impl Board {
    pub fn change<T>(&self, edit: impl FnOnce(&mut State) -> T) -> T {
        let result = self.note(edit);
        self.changes.send_replace(());
        result
    }

    /// A change that does not wake the screens. They see it with the next change.
    fn note<T>(&self, edit: impl FnOnce(&mut State) -> T) -> T {
        edit(&mut self.state.lock().unwrap())
    }

    pub fn read<T>(&self, look: impl FnOnce(&State) -> T) -> T {
        look(&self.state.lock().unwrap())
    }

    /// The changes for one more screen. This also gets new values of the Mac.
    fn watch(&self) -> watch::Receiver<()> {
        let changes = self.changes.subscribe();
        self.watcher.get().inspect(|watcher| watcher.unpark());
        changes
    }

    fn is_watched(&self) -> bool {
        self.changes.receiver_count() > 0
    }

    /// A change by the task that runs `model`. If the screens show another model already, it has nothing to say.
    fn show(&self, role: Role, model: Option<&str>, edit: impl FnOnce(&mut Desk)) {
        self.change(|state| Some(state.desk_mut(role)).filter(|desk| desk.model.as_deref() == model).map(edit));
    }
}

/// The screens show this model from now on.
fn change_model(desk: &mut Desk, model: Option<String>) {
    // This choice is newer than the one that waits for its download.
    desk.next = None;
    desk.model = model;
    // The model before makes room for this one.
    desk.status = Status::Stopping;
    // The calls in the line wait for this model. All others belong to the one before.
    desk.running.retain(|call| !call.started);
    desk.calls.clear();
    desk.flow.clear();
    desk.speed = 0.0;
}

/// Runs the server until someone stops it.
pub fn run() -> Result<()> {
    let _lock = lock()?;
    // The folder where the user started this program can go away, and then no model can start.
    std::env::set_current_dir(paths::state())?;
    let settings = first_settings()?;
    allow_many_connections();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?;
    runtime.block_on(async {
        let server = Server::start(settings)?;
        say(&format!("mlx-console {} runs", env!("CARGO_PKG_VERSION")));
        let mut stop = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        tokio::select! {
            _ = server.end.notified() => {}
            _ = stop.recv() => {}
            _ = interrupt.recv() => {}
        }
        server.shut_down().await;
        Ok(())
    })
}

/// The settings of the user. Correct settings also go into a copy.
fn read_settings() -> Result<Config, String> {
    let text = config::prepare().and_then(|()| config::text()).map_err(|problem| format!("{problem:#}"))?;
    let config = Config::parse(&text)?;
    if fs::read_to_string(paths::state().join(config::LAST)).ok().as_ref() != Some(&text) {
        write(config::LAST, &text);
    }
    Ok(config)
}

/// The settings at the start. If the file has an error, the copy of the last correct settings runs the models.
fn first_settings() -> Result<(Config, Option<String>)> {
    match read_settings() {
        Ok(config) => Ok((config, None)),
        Err(problem) => match Config::last() {
            Some(config) => {
                warn(&problem);
                Ok((config, Some(problem)))
            }
            None => bail!(problem),
        },
    }
}

impl Server {
    fn start((config, problem): (Config, Option<String>)) -> Result<Arc<Server>> {
        let listener = control::bind()?;
        let measured = read_json("models.json");
        let state = State { version: env!("CARGO_PKG_VERSION").into(), ..State::default() };
        let hub = Arc::new(Hub::new()?);
        let server = Arc::new(Server {
            board: Board { state: Mutex::new(state), changes: watch::Sender::new(()), watcher: OnceLock::new() },
            workers: Role::ALL.map(|role| Worker {
                wish: watch::Sender::new(Wish::default()),
                target: watch::Sender::new(Target::Off),
                log: Arc::new(Log::open(role.key())),
                turn: Arc::new(Semaphore::new(1)),
                tokens: AtomicU64::new(0),
                doubt: Notify::new(),
            }),
            settings: Mutex::new((config, problem)),
            turn: Mutex::new(()),
            library: Mutex::new(Library::default()),
            measured: Mutex::new(measured),
            has_new_values: AtomicBool::new(false),
            ports: Mutex::new(BTreeMap::new()),
            lives: Mutex::new(Vec::new()),
            downloads: Downloads::new(hub.clone()),
            hub,
            http: reqwest::Client::builder().no_proxy().pool_max_idle_per_host(0).build()?,
            end: Notify::new(),
        });
        let (config, problem) = server.settings();
        server.apply(config, problem);
        server.downloads.restore(&server);
        let lives = Role::ALL.map(|role| tokio::spawn(life::run(server.clone(), role)));
        server.lives.lock().unwrap().extend(lives);
        tokio::spawn(server.clone().clock());
        tokio::spawn(server.clone().find_remote());
        tokio::spawn(control::listen(server.clone(), listener));
        let watched = server.clone();
        let watcher = thread::spawn(move || {
            let report = |machine, used: u64| {
                watched.board.change(|state| {
                    // The models can grow until the next look, and the other apps must not change with them.
                    let others = used.saturating_sub(state.system1.memory + state.inference.memory);
                    state.machine = Machine { others, keep_free: state.machine.keep_free, ..machine };
                })
            };
            machine::watch(|| watched.board.is_watched(), report);
        });
        let _ = server.board.watcher.set(watcher.thread().clone());
        Ok(server)
    }

    fn worker(&self, role: Role) -> &Worker {
        &self.workers[role as usize]
    }

    /// Four times each second: the speed of the models, and a look at the settings.
    async fn clock(self: Arc<Self>) {
        let mut beat = interval(Duration::from_millis(250));
        beat.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut meter = calls::Meter::default();
        // The first look reads the file again, because it can change while the server starts.
        let mut seen = None;
        for quarter in (0..4).cycle() {
            beat.tick().await;
            meter.beat(&self);
            if quarter == 0 {
                self.save_values();
            }
            let now = config::changed(&config::path());
            if now != seen && now.is_some() {
                seen = now;
                let _turn = self.turn.lock().unwrap();
                match read_settings() {
                    Ok(config) => self.apply(config, None),
                    Err(problem) => self.apply(self.config(), Some(problem)),
                }
            }
        }
    }

    fn settings(&self) -> (Config, Option<String>) {
        self.settings.lock().unwrap().clone()
    }

    pub fn config(&self) -> Config {
        self.settings().0
    }

    /// Changes what a role must do. At the end of the server, nothing starts again.
    fn wish(&self, role: Role, edit: impl FnOnce(&mut Wish)) {
        self.worker(role).wish.send_if_modified(|wish| {
            let old = wish.clone();
            if !old.is_last {
                edit(wish);
            }
            wish.differs(&old)
        });
    }

    /// Makes the models, the ports, and the screen agree with the settings. `problem` is the one in the file.
    fn apply(self: &Arc<Self>, config: Config, problem: Option<String>) {
        let revisions = config.models.iter().filter_map(|(id, own)| Some((id.clone(), own.revision.clone()?)));
        let library = Library::scan(&paths::hub(), &config.folders(), &revisions.collect());
        for role in Role::ALL {
            let setup = config.role(role);
            let local = setup.model.as_deref().and_then(|id| library.find(id)).cloned();
            let own = setup.model.as_ref().and_then(|id| config.models.get(id));
            let args = setup.args.iter().chain(own.iter().flat_map(|own| &own.args)).cloned().collect();
            let model = setup.model.clone();
            self.board.change(|state| {
                let desk = state.desk_mut(role);
                desk.addresses = setup.ports.iter().map(|port| front::address(setup.host, *port)).collect();
                if desk.model != model {
                    change_model(desk, model.clone());
                }
            });
            self.wish(role, |wish| {
                let same = wish.model == model;
                wish.on |= !same;
                // A running model stays when its folder is away for a moment.
                wish.local = local.or_else(|| wish.local.take().filter(|_| same));
                wish.model = model;
                wish.revision = own.and_then(|own| own.revision.clone());
                wish.launch = Launch { args, command: setup.command, python: config.runtime.python.clone() };
            });
        }
        self.open_ports(&config);
        let missing = config.folders().into_iter().find(|folder| !folder.is_dir());
        self.board.change(|state| {
            state.machine.keep_free = config.keep_free();
            state.left_out = library.left_out.clone();
            state.problem = match (&problem, missing) {
                (Some(problem), _) => Some(format!("{problem}. The last correct settings stay in use.")),
                (None, Some(folder)) => Some(format!("config.toml: there is no folder {}.", paths::short(&folder))),
                (None, None) => None,
            };
        });
        *self.settings.lock().unwrap() = (config, problem);
        *self.library.lock().unwrap() = library;
        self.show_models();
    }

    fn show_models(&self) {
        let measured = self.measured.lock().unwrap().clone();
        let library = self.library.lock().unwrap();
        let models = library.models.iter().map(|local| Model {
            id: local.id.clone(),
            role: local.role,
            size: local.size,
            own_program: local.own_program,
            measured: measured.get(&local.id).copied().unwrap_or_default(),
        });
        let models = models.collect();
        self.board.change(|state| state.models = models);
    }

    fn open_ports(self: &Arc<Self>, config: &Config) {
        let wanted: Vec<_> = Role::ALL
            .into_iter()
            .flat_map(|role| {
                let setup = config.role(role);
                setup.ports.into_iter().map(move |port| (role, setup.host, port))
            })
            .collect();
        let mut ports = self.ports.lock().unwrap();
        ports.retain(|port, task| {
            let keep = wanted.contains(port);
            if !keep {
                task.abort();
                self.board.change(|state| state.desk_mut(port.0).blocked.remove(&port.2));
            }
            keep
        });
        for port @ (role, host, number) in wanted {
            ports
                .entry(port)
                .or_insert_with(|| tokio::spawn(front::listen(self.clone(), role, host, number)).abort_handle());
        }
    }

    /// Uses this model from now on, also after the next start.
    fn choose(self: &Arc<Self>, role: Role, model: Option<String>) {
        self.board.change(|state| state.desk_mut(role).next = None);
        let (mut config, problem) = self.settings();
        config.choose(role, model.clone());
        self.apply(config, problem);
        self.switch_on(role);
        match config::save_model(role, model.as_deref()) {
            Ok(text) => write(config::LAST, &text),
            Err(problem) => self.board.change(|state| state.problem = Some(format!("{problem:#}."))),
        }
    }

    /// Starts the model if it does not run.
    fn switch_on(&self, role: Role) {
        let failed = self.board.read(|state| matches!(state.desk(role).status, Status::Failed(_)));
        self.wish(role, |wish| {
            wish.on = true;
            wish.turn += u64::from(failed);
        });
    }

    fn order(self: &Arc<Self>, order: Order) {
        // Two screens can send an order at the same moment.
        let _turn = self.turn.lock().unwrap();
        if self.worker(Role::System1).wish.borrow().is_last {
            return;
        }
        match order {
            Order::Choose { role, model } => self.choose(role, model),
            Order::Download { role, model } => {
                self.board.change(|state| state.desk_mut(role).next = Some(model.clone()));
                self.downloads.start(self, role, model);
            }
            Order::StopDownload { model } => {
                self.do_not_wait_for(&model);
                self.downloads.stop(self, &model);
            }
            Order::ForgetDownload { model } => {
                self.do_not_wait_for(&model);
                self.downloads.forget(self, &model);
            }
            Order::Start { role } => self.switch_on(role),
            Order::Stop { role } => self.wish(role, |wish| wish.on = false),
            Order::Restart { role } => self.wish(role, |wish| {
                wish.on = true;
                wish.turn += 1;
            }),
            Order::Rescan => self.scan(),
            Order::Shutdown => self.end.notify_one(),
            // These two are for one screen, so `control` does them.
            Order::Search { .. } | Order::Log { .. } => {}
        }
    }

    /// The user stops a download, so no role starts its model.
    fn do_not_wait_for(&self, model: &str) {
        self.board.change(|state| {
            for role in Role::ALL {
                state.desk_mut(role).next.take_if(|next| next == model);
            }
        });
    }

    /// Looks again for models on this Mac.
    fn scan(self: &Arc<Self>) {
        let (config, problem) = self.settings();
        self.apply(config, problem);
    }

    /// A download is complete: the model is on this Mac now.
    pub fn downloaded(self: &Arc<Self>, role: Role, model: &str) {
        let _turn = self.turn.lock().unwrap();
        self.scan();
        if self.board.read(|state| state.desk(role).next.as_deref() == Some(model)) {
            self.choose(role, Some(model.to_string()));
        }
    }

    /// Keeps what this Mac measured for a model.
    fn measure(&self, model: &str, edit: impl FnOnce(&mut Measured)) {
        edit(self.measured.lock().unwrap().entry(model.to_string()).or_default());
        self.has_new_values.store(true, Relaxed);
        self.show_models();
    }

    /// Writes the measured values to their file, at most one time each second.
    fn save_values(&self) {
        if self.has_new_values.swap(false, Relaxed) {
            let measured = self.measured.lock().unwrap().clone();
            write_json("models.json", &measured);
        }
    }

    /// The addresses for your other devices, if `tailscale serve` sends them to these ports.
    pub async fn find_remote(self: Arc<Self>) {
        let Some(text) = tailscale().await else { return };
        let config = self.config();
        self.board.change(|state| {
            for role in Role::ALL {
                let ports = config.role(role).ports;
                let desk = state.desk_mut(role);
                let mut open = ports.iter().filter(|port| !desk.blocked.contains_key(port));
                desk.remote = open.find_map(|port| front::remote_address(&text, *port));
            }
        });
    }

    async fn shut_down(&self) {
        for role in Role::ALL {
            self.wish(role, |wish| (wish.on, wish.is_last) = (false, true));
        }
        self.downloads.pause(self);
        let lives = std::mem::take(&mut *self.lives.lock().unwrap());
        for life in lives {
            let _ = timeout(Duration::from_secs(8), life).await;
        }
        self.save_values();
        let _ = fs::remove_file(paths::socket());
    }
}

async fn tailscale() -> Option<serde_json::Value> {
    let programs = [
        "tailscale",
        "/usr/local/bin/tailscale",
        "/opt/homebrew/bin/tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ];
    for program in programs {
        let mut command = tokio::process::Command::new(program);
        command.args(["serve", "status", "--json"]).kill_on_drop(true);
        if let Ok(Ok(output)) = timeout(Duration::from_secs(5), command.output()).await {
            return serde_json::from_slice(&output.stdout).ok();
        }
    }
    None
}

/// Only one server can run. The lock ends with the process.
fn lock() -> Result<File> {
    let folder = paths::state();
    paths::private_folder(&folder).with_context(|| format!("cannot make {}", paths::short(&folder)))?;
    let path = paths::lock();
    let file = OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&path);
    let mut file = file.with_context(|| format!("cannot open {}", paths::short(&path)))?;
    let start = Instant::now();
    while file.try_lock().is_err() {
        // A server without a socket is at its end, so its place becomes free.
        if UnixStream::connect(paths::socket()).is_ok() || start.elapsed() > Duration::from_secs(10) {
            let mut process = String::new();
            let _ = file.read_to_string(&mut process);
            bail!("the server runs already (process {})", process.trim());
        }
        thread::sleep(Duration::from_millis(20));
    }
    file.set_len(0)?;
    file.rewind()?;
    write!(file, "{}", std::process::id())?;
    Ok(file)
}

/// macOS gives a program 256 open files. Each request uses two.
fn allow_many_connections() {
    // SAFETY: both calls use one correct struct.
    unsafe {
        let mut limit = std::mem::zeroed::<libc::rlimit>();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 {
            limit.rlim_cur = limit.rlim_max.min(8192);
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

pub fn read_json<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    let text = fs::read(paths::state().join(name)).unwrap_or_default();
    serde_json::from_slice(&text).unwrap_or_default()
}

pub fn write_json(name: &str, value: &impl serde::Serialize) {
    write(name, &serde_json::to_string_pretty(value).unwrap_or_default());
}

/// Writes a file in the state folder. Without this file, the models run too, so a problem only gets a line.
fn write(name: &str, text: &str) {
    if let Err(problem) = config::replace(&paths::state().join(name), text) {
        warn(&format!("{problem:#}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Call;

    #[test]
    fn a_change_of_the_model_leaves_nothing_of_the_one_before() {
        let call = |id, started| Call { id, started, ..Call::default() };
        let mut desk = Desk {
            model: Some("org/old".into()),
            next: Some("org/other".into()),
            status: Status::Ready,
            memory: 5,
            speed: 70.0,
            flow: [70.0].into(),
            running: vec![call(1, true), call(2, false)],
            calls: [call(0, true)].into(),
            ..Desk::default()
        };
        change_model(&mut desk, Some("org/new".into()));
        // The old model still uses its memory, and the call in the line waits for the new model.
        let model = Some("org/new".into());
        let expected =
            Desk { model, status: Status::Stopping, memory: 5, running: vec![call(2, false)], ..Desk::default() };
        assert_eq!(desk, expected);
    }

    #[test]
    fn a_task_cannot_change_the_desk_of_another_model() {
        let board = Board { state: Mutex::default(), changes: watch::Sender::new(()), watcher: OnceLock::new() };
        board.change(|state| state.system1.model = Some("org/new".into()));
        let ready = |desk: &mut Desk| desk.status = Status::Ready;
        for (model, status) in
            [(None, Status::Empty), (Some("org/old"), Status::Empty), (Some("org/new"), Status::Ready)]
        {
            board.show(Role::System1, model, ready);
            assert_eq!(board.read(|state| state.system1.status.clone()), status, "{model:?}");
        }
    }
}
