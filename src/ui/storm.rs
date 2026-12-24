//! Random sessions, to find what no other test thinks of.

use super::*;
use crate::keys::Keys;
use crate::proto::{Call, Desk, Download, End, Found, Machine, Measured, Model, Status};
use KeyCode::{Backspace, Char, Delete, Down, End as Last, Enter, Esc, Home, PageDown, Tab, Up};
use crossterm::event::MouseEvent;
use ratatui::backend::TestBackend;

const PROBLEM: &str = "The disk has 3.1 GB free, but the download needs 58 GB.";
const NAMES: [&str; 8] = [
    "mlx-community/Qwen3-0.6B-4bit",
    "lmstudio-community/Qwen3.6-35B-A3B-MLX-8bit",
    "a/a-name-that-is-so-long-that-no-column-of-the-screen-has-room-for-all-its-letters-4bit",
    "日本/モデル-4bit",
    "lab/one",
    "lab/two",
    "lab/three",
    "local",
];

/// Numbers that look random. Each run has the same ones.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % count
    }

    fn pick<T: Clone>(&mut self, list: &[T]) -> T {
        list[self.roll(list.len())].clone()
    }

    fn size(&mut self) -> (u16, u16) {
        let (width, height) = self.pick(&[(80, 8), (160, 8), (160, 8), (250, 60)]);
        (1 + self.roll(width) as u16, 1 + self.roll(height) as u16)
    }

    fn call(&mut self, id: usize) -> Call {
        Call {
            id: id as u64,
            wait: self.pick(&[0, 0, 389, 400_000]),
            started: self.roll(3) > 0,
            first: self.pick(&[None, Some(420)]),
            took: self.pick(&[0, 935, 61_000]),
            tokens_out: self.pick(&[0, 538]),
            reading: self.pick(&[None, Some(0.5)]),
            speed: 71.5,
            end: self.pick(&[End::Open, End::Done, End::Done, End::Left, End::Failed(PROBLEM.into())]),
            ..Call::default()
        }
    }

    fn desk(&mut self, port: u16) -> Desk {
        let ports = port..port + self.roll(4) as u16;
        let status = match self.roll(9) {
            0 => return Desk { next: self.pick(&[None, Some(NAMES[0].into())]), ..Desk::default() },
            1 => Status::Stopped,
            2 => Status::Preparing,
            3 => Status::Loading(0.4),
            4 => Status::Stopping,
            5 => Status::Failed(PROBLEM.into()),
            _ => Status::Ready,
        };
        Desk {
            model: Some(self.pick(&NAMES).into()),
            status,
            memory: self.pick(&[0, 30 << 30, 900 << 30]),
            addresses: ports.clone().map(|port| format!("http://127.0.0.1:{port}")).collect(),
            blocked: ports.filter(|_| self.roll(3) == 0).map(|port| (port, PROBLEM.into())).collect(),
            speed: self.pick(&[0.0, 71.5]),
            flow: (0..self.roll(200)).map(|_| self.pick(&[-1.0, 0.0, 71.5, 9999.0])).collect(),
            running: (0..self.pick(&[0, 0, 9])).map(|id| self.call(900 + id)).collect(),
            calls: (0..self.pick(&[0, 0, 80])).map(|id| self.call(id)).collect(),
            ..Desk::default()
        }
    }

    fn state(&mut self) -> State {
        let memory = self.pick(&[0, 16 << 30, 128 << 30]);
        let mut state = State {
            machine: Machine { memory, limit: memory / 4 * 3, others: 9 << 30, ..Machine::default() },
            system1: self.desk(8001),
            inference: self.desk(9001),
            left_out: vec!["lab/other: no files".into()],
            problem: self.pick(&[None, None, Some(PROBLEM.into())]),
            ..State::default()
        };
        for id in NAMES.map(str::to_string) {
            let (role, size, own_program) = (self.pick(&Role::ALL), self.pick(&[1 << 30, 99 << 30]), false);
            match self.roll(4) {
                0 => state.models.push(Model { id, role, size, own_program, measured: Measured::default() }),
                1 => state.downloads.push(Download {
                    model: id,
                    role,
                    size,
                    own_program,
                    total: size,
                    done: size / 3,
                    rate: 84e6,
                    stopped: self.roll(2) == 0,
                    problem: self.pick(&[None, Some(PROBLEM.into())]),
                }),
                _ => {}
            }
        }
        state
    }

    fn found(&mut self, role: Role) -> Vec<Found> {
        let names = NAMES.iter().filter(|_| self.roll(2) == 0).map(|name| name.to_string()).collect::<Vec<_>>();
        let found =
            |id| Found { id, role, size: 2 << 30, downloads: 26_000, own_program: self.roll(4) == 0, gated: false };
        names.into_iter().map(found).collect()
    }

    fn event(&mut self) -> Event {
        let keys = [Enter, Enter, Enter, Esc, Tab, Up, Down, Down, PageDown, Home, Last, Backspace, Delete];
        let letters = ['s', 'r', 'l', 'e', '?', 'q', 'Q', 'o', ' ', ']', '日'].map(Char);
        let (modifiers, none) = ([KeyModifiers::ALT, KeyModifiers::CONTROL, KeyModifiers::SHIFT], KeyModifiers::NONE);
        match self.roll(12) {
            0 => Event::Paste("https://huggingface.co/lab/two/tree/main".into()),
            1 => Event::Key(KeyEvent::new(self.pick(&[Enter, Down, Tab, Char('s')]), self.pick(&modifiers))),
            2..5 => {
                let click = MouseEventKind::Down(MouseButton::Left);
                let kind = self.pick(&[click, click, MouseEventKind::Moved, MouseEventKind::ScrollDown]);
                let (column, row) = self.size();
                Event::Mouse(MouseEvent { kind, column, row, modifiers: none })
            }
            5 | 6 => Event::Key(KeyEvent::new(self.pick(&letters), none)),
            _ => Event::Key(KeyEvent::new(self.pick(&keys), none)),
        }
    }
}

