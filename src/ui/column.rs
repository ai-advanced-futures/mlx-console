//! The column of one role: its model, how fast it is, and its requests.

use super::paint::{Paint, wrap, wrap_in};
use super::theme::Rgb;
use super::{Action, words};
use crate::config::KeyMap;
use crate::proto::{Call, Desk, Download, End, Role, State, Status, short_name};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

/// The room for the numbers at the right side of a chart.
const AXIS: u16 = 7;

pub struct Column<'a> {
    pub role: Role,
    pub state: &'a State,
    pub keys: &'a KeyMap,
    pub has_mouse: bool,
    pub is_focused: bool,
    /// The Unix time in milliseconds.
    pub now: u64,
}

/// The request that the user looks at, and the first row of the list.
#[derive(Default)]
pub struct Look {
    pub call: Option<u64>,
    pub scroll: usize,
}

/// A large number with its unit and a note.
struct Number {
    digits: String,
    unit: String,
    note: String,
}

impl Column<'_> {
    fn desk(&self) -> &Desk {
        self.state.desk(self.role)
    }

    pub fn draw(&self, paint: &mut Paint, area: Rect, look: &mut Look) {
        let (status, color) = self.status(paint);
        let mut body = self.header(paint, area, &status, color);
        if let Some(download) = self.download()
            && body.height > 1
        {
            let row = Rect { height: 1, ..below(body, u16::from(body.height > 5)) };
            progress(paint, row, download, paint.theme.role(self.role));
            body = row_after(body, row);
            // Without a model, `message` tells the problem.
            if self.desk().status != Status::Empty
                && let Some(problem) = &download.problem
            {
                let color = if download.stopped { paint.theme.error } else { paint.theme.warning };
                for line in wrap_in(&words::sentence(problem), body.width.into(), body.height.min(3).into()) {
                    paint.text(body.x, body.y, body.width, &line, paint.theme.ink(color));
                    body = below(body, 1);
                }
            }
        }
        let body = below(body, u16::from(body.height > 6));
        // A wide and short column has the chart beside the number.
        let beside = body.height < 20 && body.width >= 84;
        let height = match body.height {
            22.. => 5,
            12.. if beside => 5,
            8.. => 3,
            // The list has no room, so the chart takes it.
            short if beside => short,
            short => short.min(3),
        };
        let band = Rect { height, ..body };
        let mut rest = below(body, height + 1);
        let chart = match beside {
            true => Rect { x: body.x + 50, width: body.width - 50, ..band },
            false => {
                let height = if rest.height < 7 { rest.height } else { (rest.height * 2 / 5).clamp(3, 12) };
                let chart = Rect { height, ..rest };
                rest = below(rest, height + 1);
                chart
            }
        };

        let desk = self.desk();
        let number = match &desk.status {
            Status::Ready => self.number(paint, look, plot(chart)),
            Status::Loading(share) => Some(self.loading(paint, *share)),
            _ => return self.message(paint, body, look),
        };
        if let Some(number) = &number {
            large(paint, band, number);
        }
        if desk.calls.is_empty() && desk.running.is_empty() {
            let rows = if number.is_some() { height + 1 } else { 0 };
            return self.example(paint, below(body, rows));
        }
        self.chart(paint, chart, look);
        self.table(paint, rest, look);
    }

    /// Draws the name of the role, the model, and the addresses. Gives the area below.
    pub fn header(&self, paint: &mut Paint, area: Rect, status: &str, color: Rgb) -> Rect {
        let (desk, theme) = (self.desk(), paint.theme);
        let tall = area.height >= 14;
        let line = Rect { height: 1, ..area };
        paint.spot(area, Action::Focus(self.role));
        let title = if self.is_focused { theme.strong() } else { theme.normal() };
        let mut x = paint.text(area.x, area.y, area.width, self.role.title(), title);
        let mut status = status;
        if !tall && let Some(model) = &desk.model {
            let room = area.right().saturating_sub(x + 5);
            // In a narrow column, the name is more important than the number of requests.
            if usize::from(room) < status.len() + 8 {
                status = status.split(',').next().unwrap_or(status);
            }
            x = self.name(paint, Rect { x: x + 2, width: room.saturating_sub(status.len() as u16), ..line }, model);
        }
        let end = paint.text_right(area.right(), area.y, area.right() - x, status, theme.ink(color));
        let (rule, ink) = match self.is_focused {
            true => ("━", theme.role(self.role)),
            false => ("─", theme.faint),
        };
        let end = if status.is_empty() { end } else { end - 1 };
        for x in x + 1..end {
            paint.text(x, area.y, 1, rule, theme.ink(ink));
        }
        let mut rest = below(area, 1);
        if area.height < 3 {
            return rest;
        }
        if tall {
            match &desk.model {
                Some(model) => {
                    self.name(paint, Rect { height: 1, ..rest }, model);
                }
                None => {
                    paint.text(area.x, rest.y, area.width, "No model", theme.quiet());
                }
            }
            rest = below(rest, 1);
        }
        self.addresses(paint, rest)
    }

    fn name(&self, paint: &mut Paint, area: Rect, model: &str) -> u16 {
        let name = short_name(model);
        let area = Rect { width: area.width.min(name.width() as u16), ..area };
        let style = match paint.spot(area, Action::Open(self.role)) {
            true => paint.theme.strong().add_modifier(Modifier::UNDERLINED),
            false => paint.theme.strong(),
        };
        paint.name(area.x, area.y, area.width, name, style)
    }

    /// Draws each port that another program uses, and the addresses that give this model. Gives the area
    /// below. It has two rows or more, because the model list needs them.
    fn addresses(&self, paint: &mut Paint, area: Rect) -> Rect {
        let (desk, theme) = (self.desk(), paint.theme);
        let mut rest = area;
        for (port, program) in &desk.blocked {
            if rest.height <= 2 {
                return rest;
            }
            paint.text(rest.x, rest.y, rest.width, &format!("Port {port}: {program}"), theme.ink(theme.error));
            rest = below(rest, 1);
        }
        if rest.height <= 2 {
            return rest;
        }
        let mut x = area.x;
        for address in desk.open_addresses().chain(&desk.remote) {
            let width = address.width() as u16;
            if x + width > area.right() && x > area.x {
                break;
            }
            let spot = Rect { x, y: rest.y, width: width.min(area.right() - x), height: 1 };
            let style = match paint.spot(spot, Action::Copy(address.clone())) {
                true => theme.quiet().add_modifier(Modifier::UNDERLINED),
                false => theme.quiet(),
            };
            x = paint.text(x, rest.y, spot.width, address, style) + 3;
        }
        if x > area.x { below(rest, 1) } else { rest }
    }

    fn status(&self, paint: &Paint) -> (String, Rgb) {
        let (desk, theme) = (self.desk(), paint.theme);
        let text = match &desk.status {
            Status::Empty => String::new(),
            Status::Stopped => "stopped".into(),
            Status::Preparing => "prepares".into(),
            Status::Loading(_) => "loads".into(),
            Status::Stopping => "stops".into(),
            Status::Failed(_) => return ("does not run".into(), theme.error),
            Status::Ready => match (self.role, desk.running.len()) {
                (_, 0) => "ready".into(),
                (Role::System1, 1) => "decides".into(),
                (Role::System1, count) => format!("decides, {} in line", count - 1),
                (Role::Inference, count) => {
                    let has = |check: fn(&Call) -> bool| desk.running.iter().any(check);
                    let text = match (has(|call| call.first.is_some()), has(|call| call.reading.is_some())) {
                        (true, _) => "writes",
                        (_, true) => "reads",
                        // An answer in one piece does not tell what the model does.
                        _ => "works",
                    };
                    if count > 1 { format!("{text}, {count} requests") } else { text.into() }
                }
            },
        };
        (text, theme.muted)
    }

    fn loading(&self, paint: &mut Paint, share: f32) -> Number {
        let desk = self.desk();
        let share = paint.motion.follow(("share", self.role as usize), 0.0, share * 100.0);
        let needs = desk.model.as_deref().and_then(|id| self.state.model(id)).map_or(0, |model| model.needs());
        let note = format!("{} of {} in memory", words::memory(desk.memory), words::memory(needs.max(desk.memory)));
        Number { digits: format!("{share:.0}"), unit: "%".into(), note }
    }

    /// The number of the request that the user looks at, or the newest number.
    fn number(&self, paint: &mut Paint, look: &Look, plot: Rect) -> Option<Number> {
        let desk = self.desk();
        let model = desk.model.as_deref().and_then(|id| self.state.model(id));
        let measured = model.map(|model| model.measured).unwrap_or_default();
        let looked = look.call.and_then(|id| desk.calls.iter().find(|call| call.id == id));
        let last = desk.calls.iter().rev().find(|call| call.end == End::Done);
        let before = match measured.requests {
            0 => "measured when it started".to_string(),
            _ => "usual on this Mac".to_string(),
        };
        match self.role {
            Role::System1 => {
                let (took, note) = match (looked, last) {
                    (Some(call), _) => {
                        (call.took as f32, story(call, &words::count(call.questions as u64, "question")))
                    }
                    (None, Some(call)) => {
                        (call.took as f32, format!("last decision, usually {}", words::time(usual(desk))))
                    }
                    (None, None) if measured.decision > 0.0 => (measured.decision, before),
                    (None, None) => return None,
                };
                let shown = paint.motion.follow(("number", 0), 0.0, took);
                let (digits, unit) = words::large_time(shown.round() as u64);
                Some(Number { digits, unit: unit.into(), note })
            }
            Role::Inference => {
                let answer =
                    |call: &Call| format!("{} in {}", words::count(call.tokens_out, "token"), words::time(call.took));
                let running =
                    desk.running.iter().filter(|call| call.first.is_some()).max_by_key(|call| call.tokens_out);
                let mouse = paint.mouse.filter(|mouse| plot.contains(*mouse));
                let moment = mouse.and_then(|mouse| self.flow(plot).find(|(x, speed)| *x == mouse.x && *speed > 0.0));
                let (speed, note) = match (looked, running, last) {
                    _ if let Some((_, speed)) = moment => (speed, "at this moment".to_string()),
                    (Some(call), ..) => (call.speed, story(call, &answer(call))),
                    (None, Some(call), _) if desk.speed > 0.0 => {
                        (desk.speed, format!("{} so far", words::count(call.tokens_out, "token")))
                    }
                    (None, _, Some(call)) if call.speed > 0.0 => (call.speed, format!("last answer, {}", answer(call))),
                    _ if measured.speed > 0.0 => (measured.speed, before),
                    _ => return None,
                };
                let shown = paint.motion.follow(("number", 1), 0.0, speed);
                Some(Number { digits: words::speed(shown), unit: "tokens/s".into(), note })
            }
        }
    }

    /// Tells what happens when there is no number.
    fn message(&self, paint: &mut Paint, area: Rect, look: &mut Look) {
        let theme = paint.theme;
        let (keys, desk) = (self.keys, self.desk());
        let is_away = desk.model.as_deref().is_some_and(|id| self.state.model(id).is_none());
        let trouble = self.download().and_then(|download| Some((download.problem.as_ref()?, download.stopped)));
        let (head, color, text) = match (&desk.status, trouble) {
            (Status::Empty, Some((problem, true))) => (
                words::sentence(problem),
                theme.error,
                words::press(&[(&keys.choose, "see the list, and continue the download there")]),
            ),
            (Status::Empty, Some((problem, false))) => {
                (words::sentence(problem), theme.warning, "The download continues by itself.".to_string())
            }
            (Status::Empty, None) if desk.next.is_some() => {
                ("One moment".to_string(), theme.text, "The model starts when the download is complete.".to_string())
            }
            (Status::Empty, None) => (
                "Choose a model".to_string(),
                theme.text,
                match self.role {
                    Role::System1 => "This model makes fast decisions about a text: yes or no, a choice, or a score.",
                    Role::Inference => "This model writes text: answers, code, and summaries.",
                }
                .to_string(),
            ),
            (Status::Stopped, _) => {
                ("Stopped".to_string(), theme.text, words::press(&[(&keys.stop, "start the model")]))
            }
            (Status::Preparing, _) => (
                "Prepares the Python packages".to_string(),
                theme.text,
                "This happens one time. It needs an internet connection.".to_string(),
            ),
            (Status::Stopping, _) => ("Stops".to_string(), theme.text, "The memory becomes free.".to_string()),
            (Status::Failed(reason), _) if is_away => {
                (words::sentence(reason), theme.error, words::press(&[(&keys.choose, "choose a model")]))
            }
            (Status::Failed(reason), _) => (
                words::sentence(reason),
                theme.error,
                words::press(&[(&keys.restart, "try again"), (&keys.log, "read the log")]),
            ),
            (Status::Ready | Status::Loading(_), _) => return,
        };
        let strong = theme.ink(color).add_modifier(Modifier::BOLD);
        let mut lines: Vec<(String, Style)> = Vec::new();
        lines.extend(wrap_in(&head, area.width as usize, 4).into_iter().map(|line| (line, strong)));
        lines.extend(wrap(&text, area.width as usize).into_iter().map(|line| (line, theme.quiet())));
        if desk.status == Status::Empty && desk.next.is_none() && self.is_focused {
            lines.push((String::new(), theme.normal()));
            lines.push((words::press(&[(&keys.choose, "see the list")]), theme.normal()));
        }
        for (y, (line, style)) in (area.y..area.bottom()).zip(&lines) {
            paint.text(area.x, y, area.width, line, *style);
        }
        if !desk.calls.is_empty() {
            self.table(paint, below(area, lines.len() as u16 + 1), look);
        }
    }

    /// A request that the user can copy.
    fn example(&self, paint: &mut Paint, area: Rect) {
        let theme = paint.theme;
        if area.height < 3 || self.desk().status != Status::Ready {
            return;
        }
        let Some(address) = self.desk().open_addresses().next() else {
            let text = "No program can call this model. Stop the program that uses the port, or give the model \
                        another port in the settings.";
            for (y, line) in (area.y..area.bottom()).zip(wrap(text, area.width.into())) {
                paint.text(area.x, y, area.width, &line, theme.quiet());
            }
            return;
        };
        let command = match self.role {
            Role::System1 => format!(
                "curl {address}/v1/systemone -d '{{\"state\": \"It rains.\", \"questions\": \
                 {{\"wet\": {{\"type\": \"noul\", \"instructions\": \"Is the street wet?\"}}}}}}'"
            ),
            Role::Inference => format!(
                "curl {address}/v1/chat/completions -d '{{\"messages\": \
                 [{{\"role\": \"user\", \"content\": \"Write a poem about the sea.\"}}]}}'"
            ),
        };
        let title = if self.has_mouse {
            "No requests yet. Click this one to copy it:"
        } else {
            "No requests yet. Try this one:"
        };
        paint.text(area.x, area.y, area.width, title, theme.quiet());
        let lines = wrap(&command, area.width as usize);
        let spot = Rect { y: area.y + 1, height: (lines.len() as u16).min(area.height - 1), ..area };
        let is_on = paint.spot(spot, Action::Copy(command.clone()));
        let style = if is_on { theme.normal().add_modifier(Modifier::UNDERLINED) } else { theme.normal() };
        for (y, line) in (spot.y..area.bottom()).zip(&lines) {
            paint.text(area.x, y, area.width, line, style);
        }
    }

    /// The download that this role waits for, or one that runs.
    fn download(&self) -> Option<&Download> {
        let next = self.desk().next.as_ref();
        let mut downloads = self.state.downloads.iter().filter(|download| download.role == self.role);
        downloads.find(|download| Some(&download.model) == next || !download.stopped)
    }

    fn chart(&self, paint: &mut Paint, area: Rect, look: &mut Look) {
        if area.height == 0 {
            return;
        }
        let theme = paint.theme;
        let color = theme.role(self.role);
        let plot = plot(area);
        let height = f32::from(plot.height);
        let highest = match self.role {
            Role::System1 => self.bars(plot).iter().map(|bar| (bar.wait + bar.took) as f32).fold(0.0, f32::max),
            Role::Inference => self.flow(plot).map(|(_, speed)| speed).fold(0.0, f32::max),
        };
        let top = words::round_up(highest.max(1.0));
        let scale = height / paint.motion.follow(("top", self.role as usize), top, top);
        match self.role {
            Role::System1 => {
                for (at, bar) in self.bars(plot).iter().enumerate() {
                    let x = plot.right() - 2 * (at as u16 + 1);
                    let looks = look.call == Some(bar.id);
                    // The other bars become weak while the user looks at one of them.
                    let full = match looks {
                        true => theme.text,
                        false if look.call.is_some() => theme.tint(color, 0.45),
                        false => theme.glow(color, 0.9),
                    };
                    let full = if matches!(bar.end, End::Failed(_)) { theme.error } else { full };
                    if bar.wait > 0 {
                        paint.column(plot, x, (bar.wait + bar.took) as f32 * scale, |_| theme.tint(color, 0.3));
                    }
                    // A refused call took no time, but it has a mark.
                    if bar.took > 0 || bar.end != End::Open {
                        paint.column(plot, x, bar.took as f32 * scale, |_| full);
                    }
                    paint.spot(Rect { x, width: 2, ..plot }, Action::Look(self.role, bar.id));
                }
            }
            Role::Inference => {
                for (x, speed) in self.flow(plot) {
                    if speed < 0.0 {
                        paint.text(x, plot.bottom() - 1, 1, "▁", theme.ink(theme.tint(color, 0.45)));
                    } else if speed > 0.0 {
                        let is_on = paint.is_on(Rect { x, width: 1, ..plot });
                        paint.column(plot, x, speed * scale, |level| match is_on {
                            true => theme.text,
                            false => theme.glow(color, level),
                        });
                    }
                }
            }
        }
        if plot.height >= 3 && highest > 0.0 {
            let text = match self.role {
                Role::System1 if top >= 1000.0 => format!("{} s", top / 1000.0),
                Role::System1 => format!("{top} ms"),
                Role::Inference => format!("{top}"),
            };
            paint.text_right(area.right(), plot.y, AXIS, &text, theme.quiet());
            paint.text_right(area.right(), plot.bottom() - 1, AXIS, "0", theme.quiet());
        }
    }

    /// The newest calls that have room, the newest first. Calls that run grow.
    fn bars(&self, plot: Rect) -> Vec<Call> {
        let desk = self.desk();
        let running = desk.running.iter().rev().map(|call| self.until_now(call));
        running.chain(desk.calls.iter().rev().cloned()).take(plot.width as usize / 2).collect()
    }

    /// The speed for each column of the chart.
    fn flow(&self, plot: Rect) -> impl Iterator<Item = (u16, f32)> {
        let columns = (plot.x..plot.right()).rev();
        columns.zip(self.desk().flow.iter().rev().copied())
    }

    /// A call that runs, with its times until now.
    fn until_now(&self, call: &Call) -> Call {
        let age = self.now.saturating_sub(call.at);
        match call.started {
            true => Call { took: age.saturating_sub(call.wait), ..call.clone() },
            false => Call { wait: age, ..call.clone() },
        }
    }

    fn table(&self, paint: &mut Paint, area: Rect, look: &mut Look) {
        if area.height < 3 {
            return;
        }
        let (desk, theme) = (self.desk(), paint.theme);
        let running: Vec<Call> = desk.running.iter().rev().map(|call| self.until_now(call)).collect();
        let calls: Vec<&Call> = running.iter().chain(desk.calls.iter().rev()).collect();
        let rows = area.height as usize - 1;
        match look.call.and_then(|id| calls.iter().position(|call| call.id == id)) {
            Some(at) => look.scroll = look.scroll.clamp((at + 1).saturating_sub(rows), at),
            None => look.scroll = 0,
        }
        let columns = self.columns(area.width);
        let widths: u16 = columns.iter().map(|column| column.width).sum();
        let gap = (area.width - widths) / (columns.len() as u16 - 1).max(1);
        let place = |at: usize| {
            let start = area.x + columns[..at].iter().map(|column| column.width + gap).sum::<u16>();
            if at + 1 == columns.len() { area.right() } else { start + columns[at].width }
        };
        for (at, column) in columns.iter().enumerate() {
            match at {
                0 => paint.text(area.x, area.y, column.width, column.title, theme.quiet()),
                _ => paint.text_right(place(at), area.y, column.width, column.title, theme.quiet()),
            };
        }
        for (y, call) in (area.y + 1..area.bottom()).zip(calls.iter().skip(look.scroll)) {
            let row = Rect { y, height: 1, ..area };
            paint.spot(row, Action::Look(self.role, call.id));
            let is_looked = look.call == Some(call.id);
            if is_looked {
                paint.fill_cells(row, theme.tint(theme.role(self.role), 0.2));
            }
            // Weak text is hard to read on a color.
            let quiet = if is_looked { theme.normal() } else { theme.quiet() };
            paint.text(area.x, y, 8, &clock(call.at), quiet);
            let last = columns.len() - 1;
            let problem = match &call.end {
                End::Failed(reason) => Some((reason.as_str(), theme.ink(theme.error))),
                End::Left => Some(("the client left", quiet)),
                _ => None,
            };
            if let Some((text, style)) = problem {
                let width = place(last) - columns[last].width - area.x - 12;
                paint.text(area.x + 11, y, width, text, style);
                paint.text_right(place(last), y, columns[last].width, &(columns[last].text)(call), quiet);
                continue;
            }
            let style = if call.end == End::Open { theme.ink(theme.role(self.role)) } else { theme.normal() };
            for (at, column) in columns.iter().enumerate().skip(1) {
                paint.text_right(place(at), y, column.width, &(column.text)(call), style);
            }
        }
    }

    /// The columns of the list that have room.
    fn columns(&self, width: u16) -> Vec<TableColumn> {
        let some = |value: u64| if value > 0 { words::number(value) } else { String::new() };
        let mut columns = match self.role {
            Role::System1 => vec![
                TableColumn::new("Time", 8, |_| String::new()),
                TableColumn::new("Questions", 9, |call| call.questions.to_string()),
                TableColumn::new("Tokens", 7, move |call| some(call.tokens_in)),
                TableColumn::new(
                    "Waited",
                    11,
                    |call| if call.wait > 5 { words::time(call.wait) } else { String::new() },
                ),
                TableColumn::new("Took", 11, took),
            ],
            Role::Inference => vec![
                TableColumn::new("Time", 8, |_| String::new()),
                TableColumn::new("Read", 8, move |call| match call.reading {
                    Some(share) => format!("{:.0}%", share * 100.0),
                    None => some(call.tokens_in),
                }),
                TableColumn::new("Wrote", 7, move |call| some(call.tokens_out)),
                TableColumn::new("First word", 10, |call| call.first.map(words::time).unwrap_or_default()),
                TableColumn::new("Tokens/s", 8, |call| {
                    if call.speed > 0.0 { format!("{:.1}", call.speed) } else { String::new() }
                }),
                TableColumn::new("Took", 11, took),
            ],
        };
        // The first one of these is the least important.
        for title in ["Tokens", "Waited", "First word", "Read", "Wrote"] {
            if columns.iter().map(|column| column.width + 2).sum::<u16>() > width + 2 {
                columns.retain(|column| column.title != title);
            }
        }
        columns
    }
}

