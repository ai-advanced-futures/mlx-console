//! Drawing tools: text, exact bars, large digits, and charts.

use super::Action;
use super::motion::Motion;
use super::theme::{Rgb, Theme};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The eighths of a cell, from the left side and from the bottom.
const LEFT: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
pub const RISE: [&str; 8] = ["", "▁", "▂", "▃", "▄", "▅", "▆", "▇"];
/// The quarters of a cell. The bits are: top left 1, top right 2, bottom left 4, bottom right 8.
const QUARTERS: [&str; 16] = [" ", "▘", "▝", "▀", "▖", "▌", "▞", "▛", "▗", "▚", "▐", "▜", "▄", "▙", "▟", "█"];

pub struct Paint<'a> {
    pub buffer: &'a mut Buffer,
    pub theme: &'a Theme,
    pub motion: &'a mut Motion,
    /// The places that react to the mouse. A later one lies on top.
    pub spots: &'a mut Vec<(Rect, Action)>,
    pub mouse: Option<Position>,
}

impl Paint<'_> {
    /// Makes a place react to a click. True while the mouse is on it.
    pub fn spot(&mut self, area: Rect, action: Action) -> bool {
        self.spots.push((area, action));
        self.is_on(area)
    }

    pub fn is_on(&self, area: Rect) -> bool {
        self.mouse.is_some_and(|mouse| area.contains(mouse))
    }

    /// Writes text and gives the column after it. A text that is too long loses its end.
    pub fn text(&mut self, x: u16, y: u16, width: u16, text: &str, style: Style) -> u16 {
        self.put(x, y, width, &shorten(text, width as usize, 0), style)
    }

    /// Writes the name of a model. A name that is too long loses its middle, because its end is important too.
    pub fn name(&mut self, x: u16, y: u16, width: u16, name: &str, style: Style) -> u16 {
        self.put(x, y, width, &shorten(name, width as usize, 5), style)
    }

    fn put(&mut self, x: u16, y: u16, width: u16, text: &str, style: Style) -> u16 {
        if y >= self.buffer.area.bottom() || width == 0 {
            return x;
        }
        self.buffer.set_stringn(x, y, text, width as usize, style).0
    }

    /// Writes text that ends before the column `end`, and gives its first column.
    pub fn text_right(&mut self, end: u16, y: u16, width: u16, text: &str, style: Style) -> u16 {
        let start = end.saturating_sub((text.width() as u16).min(width));
        self.text(start, y, end - start, text, style);
        start
    }

    /// Shows at the right side of an area which part of a longer list is on the screen.
    pub fn mark(&mut self, area: Rect, count: usize, first: usize) {
        let height = area.height as usize;
        if count <= height || height == 0 {
            return;
        }
        let size = (height * height / count).max(1);
        let start = first * (height - size) / (count - height);
        for y in start..start + size {
            self.text(area.right() + 1, area.y + y as u16, 1, "▐", self.theme.ink(self.theme.faint));
        }
    }

    fn cell(&mut self, x: i32, y: u16) -> Option<&mut Cell> {
        self.buffer.cell_mut(Position::new(u16::try_from(x).ok()?, y))
    }

    pub fn fill_cells(&mut self, area: Rect, color: Rgb) {
        self.buffer.set_style(area, Style::new().bg(color.into()));
    }

    /// Fills a part of one row. `from` and `to` are in cells, and the edges are exact to an eighth.
    pub fn fill(&mut self, y: u16, from: f32, to: f32, color: Rgb) {
        let (from, to) = ((from * 8.0).round() as i32, (to * 8.0).round() as i32);
        for x in from.div_euclid(8)..(to + 7).div_euclid(8) {
            let (start, end) = ((from - x * 8).max(0), (to - x * 8).min(8));
            let Some(cell) = self.cell(x, y) else { continue };
            match (start, end) {
                (0, 8) => {
                    cell.set_symbol(" ").set_bg(color.into());
                }
                (0, end) => {
                    cell.set_symbol(LEFT[end as usize]).set_fg(color.into());
                }
                // The letter covers the part outside, so its color is the one behind.
                (start, 8) => {
                    cell.set_symbol(LEFT[start as usize]);
                    match cell.bg {
                        Color::Reset => {
                            cell.set_fg(color.into());
                            cell.modifier.insert(Modifier::REVERSED);
                        }
                        behind => {
                            cell.set_fg(behind).set_bg(color.into());
                        }
                    }
                }
                (start, end) => {
                    cell.set_symbol(LEFT[(end - start).max(1) as usize]).set_fg(color.into());
                }
            }
        }
    }

    /// Draws a bar of three rows. The first and the last row are half as high, so the text in
    /// the middle row has the same space on each side. The edges are exact to half a cell.
    pub fn bar(&mut self, y: u16, from: f32, to: f32, color: Rgb) {
        let (from, to) = ((from * 2.0).round() as i32, (to * 2.0).round() as i32);
        self.fill(y + 1, from as f32 / 2.0, to as f32 / 2.0, color);
        for x in from.div_euclid(2)..(to + 1).div_euclid(2) {
            let (left, right) = (x * 2 >= from, x * 2 + 1 < to);
            let bits = left as usize + 2 * right as usize;
            for (row, bits) in [(y, bits * 4), (y + 2, bits)] {
                if let Some(cell) = self.cell(x, row) {
                    cell.set_symbol(QUARTERS[bits]).set_fg(color.into());
                }
            }
        }
    }

    /// Draws a number in large digits, five rows high or three, and gives the column after it.
    pub fn digits(&mut self, x: u16, y: u16, rows: u16, text: &str, style: Style) -> u16 {
        let mut at = x;
        for letter in text.chars() {
            let picture = if rows >= 5 { tall_digit(letter) } else { small_digit(letter) };
            let width = picture[0].len() / 2;
            for row in 0..picture.len().div_ceil(2) {
                for column in 0..width {
                    let dot = |dx: usize, dy: usize| {
                        let line = picture.get(row * 2 + dy).map_or("", |line| line);
                        (line.as_bytes().get(column * 2 + dx) == Some(&b'#')) as usize
                    };
                    let bits = dot(0, 0) + 2 * dot(1, 0) + 4 * dot(0, 1) + 8 * dot(1, 1);
                    if let Some(cell) = self.cell(i32::from(at) + column as i32, y + row as u16) {
                        cell.set_symbol(QUARTERS[bits]).set_style(style);
                    }
                }
            }
            at += width as u16 + 1;
        }
        at
    }

    /// Draws one column of a chart, from the bottom of the area up. `height` is in cells. The color
    /// can change with the level, from 0 at the bottom to 1 at the top of the area.
    pub fn column(&mut self, area: Rect, x: u16, height: f32, color: impl Fn(f32) -> Rgb) {
        let eighths = (height * 8.0).round().max(1.0) as u16;
        for row in 0..eighths.div_ceil(8).min(area.height) {
            let color = color((f32::from(row) + 0.5) / f32::from(area.height)).into();
            if let Some(cell) = self.cell(i32::from(x), area.bottom() - 1 - row) {
                let part = eighths - row * 8;
                // A higher column behind this one stays in view above it.
                if part < 8 && cell.symbol() == "█" {
                    cell.bg = cell.fg;
                }
                cell.set_symbol(if part < 8 { RISE[part as usize] } else { "█" }).set_fg(color);
            }
        }
    }
}

