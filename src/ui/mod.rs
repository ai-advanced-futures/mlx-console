//! The screen. It shows the state of the server and sends orders to it.

mod column;
mod help;
mod log;
mod motion;
mod paint;
mod picker;
mod stage;
#[cfg(test)]
mod storm;
mod terminal;
mod theme;
mod words;

use crate::client::Client;
use crate::config::{self, Config};
use crate::keys::has_alt;
use crate::proto::{Order, Reply, Role, State, short_name};
use anyhow::Result;
use column::{Column, Look};
use crossterm::clipboard::CopyToClipboard;
use crossterm::event::{
    Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use futures_util::StreamExt;
use log::LogView;
use motion::Motion;
use paint::Paint;
use picker::Picker;
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::Modifier;
use std::future::poll_fn;
use std::io::Write;
use std::process::{Command, Stdio};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use terminal::Terminal;
use theme::{Depth, Rgb, Theme};
use tokio::signal::unix::{SignalKind, signal};

/// The time that a message stays.
const MESSAGE: Duration = Duration::from_secs(4);

/// What a key or a click does.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Focus(Role),
    Switch,
    /// Opens the model list.
    Open(Role),
    /// A click on a row of the model list.
    Pick(Role, picker::Mark),
    /// Enter in the model list.
    Choose,
    Look(Role, u64),
    Copy(String),
    /// Starts or stops the model.
    Power(Role),
    Restart(Role),
    Log(Role),
    Settings,
    Help,
    /// Closes the question, the help page, the list, or the log.
    Back,
    /// Asks if a stopped download must go away.
    Remove,
    Close,
    StopAll,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum View {
    #[default]
    Work,
    Models,
    Log,
}

/// The parts of the screen that belong to one role.
#[derive(Default)]
struct Side {
    view: View,
    look: Look,
    picker: Picker,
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

struct App {
    state: State,
    config: Config,
    theme: Theme,
    motion: Motion,
    /// The last changes of the settings and of the theme file.
    seen: [Option<SystemTime>; 2],
    terminal_colors: Option<(Rgb, Rgb)>,
    /// A problem in the theme file.
    problem: Option<String>,
    focus: Role,
    sides: [Side; 2],
    log: LogView,
    /// The first row of the help page, while it is open.
    help: Option<usize>,
    /// The first start: after the choice for one role, the list for the other role opens.
    guided: bool,
    message: Option<(String, Instant)>,
    /// The time when the user pressed the key that stops all. The second time counts.
    asks_to_stop: Option<Instant>,
    /// The server stops the models, and then it ends.
    ends: bool,
    /// The window has no room for a picture.
    is_small: bool,
    /// The code that comes now, and the time of its first key.
    code: Option<(Code, Instant)>,
    mouse: Option<Position>,
    spots: Vec<(Rect, Action)>,
    orders: Vec<Order>,
    next: Next,
}

#[derive(PartialEq)]
enum Next {
    Stay,
    Edit,
    Leave,
}

/// Shows the screen until the user closes it. Gives the last words.
pub async fn run(client: Client, state: State) -> Result<String> {
    let Client { mut replies, mut orders } = client;
    let config = Config::load().ok().or_else(Config::last).unwrap_or_default();
    let mut terminal = Terminal::open(config.mouse)?;
    let mut app = App::new(state, config, terminal::colors());
    let mut events = EventStream::new();
    let mut second = tokio::time::interval(Duration::from_secs(1));
    let mut stop = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut redraw = true;
    loop {
        if redraw {
            terminal.draw(|frame| app.draw(frame))?;
        }
        redraw = true;
        tokio::select! {
            reply = replies.next() => match reply {
                Some(reply) => app.take(reply),
                None if app.ends => return Ok("mlx-console stopped, and the memory is free".into()),
                None => return Ok("mlx-console stopped".into()),
            },
            event = events.next() => {
                let mut event = event;
                // All events that wait make one new picture. This asks with the context of the loop,
                // because the stream wakes only the one that asked first.
                while let Some(one) = event {
                    app.event(one?);
                    event = poll_fn(|context| match events.poll_next_unpin(context) {
                        Poll::Pending => Poll::Ready(None),
                        ready => ready,
                    }).await;
                }
            }
            () = tokio::time::sleep(app.pause()) => {}
            _ = second.tick() => {
                redraw = app.read_config();
                if redraw {
                    terminal.mouse(app.config.mouse)?;
                }
            }
            _ = stop.recv() => return Ok(String::new()),
            _ = interrupt.recv() => return Ok(String::new()),
        }
        app.search();
        for order in app.orders.drain(..) {
            // Without a server, the next reply is the end.
            let _ = orders.send(&order).await;
        }
        match app.next {
            Next::Stay => {}
            Next::Leave => return Ok(app.last_words()),
            Next::Edit => {
                drop(events);
                if let Some(problem) = edit(&mut terminal, app.config.mouse)? {
                    app.say(problem);
                }
                events = EventStream::new();
                app.next = Next::Stay;
            }
        }
    }
}

impl App {
    fn new(state: State, config: Config, colors: Option<(Rgb, Rgb)>) -> App {
        let (theme, problem) = Theme::load(&config.theme, colors, Depth::of_terminal());
        let mut app = App {
            motion: Motion::new(config.motion),
            seen: changes(&config),
            state,
            config,
            theme,
            terminal_colors: colors,
            problem,
            focus: Role::System1,
            sides: Default::default(),
            log: LogView::default(),
            help: None,
            guided: false,
            message: None,
            asks_to_stop: None,
            ends: false,
            is_small: false,
            code: None,
            mouse: None,
            spots: Vec::new(),
            orders: Vec::new(),
            next: Next::Stay,
        };
        if Role::ALL.iter().all(|role| app.is_empty(*role)) {
            app.guided = true;
            app.act(Action::Open(Role::System1));
        }
        app
    }

    fn is_empty(&self, role: Role) -> bool {
        let desk = self.state.desk(role);
        desk.model.is_none() && desk.next.is_none()
    }

    fn side(&mut self, role: Role) -> &mut Side {
        &mut self.sides[role as usize]
    }

    fn view(&self) -> View {
        self.sides[self.focus as usize].view
    }

    /// Uses the settings again when the user saved them or the theme file. True if this changes the picture.
    fn read_config(&mut self) -> bool {
        let now = changes(&self.config);
        if now == self.seen || now[0].is_none() {
            return false;
        }
        self.seen = now;
        // The server shows a problem in this file.
        let Ok(config) = Config::load() else { return false };
        (self.theme, self.problem) = Theme::load(&config.theme, self.terminal_colors, Depth::of_terminal());
        self.motion.on = config.motion;
        self.config = config;
        true
    }

    /// The time until the next picture, if nothing happens before.
    fn pause(&self) -> Duration {
        let works = Role::ALL.iter().any(|role| !self.state.desk(*role).running.is_empty());
        let picks = self.view() == View::Models && self.sides[self.focus as usize].picker.is_searching();
        if self.motion.moves() {
            Duration::from_millis(16)
        } else if works || picks || self.message.is_some() {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(3600)
        }
    }

    fn take(&mut self, reply: Reply) {
        match reply {
            Reply::State(state) => {
                self.state = *state;
                // The user cannot look at a request that is gone.
                for role in Role::ALL {
                    let desk = self.state.desk(role);
                    let is_gone = |id: &mut u64| !desk.running.iter().chain(&desk.calls).any(|call| call.id == *id);
                    self.sides[role as usize].look.call.take_if(is_gone);
                }
            }
            Reply::Found { role, text, models, problem } => self.side(role).picker.take(text, models, problem),
            Reply::Log { role, fresh, lines } => self.log.take(role, fresh, lines),
        }
    }

    fn search(&mut self) {
        let role = self.focus;
        if self.view() == View::Models
            && let Some(order) = self.side(role).picker.search(role)
        {
            self.orders.push(order);
        }
    }

    fn say(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), Instant::now()));
    }

    fn act(&mut self, action: Action) {
        // Only the close key works while the server ends, and in a window that shows nothing.
        if (self.ends || self.is_small) && action != Action::Close {
            return;
        }
        let role = self.focus;
        let asked = self.asks_to_stop.take();
        let help = self.help.take();
        match action {
            Action::Focus(role) => self.focus = role,
            Action::Switch => self.focus = role.other(),
            Action::Open(role) => {
                self.focus = role;
                self.orders.push(Order::Rescan);
                let side = &mut self.sides[role as usize];
                side.view = View::Models;
                side.picker.open(&self.state, role);
            }
            Action::Pick(role, mark) => {
                self.focus = role;
                let picker = &mut self.sides[role as usize].picker;
                // A second click does not answer the question, because it can be a double click.
                if picker.select(&self.state, role, &mark) && !picker.has_question() {
                    self.choose();
                }
            }
            Action::Choose => self.choose(),
            Action::Look(role, _) => self.focus = role,
            Action::Copy(text) => match copy(&text) {
                Ok(()) if text.starts_with("http") => self.say(format!("Copied {text}")),
                Ok(()) => self.say("Copied the request"),
                Err(problem) => self.say(format!("Cannot copy: {problem}")),
            },
            Action::Power(role) => {
                let status = &self.state.desk(role).status;
                self.orders.push(match status.is_on() {
                    true => Order::Stop { role },
                    false => Order::Start { role },
                });
            }
            Action::Restart(role) => self.orders.push(Order::Restart { role }),
            Action::Log(role) => {
                self.focus = role;
                self.side(role.other()).view = match self.sides[role.other() as usize].view {
                    View::Log => View::Work,
                    view => view,
                };
                self.side(role).view = View::Log;
                self.log = LogView::of(role);
                self.orders.push(Order::Log { role: Some(role) });
            }
            Action::Settings => self.next = Next::Edit,
            Action::Help => self.help = if help.is_some() { None } else { Some(0) },
            Action::Back if help.is_some() => {}
            Action::Back => {
                if self.side(role).picker.close_question() {
                    return;
                }
                if self.view() == View::Log {
                    self.orders.push(Order::Log { role: None });
                    self.log.role = None;
                }
                let side = self.side(role);
                side.look.call = None;
                side.view = View::Work;
            }
            Action::Remove => self.sides[role as usize].picker.remove(&self.state, role),
            Action::Close => self.next = Next::Leave,
            // The second time counts while the message shows.
            Action::StopAll if asked.is_some_and(|start| start.elapsed() < MESSAGE) => {
                self.ends = true;
                self.orders.push(Order::Shutdown);
            }
            Action::StopAll => {
                self.asks_to_stop = Some(Instant::now());
                self.say(format!("Press {} again to stop both models", self.config.keys.stop_all.hint()));
            }
        }
    }

    /// Enter in the model list.
    fn choose(&mut self) {
        let role = self.focus;
        let side = &mut self.sides[role as usize];
        let Some(order) = side.picker.choose(&self.state, role) else { return };
        let closes = matches!(order, Order::Choose { .. } | Order::Download { .. });
        self.orders.push(order);
        if !closes {
            return;
        }
        side.view = View::Work;
        if std::mem::take(&mut self.guided) && self.is_empty(role.other()) {
            self.act(Action::Open(role.other()));
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release && !self.is_code(key) => self.key(key),
            Event::Mouse(mouse) => {
                let position = Position::new(mouse.column, mouse.row);
                self.mouse = Some(position);
                let spot = self.spots.iter().rev().find(|(area, _)| area.contains(position));
                let action = spot.map(|(_, action)| action.clone());
                match mouse.kind {
                    MouseEventKind::Down(MouseButton::Left) => action.into_iter().for_each(|action| self.act(action)),
                    MouseEventKind::ScrollUp => self.go(self.role_at(position), -1),
                    MouseEventKind::ScrollDown => self.go(self.role_at(position), 1),
                    MouseEventKind::Moved => self.hover(action),
                    _ => {}
                }
            }
            Event::Paste(text) if self.types() => {
                let role = self.focus;
                self.side(role).picker.edit(|old| old.push_str(&model_name(&text)));
            }
            _ => {}
        }
    }

    /// True while letters go into the search field of the model list.
    fn types(&self) -> bool {
        self.view() == View::Models && self.help.is_none()
    }

    /// True if the user did not press this key: it is a part of a code from the terminal.
    fn is_code(&mut self, key: KeyEvent) -> bool {
        // Nobody presses two keys in 10 milliseconds, but the colors can come in parts.
        let is_new = |(code, start): &(Code, Instant)| {
            start.elapsed() < Duration::from_millis(if *code == Code::Colors { 500 } else { 10 })
        };
        let old = self.code.take().filter(is_new);
        let start = old.map_or_else(Instant::now, |(_, start)| start);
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
        self.code = Some((code, start));
        code != Code::Escape
    }

    /// The role of the column under the mouse.
    fn role_at(&self, position: Position) -> Role {
        let column = self.spots.iter().find_map(|(area, action)| match action {
            Action::Focus(role) if area.contains(position) => Some(*role),
            _ => None,
        });
        column.unwrap_or(self.focus)
    }

    /// The mouse selects what is under it.
    fn hover(&mut self, action: Option<Action>) {
        for role in Role::ALL {
            self.side(role).look.call = None;
        }
        match action {
            Some(Action::Pick(role, mark)) if role == self.focus => {
                self.sides[role as usize].picker.select(&self.state, role, &mark);
            }
            Some(Action::Look(role, id)) => self.side(role).look.call = Some(id),
            _ => {}
        }
    }

    fn key(&mut self, key: KeyEvent) {
        if has_alt(&key) {
            return self.key_with_alt(key);
        }
        let role = self.focus;
        let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let types = self.types();
        let has_text = types && !self.side(role).picker.text.is_empty();
        match key.code {
            KeyCode::Char(letter) if types && !is_ctrl => {
                return self.side(role).picker.edit(|text| text.push(letter));
            }
            KeyCode::Esc => return self.act(Action::Back),
            KeyCode::Up => return self.go(role, -1),
            KeyCode::Down => return self.go(role, 1),
            KeyCode::PageUp => return self.go(role, -10),
            KeyCode::PageDown => return self.go(role, 10),
            KeyCode::Home => return self.go(role, -9999),
            KeyCode::End => return self.go(role, 9999),
            KeyCode::Enter if types => return self.act(Action::Choose),
            KeyCode::Backspace if has_text => {
                return self.side(role).picker.edit(|text| {
                    text.pop();
                });
            }
            KeyCode::Backspace | KeyCode::Delete if types => return self.act(Action::Remove),
            _ => {}
        }
        let keys = &self.config.keys;
        let desk = self.state.desk(role);
        let has_model = desk.model.is_some();
        let action = if keys.close.has(&key) {
            Action::Close
        } else if keys.switch.has(&key) {
            Action::Switch
        } else if keys.choose.has(&key) {
            Action::Open(role)
        } else if keys.stop.has(&key) && has_model {
            Action::Power(role)
        } else if keys.restart.has(&key) && has_model {
            Action::Restart(role)
        } else if keys.log.has(&key) {
            if self.view() == View::Log && self.help.is_none() { Action::Back } else { Action::Log(role) }
        } else if keys.copy.has(&key)
            && let Some(address) = desk.open_addresses().next()
        {
            Action::Copy(address.clone())
        } else if keys.settings.has(&key) {
            Action::Settings
        } else if keys.help.has(&key) {
            Action::Help
        } else if keys.stop_all.has(&key) {
            Action::StopAll
        } else {
            // These keys have the same meaning in most programs, so they work when no action has them.
            return match key.code {
                KeyCode::Char('c') if is_ctrl => self.act(Action::Close),
                KeyCode::Char('u') if is_ctrl && types => self.side(role).picker.edit(String::clear),
                KeyCode::Char('w') if is_ctrl && types => self.side(role).picker.edit(cut_word),
                _ => {}
            };
        };
        self.act(action);
    }

    /// A terminal sends Alt and a key as Escape and that key. tmux does the same with an Escape that
    /// comes just before another key. So these are two keys.
    fn key_with_alt(&mut self, key: KeyEvent) {
        let single = KeyEvent { modifiers: key.modifiers.difference(KeyModifiers::ALT), ..key };
        match key.code {
            _ if has_alt(&single) => {}
            KeyCode::Backspace if self.types() => self.side(self.focus).picker.edit(cut_word),
            KeyCode::Char(_) | KeyCode::Enter | KeyCode::Tab | KeyCode::Backspace => {
                self.act(Action::Back);
                self.key(single);
            }
            _ => {}
        }
    }

    /// Moves the selection, the log, or the request that the user looks at.
    fn go(&mut self, role: Role, steps: isize) {
        if let Some(first) = &mut self.help {
            *first = first.saturating_add_signed(steps);
            return;
        }
        let desk = self.state.desk(role);
        let side = &mut self.sides[role as usize];
        match side.view {
            View::Models => side.picker.go(steps, &self.state, role),
            View::Log => self.log.go(-steps),
            View::Work => {
                let calls: Vec<u64> = desk.calls.iter().rev().map(|call| call.id).collect();
                let at = side.look.call.and_then(|id| calls.iter().position(|call| *call == id));
                side.look.call = match at {
                    None if steps > 0 => calls.first().copied(),
                    None => None,
                    Some(0) if steps < 0 => None,
                    Some(at) => calls.get(at.saturating_add_signed(steps).min(calls.len() - 1)).copied(),
                };
            }
        }
    }

    fn draw(&mut self, frame: &mut Frame) {
        self.motion.step();
        self.spots.clear();
        let hints = self.hints();
        let screen = frame.area();
        self.is_small = screen.width < 34 || screen.height < 5;
        let App { state, config, theme, motion, spots, sides, log, focus, help, .. } = self;
        let mut paint = Paint { buffer: frame.buffer_mut(), theme, motion, spots, mouse: self.mouse };
        let mut area = Rect { x: 2, width: screen.width.saturating_sub(4), ..screen };
        if self.is_small {
            let lines = paint::wrap("Make this window larger.", screen.width.into());
            for (y, line) in (0..screen.height).zip(&lines) {
                paint.text(0, y, screen.width, line, theme.normal());
            }
            return theme.finish(paint.buffer);
        }
        let roomy = area.height >= 30;

        // The top: the name, the Mac, and its memory.
        if area.height >= 10 {
            area = column::below(area, roomy as u16);
            paint.text(area.x, area.y, area.width, "mlx-console", theme.strong());
            let machine = &state.machine;
            let mut facts =
                vec![machine.chip.clone(), words::memory(machine.memory), format!("GPU {:.0}%", machine.gpu * 100.0)];
            facts.extend(machine.heat.map(|heat| format!("{heat:.0} °C")));
            while facts.iter().map(|fact| fact.chars().count() + 3).sum::<usize>() > usize::from(area.width) - 12 {
                facts.remove(0);
            }
            if machine.memory > 0 {
                paint.text_right(area.right(), area.y, area.width - 13, &facts.join("   "), theme.quiet());
            }
            area = column::below(area, 1 + roomy as u16);
        }
        let picker = &sides[*focus as usize];
        let trial =
            (picker.view == View::Models && help.is_none()).then(|| picker.picker.trial(state, *focus)).flatten();
        let height = if area.height >= 14 { 3 } else { 1 };
        stage::draw(&mut paint, Rect { height, ..area }, state, trial.as_ref());
        area = column::below(area, height);
        let theme_problem =
            || self.problem.as_ref().map(|problem| format!("{problem}. The default colors are in use."));
        if let Some(text) = state.problem.clone().or_else(theme_problem) {
            area = column::below(area, roomy as u16);
            // In the smallest window, the model list needs all rows.
            let most = match area.height {
                14.. => 3,
                5.. => 1,
                _ => 0,
            };
            for line in paint::wrap_in(&text, area.width.into(), most) {
                paint.text(area.x, area.y, area.width, &line, theme.ink(theme.warning));
                area = column::below(area, 1);
            }
        }
        area = column::below(area, roomy as u16);

        // The bottom: the keys, or a message.
        let footer = Rect { y: area.bottom() - 1, height: 1, ..area };
        area.height -= 1 + roomy as u16;
        self.message.take_if(|(_, start)| start.elapsed() > MESSAGE);
        match &self.message {
            _ if self.ends => {
                paint.text(
                    footer.x,
                    footer.y,
                    footer.width,
                    "The models stop, then this screen closes",
                    theme.normal(),
                );
            }
            Some((text, _)) => {
                paint.text(footer.x, footer.y, footer.width, text, theme.normal());
            }
            None => draw_hints(&mut paint, footer, &hints),
        }

        if let Some(first) = help {
            help::draw(&mut paint, area, &config.keys, config.mouse, first);
            return theme.finish(paint.buffer);
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        for (role, area) in Role::ALL.into_iter().zip(places(area, *focus)) {
            if area.height == 0 {
                continue;
            }
            let is_focused = role == *focus;
            let column = Column { role, state, keys: &config.keys, has_mouse: config.mouse, is_focused, now };
            let side = &mut sides[role as usize];
            if side.view == View::Work || (area.height < 6 && !is_focused) {
                column.draw(&mut paint, area, &mut side.look);
                continue;
            }
            let title = if side.view == View::Models { "models" } else { "log" };
            let body = column.header(&mut paint, area, title, theme.muted);
            let body = column::below(body, u16::from(body.height > 6));
            match side.view {
                View::Models => side.picker.draw(&mut paint, body, state, role, is_focused),
                _ => log.draw(&mut paint, body),
            }
        }
        theme.finish(paint.buffer);
    }

    /// The keys that are useful now. The first ones are the most important.
    fn hints(&self) -> Vec<(String, &'static str, Action)> {
        let (role, keys) = (self.focus, &self.config.keys);
        let desk = self.state.desk(role);
        let side = &self.sides[role as usize];
        let back = ("esc".to_string(), "back", Action::Back);
        let mut hints = match side.view {
            _ if self.help.is_some() => vec![back, (keys.close.hint(), "close", Action::Close)],
            View::Models => {
                let mut hints = side.picker.hints(&self.state, role);
                hints.push((keys.switch.hint_in_text(), "other column", Action::Switch));
                hints
            }
            View::Log => vec![
                back,
                (keys.switch.hint(), "other column", Action::Switch),
                (keys.close.hint(), "close", Action::Close),
            ],
            View::Work => {
                let mut hints = vec![
                    (keys.choose.hint(), "choose a model", Action::Open(role)),
                    (keys.switch.hint(), "other column", Action::Switch),
                ];
                if desk.model.is_some() {
                    let verb = if desk.status.is_on() { "stop" } else { "start" };
                    hints.push((keys.stop.hint(), verb, Action::Power(role)));
                    hints.push((keys.restart.hint(), "restart", Action::Restart(role)));
                }
                hints.push((keys.close.hint(), "close", Action::Close));
                hints.push((keys.help.hint(), "help", Action::Help));
                hints.push((keys.log.hint(), "log", Action::Log(role)));
                let address = desk.open_addresses().next();
                hints.extend(
                    address.map(|address| (keys.copy.hint(), "copy the address", Action::Copy(address.clone()))),
                );
                hints.push((keys.settings.hint(), "settings", Action::Settings));
                hints.push((keys.stop_all.hint(), "stop all", Action::StopAll));
                hints
            }
        };
        // The user can turn off the key of an action.
        hints.retain(|(key, ..)| !key.is_empty());
        hints
    }

    /// The text for the terminal after the screen closes.
    fn last_words(&self) -> String {
        if self.ends {
            return "The models stop".into();
        }
        let on = Role::ALL.iter().filter(|role| self.state.desk(**role).status.is_on());
        let names: Vec<&str> = on.filter_map(|role| self.state.desk(*role).model.as_deref()).map(short_name).collect();
        match names[..] {
            [] => String::new(),
            [one] => format!("{one} continues. To stop it: mlx-console stop"),
            _ => format!("{} continue. To stop them: mlx-console stop", names.join(" and ")),
        }
    }
}

