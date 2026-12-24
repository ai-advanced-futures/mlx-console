//! `mlx-console guard`: runs a model program and makes sure that it ends.
//!
//! A model program uses many GB of memory. If the server ends without a warning
//! (`kill -9`), nobody is left to stop the program, so this small process does it.

use crate::machine;
use std::fs;
use std::io::{self, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, exit};
use std::ptr;
use std::thread::sleep;
use std::time::{Duration, Instant};

const SIGNALS: [i32; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

/// The time that a program has to stop, before it is stopped by force. A debug build does not wait as long.
const GRACE: Duration = Duration::from_secs(if cfg!(debug_assertions) { 1 } else { 3 });

/// Runs the command until it ends, until a stop signal comes, or until the process
/// `server` ends. The caller must start this process as the head of its own group.
pub fn run(server: i32, command: &[String]) -> ! {
    close_files();
    // The queue is ready before the program starts, because the stop signal can come at any moment.
    let queue = Queue::new();
    for signal in SIGNALS {
        queue.add(signal as usize, libc::EVFILT_SIGNAL, 0);
        // SAFETY: to ignore a signal is always correct. The queue still sees it.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    let mut start = Command::new(&command[0]);
    start.args(&command[1..]);
    // SAFETY: `signal` is safe to call between fork and exec.
    unsafe {
        start.pre_exec(|| {
            for signal in SIGNALS {
                libc::signal(signal, libc::SIG_DFL);
            }
            Ok(())
        })
    };
    let mut program = start.spawn().unwrap_or_else(|error| {
        let _ = writeln!(io::stderr(), "Error: cannot start {}: {error}", command[0]);
        exit(127);
    });
    let pid = program.id() as i32;

    let program_runs = queue.add(pid as usize, libc::EVFILT_PROC, libc::NOTE_EXIT);
    let server_runs = queue.add(server as usize, libc::EVFILT_PROC, libc::NOTE_EXIT);
    if program_runs && server_runs {
        // The first event is the end of the program, the end of the server, or a stop signal.
        queue.next();
    }
    // The program can have helper programs. They must end too, also if the program ended by itself.
    others().for_each(|other| signal(other, libc::SIGTERM));
    let start = Instant::now();
    while matches!(program.try_wait(), Ok(None)) || others().next().is_some() {
        if start.elapsed() > GRACE {
            others().for_each(|other| signal(other, libc::SIGKILL));
        }
        sleep(Duration::from_millis(10));
    }
    exit(match program.wait() {
        Ok(status) => status.code().unwrap_or(128 + status.signal().unwrap_or(0)),
        Err(_) => 1,
    });
}

/// Closes the files that this process has by accident. It gets a copy of a port that the server opens at the same
/// moment, and with that copy the port is in use until the model program ends.
fn close_files() {
    let names =
        fs::read_dir("/dev/fd").into_iter().flatten().filter_map(|file| file.ok()?.file_name().into_string().ok());
    let files: Vec<i32> = names.filter_map(|name| name.parse().ok()).collect();
    for file in files.into_iter().filter(|file| *file > libc::STDERR_FILENO) {
        // SAFETY: this process did not open a file until now, so no other code uses this one.
        unsafe { libc::close(file) };
    }
}

/// The other programs in the group of this process. The caller made this group only for them.
fn others() -> impl Iterator<Item = i32> {
    let own = std::process::id() as i32;
    machine::group(own).into_iter().filter(move |other| *other != own)
}

fn signal(process: i32, signal: i32) {
    // SAFETY: this call only sends a signal.
    unsafe { libc::kill(process, signal) };
}

/// The kernel event queue of macOS.
struct Queue(i32);

impl Queue {
    fn new() -> Queue {
        // SAFETY: this call has no parameters.
        let queue = unsafe { libc::kqueue() };
        assert!(queue >= 0, "no event queue: {}", io::Error::last_os_error());
        Queue(queue)
    }

    /// False if the process does not exist.
    fn add(&self, id: usize, filter: i16, notes: u32) -> bool {
        let event =
            libc::kevent { ident: id, filter, flags: libc::EV_ADD, fflags: notes, data: 0, udata: ptr::null_mut() };
        // SAFETY: the call reads one event and writes none.
        unsafe { libc::kevent(self.0, &event, 1, ptr::null_mut(), 0, ptr::null()) == 0 }
    }

    /// Waits for the next event.
    fn next(&self) {
        // SAFETY: all zeros is a correct event.
        let mut event: libc::kevent = unsafe { std::mem::zeroed() };
        // SAFETY: the call writes at most one event.
        while unsafe { libc::kevent(self.0, ptr::null(), 0, &mut event, 1, ptr::null()) } < 0
            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
        {}
    }
}