/// Cuts a text that is too long. Its last `end` letters stay if there is room.
fn shorten(text: &str, width: usize, end: usize) -> String {
    if text.width() <= width {
        return text.to_string();
    }
    let end = if width >= 14 { end } else { 0 };
    let tail: Vec<char> = text.chars().rev().take(end).collect();
    let mut short = String::new();
    let mut left = width.saturating_sub(1 + tail.iter().filter_map(|letter| letter.width()).sum::<usize>());
    for letter in text.chars() {
        let Some(rest) = left.checked_sub(letter.width().unwrap_or(0)) else { break };
        left = rest;
        short.push(letter);
    }
    short.push('…');
    short.extend(tail.iter().rev());
    short
}

/// Cuts a text into lines, but not into more than `most`. Then the last line has the rest of the text.
pub fn wrap_in(text: &str, width: usize, most: usize) -> Vec<String> {
    let mut lines = wrap(text, width);
    if lines.len() > most {
        let rest = lines.split_off(most.saturating_sub(1)).concat();
        lines.push(rest);
    }
    lines.truncate(most);
    lines
}

/// Cuts a text into lines. A word that is too long for one line continues on the next one.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut used = 0;
    for word in text.split_inclusive(' ') {
        if used > 0 && used + word.trim_end().width() > width {
            lines.push(String::new());
            used = 0;
        }
        for letter in word.chars() {
            let size = letter.width().unwrap_or(0);
            if used + size > width {
                if letter == ' ' {
                    continue;
                }
                lines.push(String::new());
                used = 0;
            }
            lines.last_mut().unwrap().push(letter);
            used += size;
        }
    }
    lines
}

