//! The terminal: open, draw, close, and the questions that only a terminal can answer.

use super::theme::Rgb;
use anyhow::Result;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, KeyCode, KeyEvent,
    KeyModifiers,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};
use crossterm::{cursor, execute, queue};
use ratatui::Frame;
use ratatui::backend::CrosstermBackend;
use std::io::{BufWriter, Stdout, Write, stdout};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

type Screen = ratatui::Terminal<CrosstermBackend<BufWriter<Stdout>>>;

/// The screen is open. It closes one time only, because a second time can hide the text of a problem.
static IS_OPEN: AtomicBool = AtomicBool::new(false);

pub struct Terminal {
    screen: Screen,
}

impl Terminal {
    pub fn open(mouse: bool) -> Result<Terminal> {
        let old = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |problem| {
            restore();
            old(problem);
        }));
        enter()?;
        let mut terminal = Terminal { screen: screen()? };
        terminal.mouse(mouse)?;
        Ok(terminal)
    }

    pub fn mouse(&mut self, on: bool) -> Result<()> {
        match on {
            true => execute!(stdout(), EnableMouseCapture)?,
            false => execute!(stdout(), DisableMouseCapture)?,
        }
        Ok(())
    }

    /// Draws one picture. The terminal shows it in one step.
    pub fn draw(&mut self, paint: impl FnOnce(&mut Frame)) -> Result<()> {
        queue!(self.screen.backend_mut(), BeginSynchronizedUpdate)?;
        self.screen.draw(paint)?;
        execute!(self.screen.backend_mut(), EndSynchronizedUpdate)?;
        Ok(())
    }

    /// Gives the terminal to another program, such as an editor.
    pub fn lend<T>(&mut self, mouse: bool, work: impl FnOnce() -> T) -> Result<T> {
        restore();
        let result = work();
        enter()?;
        self.mouse(mouse)?;
        // The terminal is empty now, so the next picture must be a complete one.
        self.screen = screen()?;
        Ok(result)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore();
    }
}

fn screen() -> Result<Screen> {
    Ok(ratatui::Terminal::new(CrosstermBackend::new(BufWriter::with_capacity(1 << 16, stdout())))?)
}

fn enter() -> Result<()> {
    enable_raw_mode()?;
    IS_OPEN.store(true, Relaxed);
    Ok(execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste, cursor::Hide)?)
}

fn restore() {
    if IS_OPEN.swap(false, Relaxed) {
        let _ = execute!(stdout(), DisableMouseCapture, DisableBracketedPaste, LeaveAlternateScreen, cursor::Show);
        let _ = disable_raw_mode();
    }
}

/// Asks the terminal for its text color and its background. The last question is one that each
/// terminal answers, so there is no wait for a terminal that does not know the first two.
pub fn colors() -> Option<(Rgb, Rgb)> {
    let mut out = stdout();
    out.write_all(b"\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b[c").and_then(|()| out.flush()).ok()?;
    let start = Instant::now();
    let mut answer = Vec::new();
    while !is_complete(&answer) {
        let left = Duration::from_secs(1).checked_sub(start.elapsed())?;
        let mut input = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let mut bytes = [0_u8; 256];
        // SAFETY: both calls get a correct pointer and the correct size.
        let count = unsafe {
            if libc::poll(&mut input, 1, left.as_millis() as i32) <= 0 {
                return None;
            }
            libc::read(0, bytes.as_mut_ptr().cast(), bytes.len())
        };
        answer.extend(bytes.get(..usize::try_from(count).ok()?)?);
    }
    let answer = String::from_utf8_lossy(&answer);
    Some((color(&answer, "]10;")?, color(&answer, "]11;")?))
}

/// True when the answer to the last question is here: `ESC [ ? … c`.
fn is_complete(answer: &[u8]) -> bool {
    let start = answer.windows(3).position(|part| part == b"\x1b[?");
    start.is_some_and(|start| answer[start..].contains(&b'c'))
}

/// Reads `rgb:1515/1919/1f1f`.
fn color(answer: &str, name: &str) -> Option<Rgb> {
    let (_, rest) = answer.split_once(name)?;
    let mut parts = rest.strip_prefix("rgb:")?.split(|c: char| !c.is_ascii_hexdigit()).map(|part| {
        let most = (1_u32 << (4 * part.len())).checked_sub(1).filter(|most| *most > 0)?;
        Some((u32::from_str_radix(part, 16).ok()? * 255 / most) as u8)
    });
    Some(Rgb(parts.next()??, parts.next()??, parts.next()??))
}

/// A code from the terminal that comes as keys, because the library for the input does not know it.
#[derive(Clone, Copy, PartialEq)]
enum Code {
    /// The user pressed Escape. When a mouse move or a key comes in the same moment, its start is lost.
    Escape,
    /// The rest of that move or key: numbers, and then a letter or `~`.
    Rest,
    /// A slow terminal tells its colors after the start: `alt+]`, a text, and `alt+\` or `ctrl+g`.
    Colors,
}

