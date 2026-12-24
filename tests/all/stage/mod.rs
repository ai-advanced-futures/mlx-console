//! The test world: the real mlx-console program in its own home folder, with fake models.
#![allow(dead_code)]

pub mod fake;
#[path = "../../../src/proto.rs"]
pub mod proto;
pub mod puppet;
pub mod scenes;
pub mod screen;
pub mod site;

use proto::{Order, Reply, Role, State};
use serde_json::{Value, json};
use std::ffi::{CStr, c_char};
use std::fs::{self, File};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU16, Ordering::Relaxed};
use std::sync::{LazyLock, Once};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

/// The address of the decisions, and the one of the chat.
pub const DECIDE: &str = "/v1/systemone";
pub const CHAT: &str = "/v1/chat/completions";

/// A request for one decision.
pub fn question(state: &str) -> Value {
    json!({"state": state, "questions": {"q": {"type": "noul", "instructions": "?"}}})
}

/// A request for a text with this number of tokens.
pub fn talk(stream: bool, tokens: u64) -> Value {
    json!({"model": "any-name", "messages": [], "stream": stream, "max_tokens": tokens})
}

/// The program under test.
pub fn program() -> PathBuf {
    close();
    match option_env!("CARGO_BIN_EXE_mlx-console") {
        Some(path) => path.into(),
        // An example is in `target/debug/examples`.
        None => std::env::current_exe().unwrap().ancestors().nth(2).unwrap().join("mlx-console"),
    }
}

