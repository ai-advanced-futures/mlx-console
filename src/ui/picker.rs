//! The list of models: on this Mac, in download, and on Hugging Face.

use super::column::{below, progress};
use super::paint::{Paint, wrap};
use super::stage::{Fit, Trial, fit};
use super::{Action, words};
use crate::proto::{Download, Found, Model, Order, Role, State, short_name};
use ratatui::layout::Rect;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

/// The search starts after this pause, not at each letter.
const PAUSE: Duration = Duration::from_millis(400);

/// The titles of the groups, in their order.
const LOADS: &str = "Downloads";
const HERE: &str = "On this Mac";
const THERE: &str = "On Hugging Face";
const GROUPS: [&str; 3] = [LOADS, HERE, THERE];

#[derive(Default)]
pub struct Picker {
    pub text: String,
    /// The selected row, as the user saw it last. `None` when the user typed a text after that.
    selected: Option<Mark>,
    /// The place of the selected row. It counts when the list does not have this row anymore.
    at: usize,
    scroll: usize,
    /// The time of the next search.
    search: Option<Instant>,
    /// The answer to a search: its text, the models, and the problem.
    found: Option<(String, Vec<Found>, Option<String>)>,
    question: Option<Question>,
}

/// What Enter does with a row, and its model. The list can change before the user presses Enter.
pub type Mark = (&'static str, String);

/// Something that needs a second Enter, after the user reads the reason.
struct Question {
    model: String,
    text: String,
    /// What Enter does, and what Escape does.
    answers: [&'static str; 2],
    order: Order,
    is_shown: bool,
}

enum Row {
    /// Use no model.
    Nothing,
    Load(Download),
    Here(Model),
    There(Found),
}

impl Row {
    fn id(&self) -> &str {
        match self {
            Row::Nothing => "",
            Row::Load(download) => &download.model,
            Row::Here(model) => &model.id,
            Row::There(found) => &found.id,
        }
    }

    fn needs(&self) -> u64 {
        match self {
            Row::Nothing => 0,
            Row::Load(download) => download.size,
            Row::Here(model) => model.needs(),
            Row::There(found) => found.size,
        }
    }

    fn group(&self) -> &'static str {
        match self {
            Row::Load(_) => LOADS,
            Row::Here(_) | Row::Nothing => HERE,
            Row::There(_) => THERE,
        }
    }

    /// What Enter does.
    fn verb(&self) -> &'static str {
        match self {
            Row::Load(download) if download.stopped => "continue the download",
            Row::Load(_) => "stop the download",
            Row::There(_) => "download and use",
            Row::Here(_) | Row::Nothing => "use",
        }
    }

    fn mark(&self) -> Mark {
        (self.verb(), self.id().to_string())
    }
}

impl Picker {
    /// The list opens: the model in use is the selected one.
    pub fn open(&mut self, state: &State, role: Role) {
        *self = Picker { found: self.found.take().filter(|(text, ..)| text.is_empty()), ..Picker::default() };
        self.search = Some(Instant::now());
        let model = state.desk(role).model.as_deref();
        let rows = self.rows(state, role);
        self.mark(&rows, rows.iter().position(|row| Some(row.id()) == model).unwrap_or(0));
    }

    /// The place of the selected row.
    fn at(&self, rows: &[Row]) -> usize {
        let place = self.selected.as_ref().and_then(|mark| {
            // A model that is now on this Mac has another row, but it is the same model.
            rows.iter().position(|row| row.mark() == *mark).or(rows.iter().position(|row| row.id() == mark.1))
        });
        place.unwrap_or(self.at.min(rows.len().saturating_sub(1)))
    }

    /// Selects a row.
    fn mark(&mut self, rows: &[Row], at: usize) {
        self.at = at;
        self.selected = rows.get(at).map(Row::mark);
        self.question.take_if(|question| rows.get(at).is_none_or(|row| row.id() != question.model));
    }

