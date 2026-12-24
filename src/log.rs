//! The output of a model program, in a file and in memory.

use crate::paths;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The newest lines. The screen keeps the same number.
pub const LINES: usize = 2000;
/// A log file that is larger than this becomes `name.old.log`, and a new one starts.
const FILE_SIZE: u64 = 5_000_000;
/// An error that is older than this number of lines is not the reason for a stop.
const LAST_WORDS: u64 = 30;

#[derive(Default)]
pub struct Log(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    file: Option<LogFile>,
    lines: VecDeque<String>,
    /// The number of all lines since the start of the server.
    count: u64,
}

struct LogFile {
    path: PathBuf,
    file: File,
    size: u64,
}

impl LogFile {
    fn open(path: &Path) -> Option<LogFile> {
        let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
        let size = file.metadata().map_or(0, |file| file.len());
        Some(LogFile { path: path.into(), file, size })
    }

    /// A full disk must not stop the models, so this ignores a problem.
    fn add(&mut self, line: &str) {
        if self.size > FILE_SIZE {
            let _ = fs::rename(&self.path, self.path.with_extension("old.log"));
            if let Some(new) = LogFile::open(&self.path) {
                *self = new;
            }
        }
        let _ = writeln!(self.file, "{line}");
        self.size += line.len() as u64 + 1;
    }
}

impl Log {
    /// Opens `name.log`.
    pub fn open(name: &str) -> Log {
        let folder = paths::logs();
        let _ = fs::create_dir_all(&folder);
        let file = LogFile::open(&folder.join(format!("{name}.log")));
        Log(Mutex::new(Inner { file, ..Inner::default() }))
    }

    pub fn add(&self, line: &str) {
        // A progress bar writes many states in one line. The last one counts.
        let line = plain(line.trim_end().rsplit('\r').next().unwrap_or_default());
        let mut inner = self.0.lock().unwrap();
        if let Some(file) = &mut inner.file {
            file.add(&line);
        }
        inner.lines.push_back(line);
        inner.count += 1;
        if inner.lines.len() > LINES {
            inner.lines.pop_front();
        }
    }

    /// The lines after the first `seen` lines, and the number of all lines.
    pub fn since(&self, seen: u64) -> (Vec<String>, u64) {
        let inner = self.0.lock().unwrap();
        let new = (inner.count.saturating_sub(seen) as usize).min(inner.lines.len());
        (inner.lines.iter().skip(inner.lines.len() - new).cloned().collect(), inner.count)
    }

    pub fn count(&self) -> u64 {
        self.0.lock().unwrap().count
    }

    /// The reason why a program stopped: the error in its last lines. The program started after `seen` lines.
    pub fn last_error(&self, seen: u64) -> Option<String> {
        let (lines, _) = self.since(seen.max(self.count().saturating_sub(LAST_WORDS)));
        lines.iter().rev().find_map(|line| error(line)).map(str::to_string)
    }
}

/// The text without the color codes and the tabs of a terminal.
fn plain(line: &str) -> String {
    let mut text = String::new();
    let mut letters = line.chars();
    while let Some(letter) = letters.next() {
        match letter {
            // A code ends with a letter: `ESC [ 3 1 m`.
            '\x1b' => {
                letters.find(char::is_ascii_alphabetic);
            }
            '\t' => text.push_str("    "),
            _ if letter.is_control() => {}
            _ => text.push(letter),
        }
    }
    text
}

/// The time of day for a Unix time in milliseconds, as `21:07:45`.
pub fn clock(at: u64) -> String {
    // SAFETY: all zeros is a correct `tm`, and `localtime_r` writes only to it.
    let time = unsafe {
        let mut time: libc::tm = std::mem::zeroed();
        libc::localtime_r(&((at / 1000) as libc::time_t), &mut time);
        time
    };
    format!("{:02}:{:02}:{:02}", time.tm_hour, time.tm_min, time.tm_sec)
}

/// The error in the last line of a Python traceback, such as `ValueError: no such model`,
/// or in the last line of MLX, for example when the GPU has no more memory.
fn error(line: &str) -> Option<&str> {
    let of_mlx = line.strip_prefix("libc++abi: terminating due to uncaught exception of type ");
    let name = line.split(':').next().unwrap_or_default();
    let is_name = name.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '_');
    let is_error = is_name && (name.ends_with("Error") || name.ends_with("Exception"));
    of_mlx.or(is_error.then_some(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log() -> Log {
        Log(Mutex::new(Inner::default()))
    }

    #[test]
    fn a_large_file_becomes_the_old_one() {
        let folder = tempfile::tempdir().unwrap();
        let size = |name: &str| fs::metadata(folder.path().join(name)).map_or(0, |file| file.len());
        let mut file = LogFile::open(&folder.path().join("a.log")).unwrap();
        let line = "x".repeat(99_999);
        for _ in 0..120 {
            file.add(&line);
        }
        assert_eq!((size("a.old.log"), size("a.log")), (5_100_000, 1_800_000));
        // The size counts also after a new start.
        let mut file = LogFile::open(&folder.path().join("a.log")).unwrap();
        (0..34).for_each(|_| file.add(&line));
        assert_eq!((size("a.old.log"), size("a.log")), (5_100_000, 100_000));
    }

    #[test]
    fn a_reader_gets_each_line_one_time() {
        let log = log();
        log.add("one");
        log.add("two");
        let (lines, seen) = log.since(0);
        assert_eq!((lines.len(), seen), (2, 2));
        log.add("three\n");
        assert_eq!(log.since(seen), (vec!["three".to_string()], 3));
        assert_eq!(log.since(3), (vec![], 3));
    }

    #[test]
    fn the_memory_keeps_the_newest_lines() {
        let log = log();
        for number in 0..LINES + 5 {
            log.add(&number.to_string());
        }
        let (lines, seen) = log.since(0);
        assert_eq!((lines.len(), lines[0].as_str(), seen), (LINES, "5", LINES as u64 + 5));
    }

    #[test]
    fn a_progress_bar_is_one_line() {
        let log = log();
        log.add("10%\r50%\r100%\r\n");
        assert_eq!(log.since(0).0, ["100%"]);
    }

    #[test]
    fn the_log_is_plain_text() {
        let log = log();
        log.add("\x1b[1;31mred\x1b[0m\tand \u{7}plain");
        assert_eq!(log.since(0).0, ["red    and plain"]);
    }

    #[test]
    fn the_last_error_is_the_reason() {
        let log = log();
        log.add("ValueError: from an old start");
        let start = log.count();
        assert_eq!(log.last_error(start), None);
        for line in ["Traceback (most recent call last):", "  File x", "json.JSONDecodeError: bad", "2026 INFO: end"] {
            log.add(line);
        }
        assert_eq!(log.last_error(start).as_deref(), Some("json.JSONDecodeError: bad"));
        (0..LAST_WORDS).for_each(|_| log.add("INFO: other work"));
        assert_eq!(log.last_error(start), None);
        log.add("libc++abi: terminating due to uncaught exception of type std::runtime_error: [METAL] no memory");
        assert_eq!(log.last_error(start).as_deref(), Some("std::runtime_error: [METAL] no memory"));
    }
}