/// Finds the keys that the user did not press. It keeps the code that comes now, and the time of its first key.
#[derive(Default)]
pub struct Codes(Option<(Code, Instant)>);

impl Codes {
    /// True if this key is a part of a code.
    pub fn has(&mut self, key: KeyEvent, now: Instant) -> bool {
        // Nobody presses two keys in 10 milliseconds, but the colors can come in parts.
        let is_new = |(code, start): &(Code, Instant)| {
            now.duration_since(*start) < Duration::from_millis(if *code == Code::Colors { 500 } else { 10 })
        };
        let old = self.0.take().filter(is_new);
        let start = old.map_or(now, |(_, start)| start);
        let code = match (old.map(|(code, _)| code), key.code, key.modifiers) {
            (_, KeyCode::Char(']'), KeyModifiers::ALT) => Code::Colors,
            (Some(Code::Colors), KeyCode::Char('\\'), KeyModifiers::ALT) => return true,
            (Some(Code::Colors), KeyCode::Char('g'), KeyModifiers::CONTROL) => return true,
            (Some(Code::Colors), ..) => Code::Colors,
            (Some(Code::Escape), KeyCode::Char('['), _) => Code::Rest,
            (Some(Code::Rest), KeyCode::Char('0'..='9' | ';' | '<'), _) => Code::Rest,
            (Some(Code::Rest), KeyCode::Char(_), _) => return true,
            (_, KeyCode::Esc, _) => Code::Escape,
            _ => return false,
        };
        self.0 = Some((code, start));
        code != Code::Escape
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keys that go to the screen, when they come with this pause. `⌥` is Alt for the next key.
    fn left_of(keys: &str, millis: u64) -> String {
        let (mut codes, mut now, mut left) = (Codes::default(), Instant::now(), String::new());
        let mut modifiers = KeyModifiers::NONE;
        for letter in keys.chars() {
            let key = match letter {
                '⌥' => {
                    modifiers = KeyModifiers::ALT;
                    continue;
                }
                '\x1b' => KeyEvent::from(KeyCode::Esc),
                '\x07' => KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL),
                letter => KeyEvent::new(KeyCode::Char(letter), std::mem::replace(&mut modifiers, KeyModifiers::NONE)),
            };
            if !codes.has(key, now) {
                left.push(letter);
            }
            now += Duration::from_millis(millis);
        }
        left
    }

    #[test]
    fn a_code_after_escape_is_not_a_text() {
        // A mouse move, an arrow, and F5. The key after them is from the user.
        for code in ["[<35;60;20M", "[A", "[15~"] {
            assert_eq!(left_of(&format!("\x1b{code}s"), 0), "\x1bs", "{code}");
        }
        assert_eq!(left_of("\x1b\x1bs", 0), "\x1b\x1bs");
        // The same letters some time after Escape are from the user.
        assert_eq!(left_of("\x1b[1;2<M", 11), "\x1b[1;2<M");
        assert_eq!(left_of("[1;2<M", 0), "[1;2<M");
    }

    #[test]
    fn late_colors_are_not_keys() {
        for end in ["⌥\\", "\x07"] {
            let answer = format!("⌥]10;rgb:eeee/cccc/ssss{end}");
            assert_eq!(left_of(&format!("{answer}{answer}l"), 0), "l");
            // They can come in parts, but a user must not lose the keyboard.
            assert_eq!(left_of(&format!("{answer}l"), 20), "l");
        }
        assert_eq!(left_of("⌥]10;rgb:", 100), "gb:");
    }

    #[test]
    fn the_answer_of_a_terminal_has_two_colors() {
        let answer = "\x1b]10;rgb:dcdc/dcdc/dcdc\x1b\\\x1b]11;rgb:1515/1919/1f1f\x07\x1b[?62;4c";
        assert!(is_complete(answer.as_bytes()));
        assert_eq!(color(answer, "]10;"), Some(Rgb(0xdc, 0xdc, 0xdc)));
        assert_eq!(color(answer, "]11;"), Some(Rgb(0x15, 0x19, 0x1f)));
    }

    #[test]
    fn a_short_answer_has_the_same_colors() {
        assert_eq!(color("]11;rgb:ff/00/80\x1b", "]11;"), Some(Rgb(255, 0, 128)));
        assert_eq!(color("]11;rgb:f/0/8\x1b", "]11;"), Some(Rgb(255, 0, 136)));
        assert_eq!(color("]11;rgb:zz/00/80\x1b", "]11;"), None);
        assert_eq!(color("\x1b[?1;2c", "]11;"), None);
        assert!(!is_complete(b"\x1b]11;rgb:cccc/cccc/cccc\x1b\\"));
    }
}