    /// Selects the row under the mouse. False if the list does not have it anymore.
    pub fn select(&mut self, state: &State, role: Role, mark: &Mark) -> bool {
        let rows = self.rows(state, role);
        let at = rows.iter().position(|row| row.mark() == *mark);
        at.inspect(|at| self.mark(&rows, *at)).is_some()
    }

    /// True if the name has all words that the user typed.
    fn matches(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.text.to_lowercase().split_whitespace().all(|word| name.contains(word))
    }

    fn rows(&self, state: &State, role: Role) -> Vec<Row> {
        let downloads =
            state.downloads.iter().filter(|download| download.role == role && self.matches(&download.model));
        let here = state.models.iter().filter(|model| model.role == role && self.matches(&model.id));
        let nothing = state.desk(role).model.is_some() && self.text.trim().is_empty();
        let is_known =
            |id: &str| state.model(id).is_some() || state.downloads.iter().any(|download| download.model == id);
        // Until the answer to this text is here, the old answer can have models with other names.
        let there = self.found.iter().flat_map(|(text, models, _)| {
            let is_new = text == self.text.trim();
            models.iter().filter(move |found| is_new || self.matches(&found.id))
        });
        let there = there.filter(|found| !is_known(&found.id));
        downloads
            .cloned()
            .map(Row::Load)
            .chain(here.cloned().map(Row::Here))
            .chain(nothing.then_some(Row::Nothing))
            .chain(there.cloned().map(Row::There))
            .collect()
    }

    pub fn edit(&mut self, edit: impl FnOnce(&mut String)) {
        edit(&mut self.text);
        (self.selected, self.at, self.question) = (None, 0, None);
        self.search = Some(Instant::now() + PAUSE);
    }

    /// Selects another row.
    pub fn go(&mut self, steps: isize, state: &State, role: Role) {
        let rows = self.rows(state, role);
        self.mark(&rows, self.at(&rows).saturating_add_signed(steps).min(rows.len().saturating_sub(1)));
    }

    /// The search that is due now.
    pub fn search(&mut self, role: Role) -> Option<Order> {
        self.search.take_if(|time| *time <= Instant::now())?;
        Some(Order::Search { role, text: self.text.trim().to_string() })
    }

    pub fn is_searching(&self) -> bool {
        self.search.is_some() || self.found.as_ref().is_none_or(|(text, ..)| text != self.text.trim())
    }

    pub fn take(&mut self, text: String, models: Vec<Found>, problem: Option<String>) {
        if text == self.text.trim() {
            self.found = Some((text, models, problem));
        }
    }

    /// The model of the selected row, to show its place in the memory.
    pub fn trial(&self, state: &State, role: Role) -> Option<Trial> {
        let rows = self.rows(state, role);
        let row = rows.get(self.at(&rows))?;
        let is_used = state.desk(role).model.as_deref() == Some(row.id()) && state.desk(role).memory > 0;
        let needs = row.needs();
        (!is_used).then(|| Trial { role, name: row.id().to_string(), needs, fit: fit(state, role, needs) })
    }

