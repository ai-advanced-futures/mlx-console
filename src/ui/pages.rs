//! The pictures of the screen in each state and in each size, without a terminal.

use super::*;
use crate::keys::Keys;
use crate::proto;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Color;
use unicode_width::UnicodeWidthStr;

#[path = "../../tests/all/stage/scenes.rs"]
pub mod scenes;

const SCENES: [&str; 6] = ["empty", "ready", "busy", "loading", "failed", "trouble"];

/// The screen in a window that has no terminal.
pub struct Page {
    pub app: App,
    pub window: ratatui::Terminal<TestBackend>,
    pub picture: Buffer,
}

impl Page {
    fn open(state: State, width: u16, height: u16) -> Page {
        let mut config = Config::default();
        config.motion = false;
        config.keys.help = Keys::new(&["?", "f5"]);
        let mut page = Page::new(App::new(state, config, None), width, height);
        page.app.act(Action::Back);
        page.app.orders.clear();
        page
    }

    pub fn new(app: App, width: u16, height: u16) -> Page {
        let window = ratatui::Terminal::new(TestBackend::new(width, height)).unwrap();
        Page { app, window, picture: Buffer::default() }
    }

    /// Presses keys by their names, one after the other. `found` is the answer of Hugging Face. Between
    /// two keys, the user sees the picture.
    fn press(&mut self, keys: &str) {
        for name in keys.split_whitespace() {
            let role = self.app.focus;
            match name {
                "found" => self.app.take(Reply::Found {
                    role,
                    text: String::new(),
                    models: scenes::found(role),
                    problem: None,
                }),
                "log" => self.app.take(Reply::Log { role, fresh: true, lines: scenes::log() }),
                name => self.app.event(Event::Key(key(name))),
            }
            self.draw();
        }
    }

    pub fn draw(&mut self) {
        self.picture = self.window.draw(|frame| self.app.draw(frame)).unwrap().buffer.clone();
    }

    /// Draws the picture and gives its letters.
    fn text(&mut self) -> String {
        self.draw();
        self.letters(self.picture.area)
    }

    /// The letters in a part of the picture.
    pub fn letters(&self, area: Rect) -> String {
        let row = |y: u16| {
            let mut text = String::new();
            let mut x = area.x;
            while x < area.right() {
                let symbol = self.picture[(x, y)].symbol();
                text.push_str(symbol);
                x += symbol.width().max(1) as u16;
            }
            text
        };
        (area.y..area.bottom()).map(row).collect::<Vec<_>>().join("\n")
    }
}

pub fn key(name: &str) -> KeyEvent {
    KeyEvent::from(match name {
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "f5" => KeyCode::F(5),
        "home" => KeyCode::Home,
        "down" => KeyCode::Down,
        "delete" => KeyCode::Delete,
        "left" => KeyCode::Left,
        letter => KeyCode::Char(letter.chars().next().unwrap()),
    })
}

/// One space in place of all spaces and line ends.
fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The place for a click has the text of its action, and a key does what the text beside it says.
pub fn check(page: &Page, what: &str) {
    let hints = if page.app.is_small || page.app.ends { Vec::new() } else { page.app.hints() };
    for (name, text, action) in &hints {
        assert_eq!(page.app.action(&key(name)).as_ref(), Some(action), "{what}: {name} {text}");
    }
    let all = page.picture.area;
    for (area, action) in &page.app.spots {
        let letters = page.letters(*area);
        // A long name loses its middle or its end.
        let is_name = |name: &str| {
            let is_picture = |letter: char| matches!(letter, ' ' | '…' | '●' | '▀'..='▟');
            let shown = letters.trim_start_matches(is_picture);
            let start = shown.split(is_picture).next().unwrap_or_default();
            short_name(name).starts_with(start) && !letters.trim().is_empty()
        };
        let is_correct = match action {
            // There is no room for the text.
            _ if area.is_empty() => true,
            action if area.bottom() == all.bottom() => {
                hints.iter().any(|(key, text, other)| other == action && letters == format!("{key} {text}"))
            }
            Action::Copy(text) => {
                let letters = letters.replace(['\n', '…', ' '], "");
                !letters.is_empty() && text.replace(' ', "").starts_with(&letters)
            }
            Action::Pick(_, (_, model)) => is_name(if model.is_empty() { "No model" } else { model }),
            Action::Open(role) => {
                let desk = page.app.state.desk(*role);
                desk.model.iter().chain(&desk.next).any(|model| is_name(model))
            }
            _ => true,
        };
        assert!(is_correct, "{what}: {action:?} is at {letters:?}\n{}", page.letters(all));
    }
}