/// Removes the last word.
fn cut_word(text: &mut String) {
    text.truncate(text.trim_end().rfind(' ').map_or(0, |space| space + 1));
}

/// The text that the user pastes into the search field. The address of a model page becomes the model name.
fn model_name(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.split_once("huggingface.co/") {
        Some((_, path)) => path.split(['/', '?', '#']).take(2).collect::<Vec<_>>().join("/"),
        None => text,
    }
}

fn changes(config: &Config) -> [Option<SystemTime>; 2] {
    [config::path(), theme::path(&config.theme)].map(|path| config::changed(&path))
}

/// The columns side by side. In a narrow window they are one above the other, and the selected one is larger.
fn places(area: Rect, focus: Role) -> [Rect; 2] {
    if area.width >= 92 {
        let gap = if area.width >= 150 { 6 } else { 4 };
        let width = (area.width - gap) / 2;
        return [Rect { width, ..area }, Rect { x: area.right() - width, width, ..area }];
    }
    let (small, gap) = match area.height {
        12.. => (3, 1),
        10.. => (2, 1),
        6.. => (2, 0),
        // There is room for the selected one only.
        _ => (0, 0),
    };
    let first = if focus == Role::System1 { area.height - small - gap } else { small };
    [Rect { height: first, ..area }, column::below(area, first + gap)]
}