    /// Enter: what the server must do. `None` if there is a question first.
    pub fn choose(&mut self, state: &State, role: Role) -> Option<Order> {
        if self.question.is_some() {
            return self.question.take_if(|question| question.is_shown).map(|question| question.order);
        }
        let rows = self.rows(state, role);
        let row = rows.get(self.at(&rows))?;
        let is_seen = match &self.selected {
            Some(mark) => *mark == row.mark(),
            // A name and Enter in one moment: this is safe for a model on this Mac only.
            None => !matches!(row, Row::There(_)),
        };
        if !is_seen {
            return None;
        }
        let id = row.id().to_string();
        let mut risks = Vec::new();
        if matches!(row, Row::There(_) | Row::Here(_)) && fit(state, role, row.needs()) == Fit::TooLarge {
            risks.push("This model is too large for this Mac, so it can fail.".to_string());
        }
        if let Row::There(found) = row {
            if found.gated {
                risks.push(format!("The owner asks for a login. First accept the terms at huggingface.co/{id}."));
            }
            if found.own_program {
                let owner = id.split('/').next().unwrap_or_default();
                risks.push("This model contains its own program, and it will run on your Mac.".into());
                risks.push(format!("Do you trust {owner}?"));
            }
        }
        let order = match row {
            Row::Nothing => Order::Choose { role, model: None },
            Row::Here(_) => Order::Choose { role, model: Some(id.clone()) },
            Row::Load(download) if !download.stopped => Order::StopDownload { model: id.clone() },
            Row::Load(_) | Row::There(_) => Order::Download { role, model: id.clone() },
        };
        if risks.is_empty() {
            return Some(order);
        }
        let yes = if matches!(row, Row::There(_)) { "download it" } else { "use it" };
        self.ask(id, format!("{} Press enter again to {yes}.", risks.join(" ")), [yes, "back"], order);
        None
    }

    /// Delete: asks if a stopped download must go away.
    pub fn remove(&mut self, state: &State, role: Role) {
        if let Some(download) = self.stopped(state, role) {
            let text = format!(
                "This removes {} of {} from this Mac. Press enter to remove the download, or esc to keep it.",
                words::memory(download.done),
                words::memory(download.total)
            );
            let order = Order::ForgetDownload { model: download.model.clone() };
            self.ask(download.model, text, ["remove the download", "keep it"], order);
        }
    }