struct TableColumn {
    title: &'static str,
    width: u16,
    text: Box<dyn Fn(&Call) -> String>,
}

impl TableColumn {
    fn new(title: &'static str, width: u16, text: impl Fn(&Call) -> String + 'static) -> TableColumn {
        TableColumn { title, width, text: Box::new(text) }
    }
}

/// The time of the work. A refused request has none.
fn took(call: &Call) -> String {
    match call.end {
        End::Open if !call.started => "waits".to_string(),
        End::Failed(_) | End::Left if call.took == 0 => String::new(),
        _ => words::time(call.took),
    }
}

/// The part of a chart without the text of its axis.
fn plot(chart: Rect) -> Rect {
    Rect { width: chart.width.saturating_sub(AXIS), ..chart }
}

/// Draws the number, its unit, and its note.
fn large(paint: &mut Paint, area: Rect, number: &Number) {
    let theme = paint.theme;
    if area.height < 3 {
        if area.height > 0 {
            let text = format!("{} {}", number.digits, number.unit);
            let x = paint.text(area.x, area.y, area.width, &text, theme.strong()) + 2;
            paint.text(x, area.y, area.right().saturating_sub(x), &number.note, theme.quiet());
        }
        return;
    }
    let rows = if area.height >= 5 { 5 } else { 3 };
    let x = paint.digits(area.x, area.y, rows, &number.digits, theme.normal()) + 1;
    let room = area.right().saturating_sub(x);
    paint.text(x, area.y + rows - 2, room, &number.unit, theme.normal());
    paint.text(x, area.y + rows - 1, room, &number.note, theme.quiet());
}