/// The dots of a digit. Two dots are as wide as one cell, and two rows are as high as one cell.
fn small_digit(letter: char) -> &'static [&'static str] {
    match letter {
        '0' => &["######", "##..##", "##..##", "##..##", "######"],
        '1' => &["####..", "..##..", "..##..", "..##..", "######"],
        '2' => &["######", "....##", "######", "##....", "######"],
        '3' => &["######", "....##", "..####", "....##", "######"],
        '4' => &["##..##", "##..##", "######", "....##", "....##"],
        '5' => &["######", "##....", "######", "....##", "######"],
        '6' => &["######", "##....", "######", "##..##", "######"],
        '7' => &["######", "....##", "....##", "....##", "....##"],
        '8' => &["######", "##..##", "######", "##..##", "######"],
        '9' => &["######", "##..##", "######", "....##", "######"],
        _ => &["..", "..", "..", "..", "##"],
    }
}

#[rustfmt::skip]
fn tall_digit(letter: char) -> &'static [&'static str] {
    match letter {
        '0' => &[".########.", "##......##", "##......##", "##......##", "##......##", "##......##", "##......##", "##......##", ".########."],
        '1' => &["..####", "######", "....##", "....##", "....##", "....##", "....##", "....##", "....##"],
        '2' => &["#########.", "........##", "........##", "........##", ".########.", "##........", "##........", "##........", "##########"],
        '3' => &["#########.", "........##", "........##", "........##", "..#######.", "........##", "........##", "........##", "#########."],
        '4' => &["##......##", "##......##", "##......##", "##......##", ".#########", "........##", "........##", "........##", "........##"],
        '5' => &["##########", "##........", "##........", "##........", "#########.", "........##", "........##", "........##", "#########."],
        '6' => &[".#########", "##........", "##........", "##........", "#########.", "##......##", "##......##", "##......##", ".########."],
        '7' => &["##########", "........##", "........##", "......##..", "......##..", "....##....", "....##....", "....##....", "....##...."],
        '8' => &[".########.", "##......##", "##......##", "##......##", ".########.", "##......##", "##......##", "##......##", ".########."],
        '9' => &[".########.", "##......##", "##......##", "##......##", ".#########", "........##", "........##", "........##", ".########."],
        _ => &["..", "..", "..", "..", "..", "..", "..", "..", "##"],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Depth;

    fn picture(width: u16, height: u16, draw: impl FnOnce(&mut Paint)) -> Buffer {
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
        let theme = Theme::load("dark", None, Depth::Full).0;
        let (mut motion, mut spots) = (Motion::new(false), Vec::new());
        draw(&mut Paint { buffer: &mut buffer, theme: &theme, motion: &mut motion, spots: &mut spots, mouse: None });
        buffer
    }

    fn rows(buffer: &Buffer) -> Vec<String> {
        let row = |y| (0..buffer.area.width).map(|x| buffer[(x, y)].symbol()).collect();
        (0..buffer.area.height).map(row).collect()
    }

    #[test]
    fn digits_come_in_two_sizes() {
        let small = picture(8, 3, |paint| assert_eq!(paint.digits(0, 0, 3, "41", Style::new()), 8));
        assert_eq!(rows(&small), ["█ █ ▀█  ", "▀▀█  █  ", "  ▀ ▀▀▀ "]);
        let tall = picture(10, 5, |paint| assert_eq!(paint.digits(0, 0, 5, "7.", Style::new()), 8));
        assert_eq!(rows(&tall), ["▀▀▀▀█     ", "   ▄▀     ", "  ▄▀      ", "  █       ", "  ▀   ▀   "]);
    }

    #[test]
    fn a_bar_has_exact_edges() {
        let color = Rgb(1, 2, 3);
        let picture = picture(6, 1, |paint| paint.fill(0, 0.5, 4.25, color));
        assert_eq!(rows(&picture), ["▌   ▎ "]);
        assert!(picture[(0, 0)].modifier.contains(Modifier::REVERSED));
        assert_eq!(picture[(1, 0)].bg, color.into());
        assert_eq!(picture[(4, 0)].fg, color.into());
        assert_eq!(picture[(5, 0)].bg, Color::Reset);
    }

    #[test]
    fn a_column_covers_only_a_part_of_the_one_behind_it() {
        let (back, front) = (Rgb(1, 2, 3), Rgb(4, 5, 6));
        let mut picture = picture(1, 3, |paint| {
            paint.column(Rect::new(0, 0, 1, 3), 0, 2.25, |_| back);
            paint.column(Rect::new(0, 0, 1, 3), 0, 0.5, |_| front);
        });
        assert_eq!(rows(&picture), ["▂", "█", "▄"]);
        assert_eq!((picture[(0, 2)].fg, picture[(0, 2)].bg), (front.into(), back.into()));
        assert_eq!((picture[(0, 0)].fg, picture[(0, 0)].bg), (back.into(), Color::Reset));
        // Without colors, the block must not become its opposite.
        Theme::load("dark", None, Depth::None).0.finish(&mut picture);
        assert!(!picture[(0, 2)].modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn the_rows_of_a_large_bar_have_the_same_edges() {
        let picture = picture(6, 3, |paint| paint.bar(0, 0.6, 4.4, Rgb(1, 2, 3)));
        assert_eq!(rows(&picture), ["▗▄▄▄▖ ", "▌   ▌ ", "▝▀▀▀▘ "]);
    }

    #[test]
    fn a_text_breaks_between_words() {
        assert_eq!(wrap("one two three", 8), ["one two ", "three"]);
        assert_eq!(wrap("one two", 7), ["one two"]);
        assert_eq!(wrap("a ValueError", 6), ["a ", "ValueE", "rror"]);
        assert_eq!(wrap("", 6), [""]);
        assert_eq!(wrap_in("one two three four", 8, 2), ["one two ", "three four"]);
        assert_eq!(wrap_in("one two three", 8, 2), ["one two ", "three"]);
        assert_eq!(wrap_in("one two three", 8, 1), ["one two three"]);
        assert!(wrap_in("one", 8, 0).is_empty());
    }

    #[test]
    fn a_long_name_keeps_its_end_and_a_long_sentence_its_start() {
        assert_eq!(shorten("Qwen3.6-35B-A3B-8bit", 20, 5), "Qwen3.6-35B-A3B-8bit");
        assert_eq!(shorten("Qwen3.6-35B-A3B-8bit", 16, 5), "Qwen3.6-35…-8bit");
        assert_eq!(shorten("Qwen3.6-35B", 6, 5), "Qwen3…");
        assert_eq!(shorten("ab", 1, 5), "…");
        assert_eq!(shorten("The disk has 3.1 GB free.", 16, 0), "The disk has 3.…");
    }
}
