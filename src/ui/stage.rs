//! The memory of the Mac as one bar: the two models, the other apps, and the free part.

use super::paint::Paint;
use super::theme::Rgb;
use super::words;
use crate::proto::{Role, State, Status, short_name};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

/// A model that the user looks at in the list. The bar shows the place that it needs.
#[derive(Clone, Debug, PartialEq)]
pub struct Trial {
    pub role: Role,
    pub name: String,
    pub needs: u64,
    pub fit: Fit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    Fits,
    /// macOS makes room, and other apps can become slow.
    Tight,
    /// The GPU cannot hold it together with the other model.
    TooLarge,
}

/// Tells if a model fits next to the model of the other role.
pub fn fit(state: &State, role: Role, needs: u64) -> Fit {
    let machine = &state.machine;
    let partner = place(state, role.other());
    if machine.memory == 0 {
        // The first values are not here yet.
        Fit::Fits
    } else if needs + partner > machine.limit {
        Fit::TooLarge
    } else if machine.others + partner + needs + machine.keep_free <= machine.memory {
        Fit::Fits
    } else {
        Fit::Tight
    }
}

/// The memory that a model has now, or will have when it is loaded.
fn place(state: &State, role: Role) -> u64 {
    let desk = state.desk(role);
    let loads = matches!(desk.status, Status::Preparing | Status::Loading(_));
    let model = desk.model.as_deref().and_then(|id| state.model(id)).filter(|_| loads);
    desk.memory.max(model.map_or(0, |model| model.needs()))
}

pub fn draw(paint: &mut Paint, area: Rect, state: &State, trial: Option<&Trial>) {
    let total = state.machine.memory;
    if total == 0 {
        // The first values are not here yet.
        return;
    }
    let (width, theme) = (f32::from(area.width), paint.theme);
    // Whole cells give the text in each block the same space at its left side.
    let cells = |bytes: u64| ((bytes as f64 / total as f64) as f32 * width).round();
    let mut start = 0.0;
    let mut models = 0;
    for role in Role::ALL {
        let desk = state.desk(role);
        let trial = trial.filter(|trial| trial.role == role);
        let (needs, now) = match trial {
            Some(trial) => (trial.needs, 0),
            None => (place(state, role), desk.memory),
        };
        models += needs;
        let color = match trial.map(|trial| trial.fit) {
            Some(Fit::TooLarge) => theme.error,
            _ => theme.role(role),
        };
        let name = trial.map_or(desk.model.as_deref().map_or("", short_name), |trial| short_name(&trial.name));
        let end = start + paint.motion.follow(("needs", role as usize), 0.0, cells(needs));
        let full = paint.motion.follow(("now", role as usize), 0.0, cells(now));
        // The edge of the full part is between two cells, because a letter can be on it.
        let full = (start + full).round().min(width);
        let block =
            Block { from: start, full, to: end.min(width), color, ghost: theme.tint(color, 0.3), is_model: true };
        block.draw(paint, area);
        block.label(paint, area, name, &words::memory(needs));
        start = end.min(width);
    }
    // When the models need more than the free memory, macOS takes it from the other apps.
    let others = state.machine.others.min(total.saturating_sub(models));
    let end = (start + paint.motion.follow(("others", 0), 0.0, cells(others))).min(width);
    let gray = theme.tint(theme.text, 0.2);
    let block = Block { from: start, full: end, to: end, color: gray, ghost: theme.back, is_model: false };
    block.draw(paint, area);
    block.label(paint, area, "Other apps", &words::memory(others));

    let gray = theme.tint(theme.text, 0.06);
    let block = Block { from: end, full: width, to: width, color: gray, ghost: theme.back, is_model: false };
    block.draw(paint, area);
    block.label(paint, area, "Free", &words::memory(total.saturating_sub(models + others)));
}

/// A part of the bar, in cells. The part from `from` to `full` is in memory now.
struct Block {
    from: f32,
    full: f32,
    to: f32,
    color: Rgb,
    ghost: Rgb,
    is_model: bool,
}

impl Block {
    fn draw(&self, paint: &mut Paint, area: Rect) {
        // A small gap keeps two blocks apart, also without colors.
        let to = if self.to < f32::from(area.width) { self.to - 0.5 } else { self.to };
        let left = f32::from(area.x);
        for (end, color) in [(to, self.ghost), (self.full.min(to), self.color)] {
            if end - self.from < 0.1 || color == self.ghost && self.full >= to {
                continue;
            }
            match area.height {
                3.. => paint.bar(area.y, left + self.from, left + end, color),
                _ => paint.fill(area.y, left + self.from, left + end, color),
            }
        }
    }

    fn label(&self, paint: &mut Paint, area: Rect, name: &str, size: &str) {
        let y = area.y + if area.height >= 3 { 1 } else { 0 };
        let from = area.x + self.from.round() as u16 + 1;
        let to = area.x + (self.to - 0.5).max(0.0).floor() as u16;
        let room = to.saturating_sub(from + 1);
        let theme = paint.theme;
        let (name_width, size_width) = (name.width() as u16, size.len() as u16);
        let mut at = from;
        if name_width <= room {
            // A short block has one space between the name and the size.
            at = paint.text(from, y, room, name, theme.strong())
                + if name_width + 2 + size_width <= room { 2 } else { 1 };
        }
        if at + size_width <= from + room {
            at = paint.text(at, y, size_width, size, theme.normal());
        }
        // Text on a strong color has the color of the background.
        for x in from..at {
            let is_strong = f32::from(x - area.x) + 0.5 < self.full && self.is_model;
            let ink = if is_strong { theme.back } else { theme.text };
            paint.buffer[(x, y)].set_fg(ink.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Machine;

    const GB: u64 = 1_000_000_000;

    /// 46 GB for other apps and 38 GB for the inference model leave 53 GB.
    fn state() -> State {
        let machine =
            Machine { memory: 137 * GB, others: 46 * GB, limit: 115 * GB, keep_free: 8 * GB, ..Machine::default() };
        let mut state = State { machine, ..State::default() };
        state.inference.memory = 38 * GB;
        state.inference.status = Status::Ready;
        state
    }

    #[test]
    fn a_model_fits_when_the_other_apps_keep_their_memory() {
        let state = state();
        assert_eq!(fit(&state, Role::System1, 45 * GB), Fit::Fits);
        assert_eq!(fit(&state, Role::System1, 46 * GB), Fit::Tight);
        assert_eq!(fit(&state, Role::System1, 77 * GB), Fit::Tight);
        assert_eq!(fit(&state, Role::System1, 78 * GB), Fit::TooLarge);
    }

    #[test]
    fn a_new_model_takes_the_place_of_the_old_one() {
        let state = state();
        assert_eq!(fit(&state, Role::Inference, 83 * GB), Fit::Fits);
        assert_eq!(fit(&state, Role::Inference, 84 * GB), Fit::Tight);
    }
}