#[test]
fn each_state_has_a_picture_in_each_size() {
    let sizes = [
        (255, 45),
        (255, 22),
        (255, 12),
        (255, 7),
        (160, 45),
        (120, 36),
        (92, 30),
        (80, 24),
        (60, 16),
        (40, 10),
        (34, 5),
    ];
    let check = |name: &str| {
        for (width, height) in sizes {
            let state = scenes::scene(name);
            let mut page = Page::open(state.clone(), width, height);
            for role in Role::ALL {
                for (keys, last) in [
                    ("", "enter choose a model"),
                    ("enter found", "enter "),
                    ("esc l log", "esc back"),
                    ("l ?", "esc back"),
                    ("?", "enter choose a model"),
                ] {
                    page.press(keys);
                    let text = page.text();
                    let what = format!("{name} {width}x{height} {role:?} {keys:?}");
                    let bottom = text.lines().last().unwrap().trim_start();
                    assert!(bottom.starts_with(last), "{what}\n{text}");
                    check(&page, &what);
                }
                let text = page.text();
                // The smallest window has the selected column only, and a narrow one the start of a name.
                for shown in Role::ALL.into_iter().filter(|shown| *shown == role || height > 5) {
                    let model = state.desk(shown).model.as_deref().map(short_name).unwrap_or_default();
                    let model = if width >= 60 { model } else { &model[..model.len().min(4)] };
                    assert!(text.contains(model), "{name} {width}x{height}\n{text}");
                }
                assert_eq!(page.app.focus, role);
                page.press("tab");
            }
        }
    };
    std::thread::scope(|scope| SCENES.map(|name| scope.spawn(move || check(name))).map(|work| work.join().unwrap()));
}

/// A person can read each letter on its background, in a dark and in a light terminal.
#[test]
fn each_letter_has_enough_contrast() {
    let light = |Rgb(r, g, b): Rgb| {
        let part = |value: u8| (f32::from(value) / 255.0).powf(2.2);
        0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b) + 0.05
    };
    let rgb = |color: Color, own: Rgb| if let Color::Rgb(r, g, b) = color { Rgb(r, g, b) } else { own };
    for (text, back) in [(Rgb(220, 220, 220), Rgb(21, 25, 31)), (Rgb(34, 34, 34), Rgb(255, 255, 255))] {
        for name in SCENES {
            let mut page = Page::open(scenes::scene(name), 160, 45);
            page.app.theme = Theme::load("auto", Some((text, back)), Depth::Full).0;
            for keys in
                ["", "down", "esc enter found", "down", "down", "down", "enter", "esc esc l log", "l tab", "down"]
            {
                page.press(keys);
                for cell in page.picture.content.iter().filter(|cell| cell.symbol().chars().all(char::is_alphanumeric))
                {
                    let (front, behind) = (light(rgb(cell.fg, text)), light(rgb(cell.bg, back)));
                    let contrast = front.max(behind) / front.min(behind);
                    assert!(contrast > 4.2, "{contrast} {cell:?} {name} {keys:?}\n{}", page.letters(page.picture.area));
                }
            }
        }
    }
}

#[test]
fn a_very_small_window_asks_for_more_room() {
    let mut page = Page::open(scenes::ready(), 20, 3);
    assert_eq!(words(&page.text()), "Make this window larger.");
    // The keys do nothing that the user cannot see.
    page.press("s enter");
    assert_eq!((page.app.orders.len(), page.app.view()), (0, View::Work));
}

/// The keys at the bottom do what their text says, in each state and for each row of the list.
#[test]
fn each_hint_is_the_action_of_its_key() {
    for name in SCENES {
        for column in ["", "tab"] {
            for path in ["", "enter", "enter found", "l", "?", "l ?", "enter f5"] {
                let mut page = Page::open(scenes::scene(name), 40, 10);
                page.press(column);
                page.press(path);
                for step in 0..12 {
                    for (name, text, action) in page.app.hints() {
                        assert_eq!(
                            page.app.action(&key(&name)),
                            Some(action),
                            "{name} {text}: {name} {column} {path} {step}"
                        );
                    }
                    page.press("down");
                }
            }
        }
    }
}