/// Puts this program, and all programs that it starts, in a closed area of macOS. From there, no signal
/// goes to another program, no window opens, and the clipboard does not change. Without this, an error
/// in a test can stop all programs of the user.
pub fn close() {
    unsafe extern "C" {
        fn sandbox_init(rules: *const c_char, flags: u64, problem: *mut *mut c_char) -> i32;
    }
    const RULES: &CStr = c"(version 1)(allow default)
        (deny signal)(allow signal (target same-sandbox))
        (deny process-exec (literal \"/usr/bin/open\") (literal \"/usr/bin/pbcopy\"))
        (allow process-exec (with no-sandbox) (literal \"/bin/ps\"))";
    static CLOSED: Once = Once::new();
    CLOSED.call_once(|| {
        let mut problem = std::ptr::null_mut();
        // SAFETY: the rules are a C text, and the call writes only to `problem`.
        unsafe { sandbox_init(RULES.as_ptr(), 0, &mut problem) };
        // SAFETY: the signal 0 does nothing. It only tells if a signal can go to the program that started this one.
        let can_leave = unsafe { libc::kill(libc::getppid(), 0) } == 0;
        assert!(!can_leave, "the area is not closed, so no test starts");
    });
}

/// Sends a signal to one process. False if there is no such process.
pub fn signal(process: i32, signal: i32) -> bool {
    close();
    // 0 is the group of this program, and -1 is all programs of the user.
    assert!(process > 1, "{process} is not one process");
    // SAFETY: the number is one process, and the signal cannot leave the closed area.
    unsafe { libc::kill(process, signal) == 0 }
}

pub struct World {
    home: TempDir,
    pub system1: u16,
    pub inference: u16,
    /// More environment variables for the program.
    pub env: Vec<(String, String)>,
    /// The folder where the user starts the program.
    pub folder: PathBuf,
    server: Option<Child>,
}

impl World {
    pub fn new() -> World {
        // A socket path has at most 104 characters, so the folder must have a short name.
        let home = tempfile::Builder::new().prefix("mlxc-").tempdir_in("/tmp").unwrap();
        let folder = home.path().to_path_buf();
        let world = World { home, system1: free_port(), inference: free_port(), env: Vec::new(), folder, server: None };
        let python = world.path("python");
        let test = std::env::current_exe().unwrap();
        let script = format!("#!/bin/sh\nFAKE_PROGRAM=\"$*\" exec {test:?} fake_program --exact --nocapture\n");
        fs::write(&python, script).unwrap();
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).unwrap();
        world.settings("");
        world
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.home.path().join(name)
    }

    /// Writes the settings: the ports, the fake Python, and these other lines.
    pub fn settings(&self, more: &str) {
        let config = self.path(".config/mlx-console/config.toml");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        let (system1, inference, python) = (self.system1, self.inference, self.path("python"));
        let text = format!(
            "# my note\n[system1]\nports = [{system1}] # one port\n[inference]\nports = [{inference}]\n\
             [runtime]\npython = {python:?}\n{more}\n"
        );
        fs::write(config, text).unwrap();
    }

    pub fn config(&self) -> String {
        fs::read_to_string(self.path(".config/mlx-console/config.toml")).unwrap()
    }

    /// Writes the complete settings, as a person does it in an editor.
    pub fn edit(&self, text: &str) {
        fs::write(self.path(".config/mlx-console/config.toml"), text).unwrap();
    }

    /// Puts a fake model into the Hugging Face cache. `behavior` tells the fake program what to do.
    pub fn model(&self, id: &str, kind: &str, size: u64, behavior: Value) -> PathBuf {
        let repo = self.path(".cache/huggingface/hub").join(format!("models--{}", id.replace('/', "--")));
        let folder = repo.join("snapshots/0123abcd");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(repo.join("refs")).unwrap();
        fs::write(repo.join("refs/main"), "0123abcd").unwrap();
        fs::write(folder.join("config.json"), json!({"model_type": kind}).to_string()).unwrap();
        fs::write(folder.join("tokenizer.json"), "{}").unwrap();
        fs::write(folder.join("fake.json"), behavior.to_string()).unwrap();
        File::create(folder.join("model.safetensors")).unwrap().set_len(size).unwrap();
        folder
    }

    pub fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(program());
        command.args(arguments).env_clear().env("HOME", self.home.path()).env("PATH", "/usr/bin:/bin");
        command.envs(self.env.iter().cloned()).current_dir(&self.folder);
        command
    }

    pub fn run(&self, arguments: &[&str]) -> Output {
        self.command(arguments).output().unwrap()
    }

    /// Starts the server and connects to it.
    pub async fn start(&mut self) -> Link {
        let output = File::options().create(true).append(true).open(self.path("server.txt")).unwrap();
        // The guard stops the server if someone stops the tests by force.
        let test = std::process::id().to_string();
        let program = program().display().to_string();
        let mut command = self.command(&["guard", &test, &program, "serve"]);
        command.stdin(Stdio::null()).stdout(output.try_clone().unwrap()).stderr(output).process_group(0);
        self.server = Some(command.spawn().unwrap());
        self.link().await
    }

    /// Connects to the server that runs.
    pub async fn link(&self) -> Link {
        let start = Instant::now();
        loop {
            if let Ok(stream) = UnixStream::connect(self.path(".local/state/mlx-console/server.sock")).await {
                let (replies, orders) = stream.into_split();
                return Link { replies: BufReader::new(replies).lines(), orders, state: State::default() };
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no server: {}", self.output());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The process id of the server.
    pub fn server(&self) -> i32 {
        fs::read_to_string(self.path(".local/state/mlx-console/server.lock")).unwrap().parse().unwrap()
    }

    /// Stops the server as a person does it.
    pub fn stop(&mut self) {
        let output = self.run(&["stop"]);
        assert!(output.status.success(), "{output:?}");
        self.server.take().unwrap().wait().unwrap();
    }

    pub fn output(&self) -> String {
        fs::read_to_string(self.path("server.txt")).unwrap_or_default()
    }

    /// The log of a model program.
    pub fn log(&self, role: Role) -> String {
        let name = format!("Library/Logs/mlx-console/{}.log", role.key());
        fs::read_to_string(self.path(&name)).unwrap_or_default()
    }

    pub fn url(&self, role: Role, path: &str) -> String {
        let port = match role {
            Role::System1 => self.system1,
            Role::Inference => self.inference,
        };
        format!("http://127.0.0.1:{port}{path}")
    }

    pub async fn get(&self, role: Role, path: &str) -> (u16, Value) {
        let answer = http().get(self.url(role, path)).send().await.unwrap();
        (answer.status().as_u16(), serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap_or_default())
    }

    pub async fn post(&self, role: Role, path: &str, body: Value) -> (u16, Value) {
        let answer = http().post(self.url(role, path)).body(body.to_string()).send().await.unwrap();
        (answer.status().as_u16(), serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap_or_default())
    }

    /// The model programs that run for this world. Each one writes its process id into a folder.
    pub fn programs(&self) -> Vec<u32> {
        let names = fs::read_dir(self.path("programs")).into_iter().flatten();
        let all = names.filter_map(|name| name.ok()?.file_name().to_str()?.parse().ok());
        // The signal 0 only looks for the process.
        let mut programs: Vec<u32> = all.filter(|process| signal(*process as i32, 0)).collect();
        programs.sort();
        programs
    }
}

impl Drop for World {
    fn drop(&mut self) {
        // The logs tell why a test failed.
        if std::thread::panicking() {
            for role in Role::ALL {
                eprintln!("The log of {}:\n{}", role.title(), self.log(role));
            }
            eprintln!("The server said:\n{}", self.output());
        }
        if let Some(mut server) = self.server.take() {
            signal(server.id() as i32, libc::SIGTERM);
            let _ = server.wait();
        }
        // The screen starts a server by itself. A server from the past is gone already.
        let lock = fs::read_to_string(self.path(".local/state/mlx-console/server.lock")).unwrap_or_default();
        if let Ok(server) = lock.parse::<i32>() {
            let command = Command::new("/bin/ps").args(["-o", "command=", "-p", &server.to_string()]).output().unwrap();
            if String::from_utf8_lossy(&command.stdout).contains("mlx-console serve") {
                signal(server, libc::SIGTERM);
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
}

/// A connection to the server, as the screen has it.
pub struct Link {
    replies: Lines<BufReader<OwnedReadHalf>>,
    orders: OwnedWriteHalf,
    pub state: State,
}

impl Link {
    pub async fn order(&mut self, order: Order) {
        let line = serde_json::to_string(&order).unwrap() + "\n";
        self.orders.write_all(line.as_bytes()).await.unwrap();
    }

    pub async fn reply(&mut self) -> Option<Reply> {
        let line = self.replies.next_line().await.ok()??;
        let reply = serde_json::from_str(&line).unwrap();
        if let Reply::State(state) = &reply {
            self.state = *state.clone();
        }
        Some(reply)
    }

    /// Waits until the state is as expected.
    pub async fn wait(&mut self, what: &str, check: impl Fn(&State) -> bool) -> State {
        let end = tokio::time::Instant::now() + Duration::from_secs(20);
        while !check(&self.state) {
            match tokio::time::timeout_at(end, self.reply()).await {
                Ok(Some(_)) => {}
                Ok(None) => panic!("the server closed the connection before: {what}"),
                Err(_) => panic!("not in time: {what}; the state is {:#?}", self.state),
            }
        }
        self.state.clone()
    }

    /// Waits until the server did all orders of this link. It answers this one after their state.
    pub async fn settle(&mut self) {
        self.order(Order::Log { role: Some(Role::System1) }).await;
        let answer = async {
            while !matches!(self.reply().await.expect("the server must not end"), Reply::Log { fresh: true, .. }) {}
        };
        tokio::time::timeout(Duration::from_secs(20), answer).await.expect("the server must do the orders");
        self.order(Order::Log { role: None }).await;
    }

    pub async fn choose(&mut self, role: Role, model: &str) {
        self.order(Order::Choose { role, model: Some(model.into()) }).await;
        let is_ready = |state: &State| {
            state.desk(role).model.as_deref() == Some(model) && state.desk(role).status == proto::Status::Ready
        };
        self.wait("the model is ready", is_ready).await;
    }
}

pub fn http() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// A port that no other test uses. macOS gives the ports from 49152 to all connections, so they are not safe.
pub fn free_port() -> u16 {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    // Each test program has 300 ports, two or more for each test. A port that is free at this moment can belong
    // to a test that starts its server again. The first port stays open, so another program takes other ones.
    static FIRST: LazyLock<TcpListener> = LazyLock::new(|| {
        let mut places = (20_000..35_000).step_by(300);
        places.find_map(|port| TcpListener::bind(("127.0.0.1", port)).ok()).unwrap()
    });
    let first = FIRST.local_addr().unwrap().port();
    let mut ports = (0..299).map(|_| NEXT.fetch_add(1, Relaxed)).map(|next| {
        assert!(next < 299, "the tests need more ports");
        first + 1 + next
    });
    // A look must not open the port, because a program that starts at this moment gets a copy of it.
    ports.find(|port| TcpStream::connect(("127.0.0.1", *port)).is_err()).unwrap()
}

/// Waits until the check is true.
pub async fn until(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(20), "not in time: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