/// Draws the keys and gives each one a place for the mouse. A narrow window shows the first ones.
fn draw_hints(paint: &mut Paint, area: Rect, hints: &[(String, &'static str, Action)]) {
    let theme = paint.theme;
    let mut x = area.x;
    for (key, text, action) in hints {
        let width = (key.chars().count() + 1 + text.len()) as u16;
        if x + width > area.right() {
            break;
        }
        let is_on = paint.spot(Rect { x, width, ..area }, action.clone());
        let line = if is_on { Modifier::UNDERLINED } else { Modifier::empty() };
        let end = paint.text(x, area.y, width, key, theme.normal());
        x = paint.text(end + 1, area.y, width, text, theme.quiet().add_modifier(line)) + 3;
    }
}

fn copy(text: &str) -> std::io::Result<()> {
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return crossterm::execute!(std::io::stdout(), CopyToClipboard::to_clipboard_from(text));
    }
    let mut program = Command::new("/usr/bin/pbcopy").stdin(Stdio::piped()).spawn()?;
    program.stdin.take().map_or(Ok(()), |mut input| input.write_all(text.as_bytes()))?;
    program.wait().map(drop)
}

/// Opens the settings in the editor of the user, or in the text editor of macOS. Gives the problem if
/// the editor does not start.
fn edit(terminal: &mut Terminal, mouse: bool) -> Result<Option<String>> {
    if let Err(problem) = config::prepare() {
        return Ok(Some(words::sentence(&format!("{problem:#}"))));
    }
    let path = config::path();
    let editor =
        ["VISUAL", "EDITOR"].iter().find_map(|name| std::env::var(name).ok().filter(|value| !value.trim().is_empty()));
    let Some(editor) = editor else {
        let result = Command::new("/usr/bin/open").arg("-t").arg(&path).status();
        let is_open = result.is_ok_and(|status| status.success());
        return Ok((!is_open).then(|| format!("Cannot open {}", crate::paths::short(&path))));
    };
    let mut program = Command::new("/bin/sh");
    program.arg("-c").arg(format!("{editor} \"$1\"")).arg("sh").arg(&path);
    let result = terminal.lend(mouse, || program.status())?;
    // The shell gives these two numbers when it cannot start a program.
    let has_run = result.is_ok_and(|status| !matches!(status.code(), Some(126 | 127)));
    Ok((!has_run).then(|| format!("Cannot start your editor: {editor}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_address_becomes_a_model_name() {
        let name = "mlx-community/Qwen3-0.6B-4bit";
        for end in ["", "/", "/tree/main", "?library=mlx-lm", "#usage\n"] {
            assert_eq!(model_name(&format!("https://huggingface.co/{name}{end}")), name);
        }
        assert_eq!(model_name(" qwen3 \n 4bit\t"), "qwen3 4bit");
    }

    #[test]
    fn a_word_goes_away() {
        for (old, new) in [("qwen3 4bit", "qwen3 "), ("qwen3 4bit  ", "qwen3 "), ("qwen3", ""), ("", ""), ("é ü", "é ")]
        {
            let mut text = old.to_string();
            cut_word(&mut text);
            assert_eq!(text, new);
        }
    }
}
