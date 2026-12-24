//! The log of one role, in its column.

use super::paint::{Paint, wrap};
use crate::proto::Role;
use ratatui::layout::Rect;

const LINES: usize = 2000;

#[derive(Default)]
pub struct LogView {
    /// The role whose log the server sends.
    pub role: Option<Role>,
    lines: Vec<String>,
    /// The number of lines that came after the last picture.
    new: usize,
    /// The number of rows below the screen. 0 follows the newest line.
    pub up: usize,
}

impl LogView {
    pub fn of(role: Role) -> LogView {
        LogView { role: Some(role), ..LogView::default() }
    }

    pub fn take(&mut self, role: Role, fresh: bool, lines: Vec<String>) {
        if self.role != Some(role) {
            return;
        }
        if fresh {
            self.lines.clear();
        }
        self.new += lines.len();
        self.lines.extend(lines);
        let old = self.lines.len().saturating_sub(LINES);
        self.lines.drain(..old);
    }

    pub fn go(&mut self, rows: isize) {
        self.up = self.up.saturating_add_signed(rows);
    }

    pub fn draw(&mut self, paint: &mut Paint, area: Rect) {
        let theme = paint.theme;
        let (width, height) = (area.width.saturating_sub(2) as usize, area.height as usize);
        if self.up > 0 {
            // The rows do not move while the user reads them.
            self.up += self.lines.iter().rev().take(self.new).map(|line| wrap(line, width).len()).sum::<usize>();
        }
        self.new = 0;
        let mut rows: Vec<(String, bool)> = Vec::new();
        for line in self.lines.iter().rev() {
            let is_error = line.contains("Error") || line.contains("failed");
            let parts = wrap(line, width).into_iter().enumerate();
            let parts = parts.map(|(at, part)| (if at == 0 { part } else { format!("  {part}") }, is_error));
            rows.extend(parts.collect::<Vec<_>>().into_iter().rev());
            if rows.len() >= height + self.up {
                break;
            }
        }
        self.up = self.up.min(rows.len().saturating_sub(height));
        let shown: Vec<_> = rows.iter().skip(self.up).take(height).rev().collect();
        for (y, (row, is_error)) in (area.y..).zip(&shown) {
            let style = if *is_error { theme.ink(theme.error) } else { theme.quiet() };
            paint.text(area.x, y, area.width, row, style);
        }
        if shown.is_empty() {
            paint.text(area.x, area.y, area.width, "The log is empty.", theme.quiet());
        }
    }
}