    fn ask(&mut self, model: String, text: String, answers: [&'static str; 2], order: Order) {
        self.question = Some(Question { model, text, answers, order, is_shown: false });
    }

    /// The stopped download that is selected.
    fn stopped(&self, state: &State, role: Role) -> Option<Download> {
        let mut rows = self.rows(state, role);
        match (!rows.is_empty()).then(|| rows.swap_remove(self.at(&rows)))? {
            Row::Load(download) if download.stopped => Some(download),
            _ => None,
        }
    }

    pub fn has_question(&self) -> bool {
        self.question.is_some()
    }

    /// Escape: closes the question. False if there is none.
    pub fn close_question(&mut self) -> bool {
        self.question.take().is_some()
    }

    /// The keys that are useful now.
    pub fn hints(&self, state: &State, role: Role) -> Vec<(String, &'static str, Action)> {
        let enter = |verb| ("enter".to_string(), verb, Action::Choose);
        let back = |verb| ("esc".to_string(), verb, Action::Back);
        if let Some(question) = &self.question {
            return vec![enter(question.answers[0]), back(question.answers[1])];
        }
        let rows = self.rows(state, role);
        let mut hints: Vec<_> = rows.get(self.at(&rows)).map(|row| enter(row.verb())).into_iter().collect();
        // With a text, the key with this name on a Mac removes a letter.
        if self.text.is_empty() && self.stopped(state, role).is_some() {
            hints.push(("delete".into(), "remove the download", Action::Remove));
        }
        hints.push(back("back"));
        hints
    }

    pub fn draw(&mut self, paint: &mut Paint, area: Rect, state: &State, role: Role, is_focused: bool) {
        // In a very wide column, a name and its numbers stay near each other.
        let area = Rect { width: area.width.min(96), ..area };
        let theme = paint.theme;
        let color = theme.role(role);
        let x = paint.text(area.x, area.y, 2, "› ", theme.ink(color));
        match self.text.is_empty() {
            true => {
                let hint = "Type a name to search on Hugging Face";
                paint.text(x + 1, area.y, area.width - 3, hint, theme.quiet());
                if is_focused {
                    paint.text(x, area.y, 1, "▏", theme.normal());
                }
            }
            false => {
                // The end of a long text is where the user types.
                let mut shown = self.text.as_str();
                while shown.width() > usize::from(area.width) - 3 {
                    shown = &shown[shown.chars().next().map_or(1, char::len_utf8)..];
                }
                let end = paint.text(x, area.y, area.width - 3, shown, theme.normal());
                paint.text(end, area.y, 1, "▏", theme.normal());
            }
        }

        let rows = self.rows(state, role);
        let mut area = below(area, if area.height > 8 { 2 } else { 1 });
        let bottom = area.bottom();
        // A question, or the problem of the selected download, is below the list.
        let note = match (&mut self.question, rows.get(self.at)) {
            (Some(question), _) => {
                question.is_shown = true;
                Some((question.text.clone(), theme.warning))
            }
            (None, Some(Row::Load(download))) => {
                let color = if download.stopped { theme.error } else { theme.warning };
                download.problem.as_ref().map(|problem| (words::sentence(problem), color))
            }
            _ => None,
        };
        let note = note.map(|(text, color)| (wrap(&text, area.width.into()), color));
        if let Some((lines, _)) = &note {
            // One row stays for the model.
            let height = (lines.len() as u16).min(area.height.saturating_sub(1));
            area.height -= height + u16::from(area.height > height + 2);
        }
        enum Line<'a> {
            Gap,
            Title(&'static str),
            Row(usize),
            /// A model on this Mac that cannot run, and the reason.
            LeftOut(&'a str, &'a str),
        }
        let mut lines = Vec::new();
        for group in GROUPS {
            let members = rows.iter().enumerate().filter(|(_, row)| row.group() == group);
            let mut part: Vec<Line> = members.map(|(at, _)| Line::Row(at)).collect();
            if group == HERE && !self.text.trim().is_empty() {
                let left_out = state.left_out.iter().map(|model| model.split_once(": ").unwrap_or((model, "")));
                part.extend(left_out.filter(|(id, _)| self.matches(id)).map(|(id, reason)| Line::LeftOut(id, reason)));
            }
            if part.is_empty() && group != THERE {
                continue;
            }
            lines.extend((!lines.is_empty()).then_some(Line::Gap));
            lines.push(Line::Title(group));
            lines.extend(part);
        }
        let height = area.height as usize;
        let selected = lines.iter().position(|line| matches!(line, Line::Row(at) if *at == self.at)).unwrap_or(0);
        // The title of the first group stays in view with its first row.
        let first = if selected <= 1 { 0 } else { selected };
        self.scroll = self.scroll.min(first).max((selected + 1).saturating_sub(height));
        self.scroll = self.scroll.min(lines.len().saturating_sub(height));
        for (y, line) in (area.y..area.bottom()).zip(&lines[self.scroll..]) {
            let row = Rect { y, height: 1, ..area };
            match line {
                Line::Gap => {}
                Line::Title(title) => {
                    let end = paint.text(area.x, y, area.width, title, theme.quiet());
                    if *title == THERE {
                        let problem = self.found.as_ref().and_then(|(.., problem)| problem.as_deref());
                        let is_empty = !rows.iter().any(|row| matches!(row, Row::There(_)));
                        let (text, style) = match problem {
                            _ if self.is_searching() => ("searches", theme.quiet()),
                            Some(problem) => (problem, theme.ink(theme.warning)),
                            None if is_empty => ("no other models", theme.quiet()),
                            None => ("", theme.quiet()),
                        };
                        paint.text(end + 2, y, area.right().saturating_sub(end + 2), text, style);
                    }
                }
                Line::LeftOut(id, reason) => {
                    let end = paint.name(area.x + 4, y, area.width - 4, short_name(id), theme.quiet());
                    paint.text(end + 2, y, area.right().saturating_sub(end + 2), reason, theme.quiet());
                }
                Line::Row(at) => {
                    paint.spot(row, Action::Pick(role, rows[*at].mark()));
                    let is_selected = *at == self.at && is_focused;
                    draw_row(paint, row, &rows[*at], state, role, is_selected);
                }
            }
        }
        paint.mark(area, lines.len(), self.scroll);
        if let Some((text, color)) = &note {
            let end = area.y + area.height.min(lines.len() as u16);
            let start = end + u16::from(end + (text.len() as u16) < bottom);
            for (y, line) in (start..bottom).zip(text) {
                paint.text(area.x, y, area.width, line, theme.ink(*color));
            }
        }
    }
}

fn draw_row(paint: &mut Paint, area: Rect, row: &Row, state: &State, role: Role, is_selected: bool) {
    let theme = paint.theme;
    let color = theme.role(role);
    if let Row::Load(download) = row {
        progress(paint, Rect { x: area.x + 2, width: area.width - 2, ..area }, download, color);
        if is_selected {
            paint.text(area.x, area.y, 1, "▌", theme.ink(color));
        }
        return;
    }
    // Weak text is hard to read on the color of the selected row.
    let quiet = if is_selected { theme.normal() } else { theme.quiet() };
    if is_selected {
        paint.fill_cells(area, theme.tint(color, 0.2));
        paint.text(area.x, area.y, 1, "▌", theme.ink(color));
    }
    let id = row.id();
    let end = area.right() - 1;
    let mut left = end;
    if !matches!(row, Row::Nothing) {
        let last = match row {
            Row::Here(model) if model.measured.speed > 0.0 => {
                format!("{} tokens/s", words::speed(model.measured.speed))
            }
            Row::Here(model) if model.measured.decision > 0.0 => words::time(model.measured.decision as u64),
            Row::There(found) => format!("{} downloads", words::about(found.downloads)),
            _ => String::new(),
        };
        if area.width >= 62 {
            paint.text_right(end, area.y, 15, &last, quiet);
            left -= 17;
        }
        if state.machine.memory > 0 {
            let (text, style) = match fit(state, role, row.needs()) {
                Fit::Fits => ("fits", quiet),
                Fit::Tight => ("tight", theme.ink(theme.warning)),
                Fit::TooLarge => ("too large", theme.ink(theme.error)),
            };
            paint.text_right(left, area.y, 9, text, style);
            left -= 11;
        }
        paint.text_right(left, area.y, 8, &words::memory(row.needs()), theme.normal());
        left -= 10;
    }
    let is_used = state.desk(role).model.as_deref() == Some(id);
    if is_used {
        paint.text(area.x + 2, area.y, 1, "●", theme.ink(color));
    }
    let start = area.x + 4;
    let style = if is_selected { theme.strong() } else { theme.normal() };
    let name = if id.is_empty() { "No model" } else { short_name(id) };
    let after = paint.name(start, area.y, left.saturating_sub(start), name, style);
    // A short part of the owner is better than none.
    let room = left.saturating_sub(after + 2);
    if let Some((owner, _)) = id.split_once('/')
        && room >= 6
    {
        paint.text(after + 2, area.y, room, owner, quiet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Measured;

    const ROLE: Role = Role::Inference;

    fn model(id: &str) -> Model {
        Model { id: id.into(), role: ROLE, size: 1, own_program: false, measured: Measured::default() }
    }

    fn found(id: &str) -> Found {
        Found { id: id.into(), role: ROLE, size: 1, downloads: 1, own_program: false, gated: false }
    }

    fn download(id: &str, stopped: bool) -> Download {
        Download {
            model: id.into(),
            role: ROLE,
            size: 1,
            own_program: false,
            total: 10,
            done: 5,
            rate: 0.0,
            stopped,
            problem: None,
        }
    }

    impl Picker {
        /// The model of the selected row, and the one in the question.
        pub fn models(&self) -> [Option<&str>; 2] {
            let selected = self.selected.as_ref().map(|(_, model)| model.as_str());
            [selected, self.question.as_ref().map(|question| question.model.as_str())]
        }
    }

    /// A list with two models on this Mac, and two models on Hugging Face.
    fn list() -> (State, Picker) {
        let state = State { models: vec![model("a/one"), model("a/two")], ..State::default() };
        let mut picker = Picker::default();
        picker.open(&state, ROLE);
        picker.take(String::new(), vec![found("b/three"), found("b/four")], None);
        (state, picker)
    }

    fn download_order(id: &str) -> Option<Order> {
        Some(Order::Download { role: ROLE, model: id.into() })
    }

    #[test]
    fn the_selection_stays_on_its_model() {
        let (mut state, mut picker) = list();
        picker.go(2, &state, ROLE);
        state.models.insert(0, model("a/new"));
        assert_eq!(picker.choose(&state, ROLE), download_order("b/three"));
        // The download starts, and then the model is on this Mac.
        state.downloads.push(download("b/three", false));
        assert_eq!(picker.rows(&state, ROLE)[picker.at(&picker.rows(&state, ROLE))].id(), "b/three");
        state.downloads.clear();
        state.models.push(model("b/three"));
        picker.go(0, &state, ROLE);
        assert_eq!(picker.choose(&state, ROLE), Some(Order::Choose { role: ROLE, model: Some("b/three".into()) }));
    }

    #[test]
    fn enter_does_only_what_the_user_saw() {
        let (mut state, mut picker) = list();
        picker.go(2, &state, ROLE);
        // Another screen started this download, so Enter would stop it.
        state.downloads.push(download("b/three", false));
        assert_eq!(picker.choose(&state, ROLE), None);
        picker.go(0, &state, ROLE);
        assert_eq!(picker.choose(&state, ROLE), Some(Order::StopDownload { model: "b/three".into() }));
        // The selected model is gone, so another one has its place.
        state.downloads.clear();
        picker.take(String::new(), vec![found("b/four")], None);
        assert_eq!(picker.choose(&state, ROLE), None);
        assert!(!picker.select(&state, ROLE, &("use", "a/none".into())));

        // A model on this Mac needs no look, but a download does.
        picker.edit(|text| text.push_str("two"));
        assert_eq!(picker.choose(&state, ROLE), Some(Order::Choose { role: ROLE, model: Some("a/two".into()) }));
        picker.edit(|text| *text = "four".into());
        assert_eq!(picker.choose(&state, ROLE), None);
        picker.go(0, &state, ROLE);
        assert_eq!(picker.choose(&state, ROLE), download_order("b/four"));
    }

    #[test]
    fn the_question_has_all_risks() {
        let (mut state, mut picker) = list();
        (state.machine.memory, state.machine.limit) = (100, 75);
        let large = Found { size: 80, own_program: true, gated: true, ..found("b/large") };
        picker.take(String::new(), vec![large], None);
        picker.go(2, &state, ROLE);
        assert_eq!(picker.choose(&state, ROLE), None);
        let text = &picker.question.as_ref().unwrap().text;
        for part in ["too large", "huggingface.co/b/large", "Do you trust b? Press enter again to download it."] {
            assert!(text.contains(part), "{text}");
        }
    }

    #[test]
    fn a_question_must_be_on_the_screen_before_its_answer() {
        let (mut state, mut picker) = list();
        state.downloads = vec![download("b/three", true)];
        picker.open(&state, ROLE);
        picker.remove(&state, ROLE);
        assert_eq!((picker.has_question(), picker.choose(&state, ROLE)), (true, None));
        picker.question.as_mut().unwrap().is_shown = true;
        // Another row has no question.
        picker.go(1, &state, ROLE);
        assert!(!picker.has_question());
        picker.go(-1, &state, ROLE);
        picker.remove(&state, ROLE);
        picker.question.as_mut().unwrap().is_shown = true;
        assert_eq!(picker.choose(&state, ROLE), Some(Order::ForgetDownload { model: "b/three".into() }));
        assert!(!picker.has_question());
        // A download that runs cannot go away.
        state.downloads = vec![download("b/three", false)];
        picker.remove(&state, ROLE);
        assert!(!picker.has_question());
    }
}