#[test]
fn the_problem_of_a_download_is_complete_in_each_size() {
    let problem = "The download needs 8.7 GB, but the disk has only 3.1 GB free";
    for (width, height) in [(160, 45), (92, 30), (80, 24), (60, 24), (40, 24)] {
        let mut page = Page::open(scenes::failed(), width, height);
        page.press("tab");
        let text = page.text();
        assert!(words(&text).contains(problem) && text.contains("stopped at 46%"), "{text}");
        // The list has it too, below the models.
        page.press("enter home");
        let text = page.text();
        assert!(words(&text).contains(problem) && text.contains("On this Mac"), "{text}");
    }
    // This problem ends by itself.
    let mut state = scenes::failed();
    state.downloads[0].stopped = false;
    state.downloads[0].problem = Some("Hugging Face does not answer".into());
    let text = Page::open(state, 160, 45).text();
    assert!(text.contains("waits at 46%") && text.contains("The download continues by itself."), "{text}");
}

#[test]
fn a_port_in_use_is_not_an_address_of_the_model() {
    let mut state = scenes::ready();
    for (role, port) in [(Role::System1, 8001), (Role::Inference, 8003)] {
        state.desk_mut(role).blocked.insert(port, "Python uses it (process 4242)".into());
    }
    let mut page = Page::open(state.clone(), 160, 45);
    let text = page.text();
    for part in [
        "Port 8001: Python uses it (process 4242)",
        "Port 8003: Python uses it (process 4242)",
        "curl http://127.0.0.1:8002/v1/systemone",
        "No program can call this model.",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    assert_eq!(page.app.action(&key("c")), Some(Action::Copy("http://127.0.0.1:8002".into())));
    // The other model has no open port.
    page.press("tab");
    assert_eq!(page.app.action(&key("c")), None);
    assert!(!page.text().contains("copy the address"), "{}", page.text());
    // The narrowest column shows the problem too.
    let mut page = Page::open(state, 40, 24);
    page.press("tab");
    assert!(page.text().contains("Port 8003: Python uses it"), "{}", page.text());
}

#[test]
fn the_second_press_counts_while_the_message_shows() {
    let mut page = Page::open(scenes::ready(), 160, 45);
    page.press("Q");
    assert!(page.text().contains("Press Q again to stop both models"));
    // The time of the message is over.
    let old = Instant::now().checked_sub(MESSAGE).unwrap();
    page.app.message.as_mut().unwrap().1 = old;
    page.app.asks_to_stop = Some(old);
    assert!(page.text().contains("enter choose a model") && !page.text().contains("Press Q again"));
    page.press("Q");
    assert_eq!((page.app.orders.len(), page.app.ends), (0, false));
    page.press("Q");
    assert_eq!((page.app.orders.pop(), page.app.ends), (Some(Order::Shutdown), true));
    assert!(page.text().contains("The models stop, then this screen closes"));
    // Other keys do nothing now, and the user can leave before the end.
    page.press("r enter");
    assert_eq!((page.app.orders.len(), page.app.view()), (0, View::Work));
    page.press("q");
    assert!(page.app.next == Next::Leave);
}

#[test]
fn the_keys_follow_a_list_that_changes() {
    let mut page = Page::open(scenes::ready(), 160, 45);
    page.press("tab enter down down enter");
    assert!(page.text().contains("enter use it   esc back"), "{}", page.text());
    // The model of the question goes away, so Enter is about another one.
    let mut state = scenes::ready();
    state.models.retain(|model| !model.id.contains("Qwen4"));
    page.app.take(Reply::State(Box::new(state)));
    let text = page.text();
    assert!(text.contains("enter use   esc back") && !text.contains("too large for this Mac"), "{text}");
}

#[test]
fn the_server_sends_the_log_only_while_a_column_shows_it() {
    for (keys, last) in
        [("l", Some(Role::System1)), ("l enter", None), ("l esc", None), ("l tab enter", Some(Role::System1))]
    {
        let mut page = Page::open(scenes::ready(), 160, 45);
        page.press(keys);
        let mut logs = page.app.orders.iter().filter_map(|order| match order {
            Order::Log { role } => Some(*role),
            _ => None,
        });
        assert_eq!(logs.next_back(), Some(last), "{keys}");
    }
}

#[test]
fn small_windows_show_the_question_and_the_keys() {
    for (width, height) in [(255, 7), (80, 24), (60, 16), (60, 10), (40, 10), (40, 9), (40, 7)] {
        let mut page = Page::open(scenes::ready(), width, height);
        page.press("tab enter found home down down down down down down enter");
        let text = page.text();
        let last = text.lines().last().unwrap().trim_start();
        assert!(text.contains("The owner asks") && text.contains("gemma-4"), "{width}x{height}\n{text}");
        assert!(last.starts_with("enter download it"), "{width}x{height}\n{text}");
    }
}
