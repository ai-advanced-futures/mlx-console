//! A terminal for the tests. The real program draws in it. A test can press keys, use the mouse, and take pictures.

use super::{World, program};
use ab_glyph::{Font, FontVec, PxScale, ScaleFont, point};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::num::NonZero;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use vt100::{Color, Parser};

type Rgb = [u8; 3];

pub struct Screen {
    terminal: Arc<Mutex<Terminal>>,
    input: Arc<Mutex<Box<dyn Write + Send>>>,
    master: Box<dyn MasterPty + Send>,
    program: Box<dyn Child + Send + Sync>,
    colors: Colors,
}

struct Terminal {
    parser: Parser,
    /// All bytes that the program wrote.
    raw: Vec<u8>,
    /// The bytes of a picture that is not complete.
    part: Vec<u8>,
}

/// The program writes these before and after a picture.
const START: &[u8] = b"\x1b[?2026h";
const END: &[u8] = b"\x1b[?2026l";

impl Terminal {
    /// Shows only complete pictures, as a real terminal does.
    fn show(&mut self, bytes: &[u8]) {
        self.part.extend(bytes);
        let part = &self.part;
        let last = |code: &[u8]| part.windows(code.len()).rposition(|bytes| bytes == code);
        // A picture without its end stays here, and so do the first bytes of the next `START`.
        let open = last(START).filter(|start| last(END).is_none_or(|end| end < *start));
        let next = || (0..part.len()).rev().take(START.len()).find(|at| START.starts_with(&part[*at..]));
        let end = open.or_else(next).unwrap_or(part.len());
        let ready: Vec<u8> = self.part.drain(..end).collect();
        self.parser.process(&ready);
    }
}

/// The colors of the terminal: the background and the text.
#[derive(Clone, Copy)]
pub struct Colors {
    pub back: Rgb,
    pub text: Rgb,
    /// The terminal tells its colors.
    pub answers: bool,
}

pub const DARK: Colors = Colors { back: [0x15, 0x19, 0x1f], text: [0xdc, 0xdc, 0xdc], answers: true };
pub const LIGHT: Colors = Colors { back: [0xff, 0xff, 0xff], text: [0x22, 0x22, 0x22], answers: true };
pub const SILENT: Colors = Colors { answers: false, ..LIGHT };