/// No input stops the screen, and it acts only on a model that is in the picture.
#[test]
fn random_sessions_do_only_what_the_screen_shows() {
    let mut dice = Dice(1);
    for session in 0..250 {
        let mut config = Config::default();
        config.motion = session % 2 == 0;
        // The clipboard belongs to the user.
        config.keys.copy = Keys::new(&[]);
        let (width, height) = dice.size();
        let mut page = ratatui::Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut app = App::new(dice.state(), config, None);
        app.orders.clear();
        let mut history = Vec::new();
        for _ in 0..50 {
            let area = page.draw(|frame| app.draw(frame)).unwrap().area;
            let mut shown = Vec::new();
            for (spot, action) in &app.spots {
                let is_inside = spot.right() <= area.right() && spot.bottom() <= area.bottom();
                let is_key = spot.y + 1 == area.bottom();
                assert!(
                    is_inside && (is_key || spot.bottom() < area.bottom()),
                    "{action:?} covers a key: {history:#?}"
                );
                if let Action::Pick(_, (_, model)) = action {
                    shown.push(model.clone());
                }
            }
            app.spots.retain(|(_, action)| !matches!(action, Action::Copy(_)));
            let role = dice.pick(&Role::ALL);
            match dice.roll(14) {
                0 => {
                    history.push("a new state".to_string());
                    app.take(Reply::State(Box::new(dice.state())));
                }
                1 => {
                    history.push(format!("an answer for {role:?}"));
                    let text = app.side(role).picker.text.trim().to_string();
                    app.take(Reply::Found { role, text, models: dice.found(role), problem: None });
                }
                2 => app.take(Reply::Log { role, fresh: false, lines: vec![PROBLEM.repeat(3); 5] }),
                3 => {
                    let (width, height) = dice.size();
                    history.push(format!("{width} x {height}"));
                    page.backend_mut().resize(width, height);
                }
                _ => {
                    let event = dice.event();
                    history.push(format!("{event:?}"));
                    app.event(event);
                }
            }
            for role in Role::ALL {
                let desk = app.state.desk(role);
                let mut calls = desk.running.iter().chain(&desk.calls);
                let look = app.sides[role as usize].look.call;
                assert!(look.is_none_or(|id| calls.any(|call| call.id == id)), "this request is gone: {history:#?}");
            }
            for order in app.orders.drain(..) {
                let model = match &order {
                    Order::Choose { model, .. } => model.as_deref().unwrap_or_default(),
                    Order::Download { model, .. } => model,
                    Order::StopDownload { model } | Order::ForgetDownload { model } => model,
                    _ => continue,
                };
                assert!(shown.iter().any(|name| name == model), "{order:?} is not in the picture: {history:#?}");
            }
            (app.next, app.ends) = (Next::Stay, false);
        }
    }
}