/// Draws a download. The row itself is the progress bar.
pub fn progress(paint: &mut Paint, row: Rect, download: &Download, color: Rgb) {
    let theme = paint.theme;
    let end = f32::from(row.x) + download.share() * f32::from(row.width);
    let shade = if download.stopped { theme.tint(theme.text, 0.15) } else { theme.tint(color, 0.35) };
    paint.fill_cells(row, theme.tint(theme.text, 0.06));
    paint.fill(row.y, f32::from(row.x), end, shade);
    let percent = format!("{}%", download.percent());
    // A narrow row has the shortest text.
    let texts = match (&download.problem, download.rate) {
        _ if download.stopped => vec![format!("stopped at {percent}")],
        (Some(_), _) => vec![format!("waits at {percent}")],
        (None, rate) if rate > 0.0 => {
            let left = download.total.saturating_sub(download.done) as f64 / rate;
            let left = format!("{} left   {percent}", words::time((left * 1000.0) as u64));
            vec![format!("{:.0} MB/s   {left}", rate / 1e6), left, percent]
        }
        _ => vec![percent],
    };
    let style = match &download.problem {
        Some(_) if download.stopped => theme.ink(theme.error),
        Some(_) => theme.ink(theme.warning),
        None => theme.normal(),
    };
    let name = short_name(&download.model);
    let room = usize::from(row.width).saturating_sub(4 + name.width());
    let text = texts.iter().find(|text| text.width() <= room).or(texts.last()).map_or("", String::as_str);
    let start = paint.text_right(row.right() - 1, row.y, row.width - 1, text, style);
    paint.name(row.x + 1, row.y, start.saturating_sub(row.x + 3), name, theme.strong());
}

/// What a finished call did, and when it came.
fn story(call: &Call, work: &str) -> String {
    let work = match &call.end {
        End::Failed(_) => "failed",
        End::Left => "the client left",
        _ => work,
    };
    format!("{work} at {}", clock(call.at))
}

/// The middle value of the last decisions.
fn usual(desk: &Desk) -> u64 {
    let mut times: Vec<u64> = desk.calls.iter().filter(|call| call.end == End::Done).map(|call| call.took).collect();
    times.sort_unstable();
    times.get(times.len() / 2).copied().unwrap_or(0)
}

fn clock(at: u64) -> String {
    crate::log::clock(at / 1000)
}

/// The area without its first rows.
pub fn below(area: Rect, rows: u16) -> Rect {
    let rows = rows.min(area.height);
    Rect { y: area.y + rows, height: area.height - rows, ..area }
}

fn row_after(area: Rect, row: Rect) -> Rect {
    below(area, row.bottom() - area.y)
}