impl Screen {
    pub fn open(world: &World, width: u16, height: u16) -> Screen {
        Screen::open_with(world, width, height, DARK, &[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")])
    }

    pub fn open_with(world: &World, width: u16, height: u16, colors: Colors, env: &[(&str, &str)]) -> Screen {
        let pty = native_pty_system().openpty(size(width, height)).unwrap();
        let mut command = match std::env::var("STAGE_INSIDE") {
            // Another program starts it, such as tmux.
            Ok(other) => {
                let mut command = CommandBuilder::new("/bin/sh");
                command.args(["-c", &format!("{other} {}", program().display())]);
                command
            }
            Err(_) => CommandBuilder::new(program()),
        };
        command.env_clear();
        command.env("HOME", world.path(""));
        command.env("PATH", "/usr/bin:/bin");
        command.cwd(world.path(""));
        for (name, value) in world.env.iter().map(|(a, b)| (a.as_str(), b.as_str())).chain(env.iter().copied()) {
            command.env(name, value);
        }
        let program = pty.slave.spawn_command(command).unwrap();
        drop(pty.slave);
        let parser = Parser::new(cells(height), cells(width), 0);
        let terminal = Terminal { parser, raw: Vec::new(), part: Vec::new() };
        let terminal = Arc::new(Mutex::new(terminal));
        let input = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let mut output = pty.master.try_clone_reader().unwrap();
        let (shared, answers) = (terminal.clone(), input.clone());
        std::thread::spawn(move || {
            let mut buffer = [0; 1 << 16];
            while let Ok(count @ 1..) = output.read(&mut buffer) {
                let mut terminal = shared.lock().unwrap();
                let start = terminal.raw.len().saturating_sub(16);
                terminal.raw.extend(&buffer[..count]);
                let new = terminal.raw[start..].to_vec();
                terminal.show(&buffer[..count]);
                drop(terminal);
                if !colors.answers {
                    continue;
                }
                // The program asks for the colors, and a terminal answers.
                let color = |[r, g, b]: Rgb| format!("rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}");
                for (question, answer) in [
                    ("\x1b]10;?", format!("\x1b]10;{}\x1b\\", color(colors.text))),
                    ("\x1b]11;?", format!("\x1b]11;{}\x1b\\", color(colors.back))),
                    ("\x1b[c", "\x1b[?62;22c".to_string()),
                ] {
                    let ends = |at: usize| start == 0 || at + question.len() > 16;
                    let found = new.windows(question.len()).position(|part| part == question.as_bytes());
                    if found.is_some_and(ends) {
                        let _ = answers.lock().unwrap().write_all(answer.as_bytes());
                    }
                }
            }
        });
        Screen { terminal, input, master: pty.master, program, colors }
    }

    pub fn text(&self) -> String {
        self.terminal.lock().unwrap().parser.screen().contents()
    }

    /// The color behind a cell. `None` is the background of the terminal.
    pub fn back(&self, x: u16, y: u16) -> Option<Color> {
        let terminal = self.terminal.lock().unwrap();
        let cell = terminal.parser.screen().cell(y, x)?;
        Some(cell.bgcolor()).filter(|color| *color != Color::Default)
    }

    /// The bytes that the program wrote so far.
    pub fn raw(&self) -> Vec<u8> {
        self.terminal.lock().unwrap().raw.clone()
    }

    pub fn write(&self, text: &str) {
        let result = self.input.lock().unwrap().write_all(text.as_bytes());
        assert!(result.is_ok(), "the program ended\n{}", self.text());
    }

    /// Presses a key by its name, or types the text.
    pub fn press(&self, key: &str) {
        self.write(match key {
            "enter" => "\r",
            "esc" => "\x1b",
            "tab" => "\t",
            "up" => "\x1b[A",
            "down" => "\x1b[B",
            "right" => "\x1b[C",
            "left" => "\x1b[D",
            "home" => "\x1b[H",
            "end" => "\x1b[F",
            "pageup" => "\x1b[5~",
            "pagedown" => "\x1b[6~",
            "delete" => "\x1b[3~",
            "backspace" => "\x7f",
            "ctrl+c" => "\x03",
            text => text,
        });
    }

    pub fn paste(&self, text: &str) {
        self.write(&format!("\x1b[200~{text}\x1b[201~"));
    }

    pub fn hover(&self, (x, y): (u16, u16)) {
        self.write(&format!("\x1b[<35;{};{}M", x + 1, y + 1));
    }

    pub fn click(&self, (x, y): (u16, u16)) {
        self.write(&format!("\x1b[<0;{};{}M\x1b[<0;{};{}m", x + 1, y + 1, x + 1, y + 1));
    }

    /// Turns the wheel. A negative count goes up.
    pub fn wheel(&self, (x, y): (u16, u16), count: i32) {
        let button = if count < 0 { 64 } else { 65 };
        self.write(&format!("\x1b[<{button};{};{}M", x + 1, y + 1).repeat(count.unsigned_abs() as usize));
    }

    /// Changes the size of the window and waits for the first picture in it. The input library can forget
    /// a key that comes in the same moment as the new size.
    pub fn resize(&self, width: u16, height: u16) {
        let mut terminal = self.terminal.lock().unwrap();
        let old = terminal.raw.len();
        terminal.parser.screen_mut().set_size(cells(height), cells(width));
        drop(terminal);
        self.master.resize(size(width, height)).unwrap();
        // The program clears the window first. It draws nothing if the size is the old one.
        let start = Instant::now();
        let has_picture = || {
            let new = &self.raw()[old..];
            let find = |bytes: &[u8]| new.windows(bytes.len()).position(|part| part == bytes);
            find(b"\x1b[2J").is_some_and(|clear| new[clear..].windows(END.len()).any(|part| part == END))
        };
        while !has_picture() && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The place of a text: its first column and its row.
    pub fn find(&self, text: &str) -> Option<(u16, u16)> {
        let terminal = self.terminal.lock().unwrap();
        let screen = terminal.parser.screen();
        let (rows, columns) = (screen.size().0.get(), screen.size().1.get());
        let wanted: Vec<String> = text.chars().map(String::from).collect();
        (0..rows).find_map(|row| {
            let cells: Vec<String> = (0..columns)
                .map(|column| screen.cell(row, column).map(|cell| cell.contents().to_string()).unwrap_or_default())
                .map(|cell| if cell.is_empty() { " ".into() } else { cell })
                .collect();
            cells.windows(wanted.len()).position(|part| part == wanted).map(|column| (column as u16, row))
        })
    }

    pub async fn wait(&self, text: &str) {
        self.until(text, |screen| screen.contains(text)).await;
    }

    pub async fn wait_gone(&self, text: &str) {
        self.until(&format!("without {text}"), |screen| !screen.contains(text)).await;
    }

    pub async fn until(&self, what: &str, check: impl Fn(&str) -> bool) {
        let start = Instant::now();
        while !check(&self.text()) {
            assert!(start.elapsed() < Duration::from_secs(20), "not in time: {what}\n{}", self.text());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Waits for the end of the program.
    pub async fn end(&mut self) -> u32 {
        let start = Instant::now();
        loop {
            if let Some(status) = self.program.try_wait().unwrap() {
                return status.exit_code();
            }
            assert!(start.elapsed() < Duration::from_secs(10), "the program does not end\n{}", self.text());
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub fn process(&self) -> u32 {
        self.program.process_id().unwrap()
    }

    /// Draws the screen into a PNG file. `part` is x, y, width, and height in cells.
    pub fn picture(&self, path: &Path, part: Option<[u16; 4]>, scale: u32, has_frame: bool) {
        let fonts = Path::new(&std::env::var("HOME").unwrap_or_default()).join("Library/Fonts");
        let own = std::fs::read(fonts.join("JetBrainsMonoNerdFontMono-Regular.ttf"));
        let data = own.or_else(|_| std::fs::read("/System/Library/Fonts/SFNSMono.ttf")).unwrap();
        let font = FontVec::try_from_vec(data).unwrap();
        let terminal = self.terminal.lock().unwrap();
        let screen = terminal.parser.screen();
        let (rows, columns) = (screen.size().0.get(), screen.size().1.get());
        let [x0, y0, width, height] = part.unwrap_or([0, 0, columns, rows]);
        let cell = (10 * scale, 21 * scale);
        let mut image = Image::new(u32::from(width) * cell.0, u32::from(height) * cell.1, self.colors.back);
        for row in 0..height {
            for column in 0..width {
                let Some(one) = screen.cell(row + y0, column + x0) else { continue };
                let mut text = rgb(one.fgcolor(), self.colors.text);
                let mut back = rgb(one.bgcolor(), self.colors.back);
                if one.inverse() {
                    std::mem::swap(&mut text, &mut back);
                }
                if one.dim() {
                    text = mix(back, text, 0.5);
                }
                let at = (u32::from(column) * cell.0, u32::from(row) * cell.1);
                image.fill(at, cell, back);
                if one.underline() {
                    image.fill((at.0, at.1 + cell.1 - 3 * scale), (cell.0, scale), text);
                }
                for letter in one.contents().chars() {
                    if !image.block(letter, at, cell, text, back) {
                        // A terminal without a bold font draws the letter two times.
                        for shift in 0..=u32::from(one.bold()) * scale {
                            image.letter(letter, (at.0 + shift, at.1), cell, &font, 16.0 * scale as f32, text);
                        }
                    }
                }
            }
        }
        let frame = if has_frame { scale as f32 } else { 0.0 };
        image.save(path, frame, mix(self.colors.back, self.colors.text, 0.2));
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

fn cells(count: u16) -> NonZero<u16> {
    NonZero::new(count).unwrap()
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
}

fn rgb(color: Color, default: Rgb) -> Rgb {
    const NAMED: [u32; 16] = [
        0x14191e, 0xb43c2a, 0x00c200, 0xc7c400, 0x2744c7, 0xc040be, 0x00c5c7, 0xc7c7c7, 0x686868, 0xdd7975, 0x58e790,
        0xece100, 0xa7abf2, 0xe17ee1, 0x60fdff, 0xffffff,
    ];
    let step = |value: u8| if value == 0 { 0 } else { 55 + value * 40 };
    match color {
        Color::Default => default,
        Color::Rgb(r, g, b) => [r, g, b],
        Color::Idx(index @ 0..16) => NAMED[index as usize].to_be_bytes()[1..].try_into().unwrap(),
        Color::Idx(index @ 16..232) => {
            let index = index - 16;
            [step(index / 36), step(index / 6 % 6), step(index % 6)]
        }
        Color::Idx(index) => [8 + (index - 232) * 10; 3],
    }
}

fn mix(from: Rgb, to: Rgb, share: f32) -> Rgb {
    std::array::from_fn(|at| (f32::from(from[at]) * (1.0 - share) + f32::from(to[at]) * share).round() as u8)
}

struct Image {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Image {
    fn new(width: u32, height: u32, color: Rgb) -> Image {
        Image { width, height, pixels: color.repeat((width * height) as usize) }
    }

    fn set(&mut self, x: u32, y: u32, color: Rgb, share: f32) {
        if x < self.width && y < self.height {
            let at = ((y * self.width + x) * 3) as usize;
            let old: Rgb = self.pixels[at..at + 3].try_into().unwrap();
            self.pixels[at..at + 3].copy_from_slice(&mix(old, color, share.min(1.0)));
        }
    }

    fn fill(&mut self, at: (u32, u32), size: (u32, u32), color: Rgb) {
        for y in at.1..at.1 + size.1 {
            for x in at.0..at.0 + size.0 {
                self.set(x, y, color, 1.0);
            }
        }
    }

    /// Draws a block or a braille letter as a terminal does it: with exact edges.
    fn block(&mut self, letter: char, at: (u32, u32), cell: (u32, u32), text: Rgb, back: Rgb) -> bool {
        let code = letter as u32;
        let eighth = |size: u32, count: u32| (size * count + 4) / 8;
        let (w, h) = cell;
        match code {
            0x2580 => self.fill(at, (w, h / 2), text),
            0x2581..=0x2588 => {
                let height = eighth(h, code - 0x2580);
                self.fill((at.0, at.1 + h - height), (w, height), text);
            }
            0x2589..=0x258f => self.fill(at, (eighth(w, 0x2590 - code), h), text),
            0x2590 => self.fill((at.0 + w / 2, at.1), (w - w / 2, h), text),
            0x2591..=0x2593 => self.fill(at, cell, mix(back, text, (code - 0x2590) as f32 * 0.25)),
            0x2594 => self.fill(at, (w, eighth(h, 1)), text),
            0x2595 => self.fill((at.0 + w - eighth(w, 1), at.1), (eighth(w, 1), h), text),
            0x2596..=0x259f => {
                // The bits are: top left 1, top right 2, bottom left 4, bottom right 8.
                let parts = [4, 8, 1, 13, 9, 7, 11, 2, 6, 14][(code - 0x2596) as usize];
                let (left, top) = (w / 2, h / 2);
                for (bit, x, y) in [(1, 0, 0), (2, left, 0), (4, 0, top), (8, left, top)] {
                    if parts & bit != 0 {
                        let size = (if x == 0 { left } else { w - left }, if y == 0 { top } else { h - top });
                        self.fill((at.0 + x, at.1 + y), size, text);
                    }
                }
            }
            0x2800..=0x28ff => {
                for (bit, x, y) in
                    [(0, 0, 0), (1, 0, 1), (2, 0, 2), (3, 1, 0), (4, 1, 1), (5, 1, 2), (6, 0, 3), (7, 1, 3)]
                {
                    if (code - 0x2800) >> bit & 1 == 1 {
                        let size = w / 4;
                        self.fill(
                            (at.0 + w * (2 * x + 1) / 4 - size / 2, at.1 + h * (2 * y + 1) / 8 - size / 2),
                            (size, size),
                            text,
                        );
                    }
                }
            }
            0x2500 | 0x2501 => {
                let height = (w / 10).max(1) * (1 + 2 * (code - 0x2500));
                self.fill((at.0, at.1 + (h - height) / 2), (w, height), text);
            }
            0x2502 => self.fill((at.0 + w / 2, at.1), ((w / 10).max(1), h), text),
            _ => return false,
        }
        true
    }

    fn letter(&mut self, letter: char, at: (u32, u32), cell: (u32, u32), font: &FontVec, em: f32, color: Rgb) {
        let scale = PxScale::from(em * font.height_unscaled() / font.units_per_em().unwrap());
        let scaled = font.as_scaled(scale);
        let top = (cell.1 as f32 - scaled.height()) / 2.0 + scaled.ascent();
        let glyph = font.glyph_id(letter).with_scale_and_position(scale, point(at.0 as f32, at.1 as f32 + top));
        if let Some(outline) = font.outline_glyph(glyph) {
            let bounds = outline.px_bounds();
            outline.draw(|x, y, share| {
                let (x, y) = (bounds.min.x as i64 + i64::from(x), bounds.min.y as i64 + i64::from(y));
                if x >= 0 && y >= 0 {
                    self.set(x as u32, y as u32, color, share);
                }
            });
        }
    }

    /// Writes a PNG file. A frame is a line of this width with round corners, as a window has it.
    fn save(&self, path: &Path, frame: f32, color: Rgb) {
        let radius = 10.0 * frame;
        let mut pixels = Vec::with_capacity(self.pixels.len() / 3 * 4);
        for (at, old) in (0..).zip(self.pixels.as_chunks().0) {
            // The distance to the edge of the picture. It is negative inside, and the corners are outside.
            let out = |at: u32, size: u32| (at as f32 + 0.5 - size as f32 / 2.0).abs() - size as f32 / 2.0 + radius;
            let (x, y) = (out(at % self.width, self.width), out(at / self.width, self.height));
            let edge = x.max(0.0).hypot(y.max(0.0)) + x.max(y).min(0.0) - radius;
            pixels.extend(mix(*old, color, (edge + frame + 0.5).clamp(0.0, 1.0)));
            pixels.push((255.0 * (0.5 - edge).clamp(0.0, 1.0)) as u8);
        }
        let mut encoder = png::Encoder::new(BufWriter::new(File::create(path).unwrap()), self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
    }
}

#[test]
fn a_half_picture_is_not_shown() {
    let picture = |row: &str| format!("\x1b[?2026h\x1b[1;1H{row}\x1b[2;1H{row}\x1b[?2026l");
    let bytes = picture("aaa") + &picture("bbb");
    for cut in 0..bytes.len() {
        let mut terminal = Terminal { parser: Parser::new(cells(2), cells(3), 0), raw: Vec::new(), part: Vec::new() };
        for part in [&bytes[..cut], &bytes[cut..]] {
            terminal.show(part.as_bytes());
            let text = terminal.parser.screen().contents();
            assert!(["", "aaa\naaa", "bbb\nbbb"].contains(&text.trim_end()), "cut at {cut}:\n{text}");
        }
        assert!(terminal.part.is_empty());
    }
}
