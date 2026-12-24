//! The screen: the real program in a test terminal. Most tests use a server that the test controls.

use crate::stage::proto::{Call, End, Order, Reply, Role, State, Status};
use crate::stage::puppet::Puppet;
use crate::stage::screen::{DARK, SILENT, Screen};
use crate::stage::{self, World, scenes, until};
use serde_json::json;
use std::time::{Duration, Instant};

const FLASH: &str = "mlx-community/clef-flash-8bit";
const QWEN: &str = "mlx-community/Qwen3.6-35B-A3B-8bit";
const NEW: &str = "mlx-community/Qwen3.8-27B-4bit";
const COLOR: [(&str, &str); 2] = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];

async fn open(state: &State, width: u16, height: u16) -> (World, Puppet, Screen) {
    let world = World::new();
    let puppet = Puppet::open(&world, state);
    let screen = Screen::open(&world, width, height);
    screen.wait("Inference").await;
    (world, puppet, screen)
}

fn choose(role: Role, model: &str) -> Order {
    Order::Choose { role, model: Some(model.into()) }
}

fn found(role: Role, text: &str, count: usize) -> Reply {
    let models = scenes::found(role).into_iter().take(count).collect();
    Reply::Found { role, text: text.into(), models, problem: None }
}

/// Opens the model list of the selected column.
async fn open_models(puppet: &Puppet, screen: &Screen, role: Role) {
    screen.press("enter");
    assert_eq!(puppet.order().await, Order::Search { role, text: String::new() });
    screen.wait("On this Mac").await;
}

/// Opens the list of the inference models, with the models on Hugging Face.
async fn open_list(puppet: &Puppet, screen: &Screen) {
    screen.press("tab");
    open_models(puppet, screen, Role::Inference).await;
    puppet.reply(&found(Role::Inference, "", 5));
    screen.wait("Qwen3.8-27B-4bit").await;
}

/// Copies and edits stay in the test, and they do not go to this Mac.
const SAFE: [(&str, &str); 4] = [COLOR[0], COLOR[1], ("SSH_CONNECTION", "test"), ("EDITOR", "true")];

async fn pause(millis: u64) {
    tokio::time::sleep(Duration::from_millis(millis)).await;
}

#[tokio::test]
async fn each_state_has_a_picture_in_each_size() {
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
    let mut state = scenes::empty();
    let (_world, puppet, mut screen) = open(&state, 160, 45).await;
    screen.press("esc");
    for name in ["empty", "ready", "busy", "loading", "failed", "trouble"] {
        state = scenes::scene(name);
        puppet.show(&state);
        for (width, height) in sizes {
            screen.resize(width, height);
            // The work, the list, the log, and the help of both columns.
            for keys in ["", "enter", "found", "esc", "l", "l", "?", "?", "tab"] {
                match keys {
                    "found" => puppet.reply(&found(Role::Inference, "", 5)),
                    keys => screen.press(keys),
                }
                pause(25).await;
            }
            if height > 5 {
                screen.wait("Inference").await;
                let text = screen.text();
                let last = text.lines().nth(height as usize - 1).unwrap_or_default();
                assert!(last.trim_start().starts_with("enter choose a model"), "{name} {width}x{height}\n{text}");
                for role in Role::ALL {
                    if let Some(model) = state.desk(role).model.as_deref().filter(|_| width >= 60) {
                        assert!(text.contains(stage::proto::short_name(model)), "{name} {width}x{height}\n{text}");
                    }
                }
            }
        }
    }
    screen.resize(20, 3);
    screen.wait("Make this window").await;
    screen.resize(160, 45);
    screen.wait("System 1").await;
    screen.press("q");
    assert_eq!(screen.end().await, 0);
}

#[tokio::test]
async fn the_first_start_asks_for_both_models() {
    let (_world, puppet, screen) = open(&scenes::empty(), 160, 45).await;
    screen.wait("On this Mac").await;
    assert!(screen.text().contains("clef-flash-8bit  mlx-community"));
    // The list looks for new models, too.
    let search = |role| Order::Search { role, text: String::new() };
    assert_eq!(puppet.order().await, search(Role::System1));
    screen.press("down");
    screen.press("enter");
    assert_eq!(puppet.order().await, choose(Role::System1, FLASH));
    // The second list opens by itself.
    assert_eq!(puppet.order().await, search(Role::Inference));
    screen.wait("Qwen3-0.6B-4bit").await;
    screen.press("enter");
    assert_eq!(puppet.order().await, choose(Role::Inference, QWEN));
    screen.wait_gone("On this Mac").await;
}

#[tokio::test]
async fn the_list_shows_what_fits_and_the_place_in_the_memory() {
    let (_world, _puppet, screen) = open(&scenes::ready(), 160, 45).await;
    screen.press("tab");
    screen.press("enter");
    screen.wait("On this Mac").await;
    let has = |parts: [&str; 3]| screen.text().lines().any(|line| parts.iter().all(|part| line.contains(part)));
    assert!(has(["Qwen3.6-35B-A3B-8bit  ", "35.3 GB       fits", "71 tokens/s"]), "{}", screen.text());
    assert!(has(["Qwen4-235B-A22B-4bit", "123 GB", "too large"]), "{}", screen.text());
    // The memory bar shows the free memory with the selected model in place of the old one.
    screen.wait("Free  21.1 GB").await;
    screen.press("down");
    screen.wait("Free  56.1 GB").await;
    // The mouse selects, too.
    let (x, y) = screen.find("Qwen4-235B-A22B-4bit").unwrap();
    screen.hover((x, y));
    screen.wait_gone("Free  ").await;
}

#[tokio::test]
async fn a_refused_request_does_not_look_like_a_waiting_one() {
    let mut state = scenes::ready();
    let call = |id, end| Call { id, at: scenes::now(), questions: 1, end, ..Call::default() };
    state.system1.calls = (1..4).map(|id| call(id, End::Failed("the state is empty".into()))).collect();
    let (_world, puppet, screen) = open(&state, 160, 45).await;
    screen.wait("the state is empty").await;
    // There is no time to show: not in the list, and not at the side of the chart.
    let text = screen.text();
    assert!(!text.contains("waits") && !text.contains(" 1 ms"), "{text}");
    state.system1.running = vec![call(9, End::Open)];
    puppet.show(&state);
    screen.wait("waits").await;
}

#[tokio::test]
async fn a_risk_needs_a_second_enter() {
    let (_world, puppet, screen) = open(&scenes::ready(), 160, 45).await;
    open_list(&puppet, &screen).await;

    // Too large for this Mac.
    screen.press("down");
    screen.press("down");
    screen.press("enter");
    screen.wait("too large for this Mac, so it can fail.").await;
    // Another row takes the question away.
    screen.press("up");
    screen.wait_gone("Press enter again to").await;
    screen.press("down");
    screen.press("enter");
    screen.wait("Press enter again to").await;
    assert_eq!(puppet.orders(), []);
    screen.press("enter");
    assert_eq!(puppet.order().await, choose(Role::Inference, "mlx-community/Qwen4-235B-A22B-4bit"));

    // The owner asks for a login.
    open_models(&puppet, &screen, Role::Inference).await;
    screen.wait("gemma-4-31b-it-4bit").await;
    // A second click on the row is not an answer, because it can be a double click.
    let row = screen.find("gemma-4-31b-it-4bit").unwrap();
    screen.click(row);
    screen.click(row);
    screen.wait("huggingface.co/mlx-community/gemma-4-31b-it-4bit.").await;
    screen.wait("enter download it   esc back").await;
    assert_eq!(puppet.orders(), []);
    // Escape closes the question, and the list stays.
    screen.press("esc");
    screen.wait_gone("The owner asks for a login").await;
    assert!(screen.text().contains("On this Mac"), "{}", screen.text());

    // The model contains its own program.
    screen.press("tab");
    open_models(&puppet, &screen, Role::System1).await;
    puppet.reply(&found(Role::System1, "", 5));
    screen.wait("clef-2-4bit").await;
    screen.click(screen.find("clef-2-4bit").unwrap());
    screen.wait("trust mlx-community?").await;
    assert_eq!(puppet.orders(), []);
    screen.press("enter");
    let model = "mlx-community/clef-2-4bit".to_string();
    assert_eq!(puppet.order().await, Order::Download { role: Role::System1, model });
}

#[tokio::test]
async fn typing_searches_one_time_after_a_pause() {
    let (_world, puppet, screen) = open(&scenes::ready(), 160, 45).await;
    screen.press("tab");
    screen.press("enter");
    screen.wait("On this Mac").await;
    let search = |text: &str| Order::Search { role: Role::Inference, text: text.into() };
    assert_eq!(puppet.order().await, search(""));
    for letter in ["q", "w", "e", "n", "3", ".", "8"] {
        screen.press(letter);
    }
    screen.wait("› qwen3.8").await;
    // No model on this Mac has this name.
    screen.wait_gone("On this Mac").await;
    assert_eq!(puppet.order().await, search("qwen3.8"));
    // A late answer to an old search changes nothing.
    puppet.reply(&found(Role::Inference, "qw", 5));
    puppet.reply(&found(Role::Inference, "qwen3.8", 1));
    screen.wait("Qwen3.8-27B-4bit  mlx-community").await;
    screen.wait("412k downloads").await;
    assert!(!screen.text().contains("gpt-oss"));
    screen.press("enter");
    assert_eq!(puppet.order().await, Order::Download { role: Role::Inference, model: NEW.into() });

    screen.press("enter");
    screen.wait("On this Mac").await;
    screen.press("é");
    screen.wait_gone("On this Mac").await;
    screen.press("backspace");
    screen.wait("On this Mac").await;
    let problem = Some("Hugging Face does not answer".to_string());
    puppet.reply(&Reply::Found { role: Role::Inference, text: String::new(), models: vec![], problem });
    screen.wait("On Hugging Face  Hugging Face does not answer").await;
}

#[tokio::test]
async fn the_list_tells_why_a_model_on_this_mac_cannot_run() {
    let (_world, _puppet, screen) = open(&scenes::ready(), 160, 45).await;
    screen.press("enter");
    screen.wait("On this Mac").await;
    assert!(!screen.text().contains("laya"));
    screen.press("laya");
    screen.wait("laya  no config.json").await;
}

#[tokio::test]
async fn a_download_can_stop_continue_and_go_away() {
    let mut state = scenes::loading();
    let (_world, puppet, screen) = open(&state, 160, 45).await;
    screen.wait("84 MB/s   1 min 43 s left   46%").await;
    screen.wait("The model starts when the download is complete.").await;
    screen.press("tab");
    screen.press("enter");
    let search = Order::Search { role: Role::Inference, text: String::new() };
    assert_eq!(puppet.order().await, search);
    screen.wait("enter stop the download").await;
    screen.press("home");
    screen.press("enter");
    assert_eq!(puppet.order().await, Order::StopDownload { model: NEW.into() });
    state.downloads[0].stopped = true;
    state.inference.next = None;
    puppet.show(&state);
    screen.wait("stopped at 46%").await;
    screen.wait("delete remove the download").await;
    // A question comes first. A second press of the same key is not an answer.
    screen.press("delete");
    screen.wait("This removes 6.9 GB of 15.0 GB from this Mac.").await;
    screen.press("backspace");
    screen.press("esc");
    screen.wait_gone("This removes").await;
    screen.press("enter");
    assert_eq!(puppet.order().await, Order::Download { role: Role::Inference, model: NEW.into() });
    screen.press("enter");
    assert_eq!(puppet.order().await, search);
    screen.wait("Downloads").await;
    screen.press("home");
    screen.press("backspace");
    screen.wait("enter remove the download   esc keep it").await;
    screen.press("enter");
    assert_eq!(puppet.order().await, Order::ForgetDownload { model: NEW.into() });
}

#[tokio::test]
async fn the_problem_of_a_download_is_complete_in_each_size() {
    let mut state = scenes::failed();
    let (_world, puppet, screen) = open(&state, 160, 45).await;
    let problem = "The download needs 8.7 GB, but the disk has only 3.1 GB free";
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    for (width, height) in [(160, 45), (92, 30), (80, 24), (60, 24), (40, 24)] {
        screen.resize(width, height);
        screen.press("tab");
        screen.until(problem, |text| words(text).contains(problem)).await;
        screen.wait("stopped at 46%").await;
        // The list has it too, below the models.
        screen.press("enter");
        screen.press("home");
        screen.wait("On this Mac").await;
        screen.until(problem, |text| words(text).contains(problem)).await;
        screen.press("esc");
        screen.wait_gone("On this Mac").await;
        screen.press("tab");
    }
    // This problem ends by itself.
    screen.resize(160, 45);
    state.downloads[0].stopped = false;
    state.downloads[0].problem = Some("Hugging Face does not answer".into());
    puppet.show(&state);
    screen.wait("waits at 46%").await;
    screen.wait("The download continues by itself.").await;
}

#[tokio::test]
async fn enter_takes_the_model_that_the_screen_shows() {
    let mut state = scenes::ready();
    let (_world, puppet, screen) = open(&state, 160, 45).await;
    open_list(&puppet, &screen).await;
    screen.hover(screen.find("Qwen3.8-27B-4bit").unwrap());
    screen.wait("Free  41.4 GB").await;
    // More models come, and the row of this one is now another one.
    let mut model = state.models.iter().find(|model| model.role == Role::Inference).unwrap().clone();
    for name in ["a", "b", "c"] {
        model.id = format!("aa/new-{name}");
        state.models.insert(0, model.clone());
    }
    puppet.show(&state);
    screen.wait("new-c").await;
    screen.press("enter");
    assert_eq!(puppet.order().await, Order::Download { role: Role::Inference, model: NEW.into() });

    // A name and Enter in one moment: the first model with this name is not on this Mac, so nothing starts.
    open_models(&puppet, &screen, Role::Inference).await;
    screen.press("gpt-oss\r");
    screen.wait("› gpt-oss").await;
    screen.wait("gpt-oss-120b-MXFP4-Q8  mlx-comm…").await;
    assert_eq!(puppet.orders(), []);
    // The old answer shows only models with this name.
    assert!(!screen.text().contains("GLM-5"), "{}", screen.text());
}

#[tokio::test]
async fn a_key_acts_at_once() {
    let (_world, puppet, screen) = open(&scenes::ready(), 160, 45).await;
    pause(1200).await;
    for turn in 0..12 {
        let role = Role::System1;
        let (key, order) = if turn % 2 == 0 { ("s", Order::Stop { role }) } else { ("r", Order::Restart { role }) };
        let start = Instant::now();
        screen.press(key);
        assert_eq!(puppet.order().await, order);
        let time = start.elapsed();
        assert!(time < Duration::from_millis(300), "key {turn} waited {time:?}");
        pause(37 * turn).await;
    }
}

#[tokio::test]
async fn a_paste_is_a_text_and_not_keys() {
    let world = World::new();
    world.settings("[keys]\nhelp = \"f5\"");
    let puppet = Puppet::open(&world, &scenes::ready());
    let screen = Screen::open_with(&world, 160, 45, DARK, &SAFE);
    screen.wait("Inference").await;
    screen.paste("srlQQq\r");
    screen.press("enter");
    screen.wait("Type a name").await;
    let search = Order::Search { role: Role::System1, text: String::new() };
    assert_eq!(puppet.order().await, search);
    // The help page has no text field.
    screen.press("\x1b[15~");
    screen.wait("Keys").await;
    screen.paste("laya");
    screen.press("esc");
    screen.wait("Type a name").await;
    screen.paste("https://huggingface.co/mlx-community/clef-2-4bit/tree/main\n");
    screen.wait("› mlx-community/clef-2-4bit▏").await;
    // The usual keys of a terminal remove a word and the line.
    screen.press(" and more");
    screen.press("\x17");
    screen.wait("› mlx-community/clef-2-4bit and ▏").await;
    screen.press("\x1b\x7f");
    screen.wait("› mlx-community/clef-2-4bit ▏").await;
    screen.press("\x15");
    screen.wait("Type a name").await;
}

#[tokio::test]
async fn escape_and_a_key_in_one_moment_are_two_keys() {
    let (_world, puppet, screen) = open(&scenes::ready(), 160, 45).await;
    open_models(&puppet, &screen, Role::System1).await;
    screen.press("\x1bs");
    assert_eq!(puppet.order().await, Order::Stop { role: Role::System1 });
    screen.wait_gone("On this Mac").await;
    // Alt and an arrow is one key, and it does nothing.
    open_models(&puppet, &screen, Role::System1).await;
    screen.press("\x1b[1;3B");
    pause(100).await;
    assert!(screen.text().contains("On this Mac"), "{}", screen.text());
}

#[tokio::test]
async fn escape_and_a_mouse_move_in_one_moment_type_nothing() {
    let world = World::new();
    world.settings("[keys]\nhelp = \"f5\"");
    let puppet = Puppet::open(&world, &scenes::ready());
    let screen = Screen::open_with(&world, 160, 45, DARK, &SAFE);
    screen.wait("Inference").await;
    open_models(&puppet, &screen, Role::System1).await;
    for code in ["\x1b[<35;60;20M", "\x1b[A", "\x1b[15~"] {
        // Escape closes the help page, and the list with its text field stays.
        screen.press("\x1b[15~");
        screen.wait("Copy the address of the model.").await;
        screen.write(&format!("\x1b{code}"));
        screen.wait("On this Mac").await;
        pause(100).await;
        assert!(screen.text().contains("Type a name"), "{code:?}\n{}", screen.text());
    }
    // The same letters some time after Escape are from the user.
    screen.press("\x1b[15~");
    screen.wait("Copy the address of the model.").await;
    screen.press("esc");
    screen.wait("On this Mac").await;
    pause(50).await;
    screen.press("[1;2<M");
    screen.wait("› [1;2<M▏").await;
}

#[tokio::test]
async fn a_slow_terminal_does_not_press_keys() {
    let world = World::new();
    let puppet = Puppet::open(&world, &scenes::ready());
    let screen = Screen::open_with(&world, 160, 45, SILENT, &SAFE);
    screen.wait("Inference").await;
    // The colors are not known, so the screen paints its own background.
    screen.until("a background", |_| screen.back(0, 0).is_some() && screen.back(159, 44).is_some()).await;
    for end in ["\x1b\\", "\x07"] {
        // `r` and `e` are keys of the screen.
        screen.write(&format!("\x1b]10;rgb:eeee/cccc/ssss{end}"));
        screen.write(&format!("\x1b]11;rgb:1515/{}", if end.len() == 1 { "1919/1f1f\x07" } else { "1919/1f1f\x1b\\" }));
    }
    screen.press("l");
    assert_eq!(puppet.order().await, Order::Log { role: Some(Role::System1) });
    assert!(!screen.text().contains("Copied"), "{}", screen.text());
}

#[tokio::test]
async fn a_theme_can_be_the_opposite_of_the_terminal() {
    let world = World::new();
    world.settings("");
    let text = world.config();
    std::fs::write(world.path(".config/mlx-console/config.toml"), format!("theme = \"light\"\n{text}")).unwrap();
    let _puppet = Puppet::open(&world, &scenes::busy());
    let screen = Screen::open(&world, 160, 45);
    screen.wait("Inference").await;
    let is_painted = |_: &str| (0..160).all(|x| (0..45).all(|y| screen.back(x, y).is_some()));
    screen.until("a background for each cell", is_painted).await;
    // A terminal with the same kind of colors keeps its own ones.
    let world = World::new();
    let _puppet = Puppet::open(&world, &scenes::busy());
    let screen = Screen::open(&world, 160, 45);
    screen.wait("choose a model").await;
    assert!(screen.back(0, 0).is_none() && screen.back(159, 44).is_none());
}

#[tokio::test]
async fn a_port_in_use_is_not_an_address_of_the_model() {
    let mut state = scenes::ready();
    let program = "Python uses it (process 4242)";
    state.system1.blocked.insert(8001, program.into());
    state.inference.blocked.insert(8003, program.into());
    let world = World::new();
    let _puppet = Puppet::open(&world, &state);
    let screen = Screen::open_with(&world, 160, 45, DARK, &SAFE);
    screen.wait("Port 8001: Python uses it (process 4242)").await;
    screen.wait("Port 8003: Python uses it (process 4242)").await;
    screen.wait("curl http://127.0.0.1:8002/v1/systemone").await;
    screen.press("c");
    screen.wait("Copied http://127.0.0.1:8002").await;
    // The other model has no open port.
    screen.wait("No program can call this model.").await;
    screen.press("tab");
    screen.wait("Inference ━").await;
    screen.wait_gone("Copied").await;
    assert!(!screen.text().contains("copy the address"), "{}", screen.text());
    // The narrowest column shows the problem too.
    screen.resize(40, 24);
    screen.wait("Port 8003: Python uses it").await;
}

#[tokio::test]
async fn the_log_stays_still_while_the_user_reads_it() {
    let (_world, puppet, screen) = open(&scenes::ready(), 160, 45).await;
    screen.press("tab");
    screen.press("l");
    assert_eq!(puppet.order().await, Order::Log { role: Some(Role::Inference) });
    let log = |fresh, lines| Reply::Log { role: Role::Inference, fresh, lines };
    puppet.reply(&log(true, (0..200).map(|number| format!("line {number:03}")).collect()));
    screen.wait("line 199").await;
    screen.press("pageup");
    screen.wait_gone("line 199").await;
    screen.wait("line 189").await;
    // The numbers glide to their place at the start.
    pause(800).await;
    let before = screen.text();
    puppet.reply(&log(false, vec!["a new line".into(), "x".repeat(300), "one more".into()]));
    pause(200).await;
    assert_eq!(screen.text(), before);
    screen.press("end");
    screen.wait("one more").await;
    // At the end, the log follows the newest line again.
    puppet.reply(&log(false, vec!["the last line".into()]));
    screen.wait("the last line").await;
}

#[tokio::test]
async fn the_screen_shows_that_the_models_stop() {
    let mut state = scenes::ready();
    let (_world, puppet, mut screen) = open(&state, 160, 45).await;
    screen.press("Q");
    screen.wait("Press Q again to stop both models").await;
    // The second press is too late, so it is a first one again.
    screen.wait_gone("Press Q again").await;
    screen.press("Q");
    screen.wait("Press Q again").await;
    assert_eq!(puppet.orders(), []);
    screen.press("Q");
    assert_eq!(puppet.order().await, Order::Shutdown);
    screen.wait("The models stop, then this screen closes").await;
    (state.system1.status, state.inference.status) = (Status::Stopping, Status::Stopping);
    puppet.show(&state);
    screen.until("both models stop", |text| text.matches("The memory becomes free.").count() == 2).await;
    // Other keys do nothing now, and the user can leave before the end.
    screen.press("r");
    screen.press("enter");
    pause(100).await;
    assert_eq!(puppet.orders(), []);
    screen.press("q");
    assert_eq!(screen.end().await, 0);
    assert!(screen.text().contains("The models stop"), "{}", screen.text());
}

#[tokio::test]
async fn small_windows_show_the_question_and_the_keys() {
    let (_world, puppet, screen) = open(&scenes::ready(), 160, 45).await;
    open_list(&puppet, &screen).await;
    screen.click(screen.find("gemma-4-31b-it-4bit").unwrap());
    screen.wait("The owner asks for a login.").await;
    for (width, height) in [(255, 7), (80, 24), (60, 16), (60, 10), (40, 10), (40, 9), (40, 7)] {
        screen.resize(width, height);
        screen
            .until("the question and the keys", |text| {
                let last = text.lines().nth(height as usize - 1).unwrap_or_default();
                text.contains("The owner asks")
                    && text.contains("gemma-4")
                    && last.trim_start().starts_with("enter download it")
            })
            .await;
    }
}

#[tokio::test]
async fn the_help_page_moves_in_a_small_window() {
    let world = World::new();
    world.settings("[keys]\nhelp = [\"?\", \"f5\"]\nrestart = []");
    let puppet = Puppet::open(&world, &scenes::ready());
    let mut screen = Screen::open_with(&world, 60, 16, DARK, &SAFE);
    screen.wait("Inference").await;
    screen.press("?");
    screen.wait("Keys").await;
    assert!(!screen.text().contains("Mouse"), "{}", screen.text());
    screen.press("end");
    screen.wait("Through the requests").await;
    assert!(!screen.text().contains("Keys"), "{}", screen.text());
    screen.press("home");
    screen.wait("Keys").await;
    screen.wheel((10, 8), 3);
    screen.wait_gone("Keys").await;
    screen.press("esc");
    screen.wait("Inference").await;

    // The page is on top of the list, and Escape closes only the page.
    screen.resize(160, 45);
    open_models(&puppet, &screen, Role::System1).await;
    screen.press("\x1b[15~");
    screen.wait("Copy the address of the model.").await;
    // This action has no key, so the page does not have it.
    assert!(!screen.text().contains("Start the model again."), "{}", screen.text());
    screen.press("esc");
    screen.wait("On this Mac").await;
    screen.press("esc");
    screen.wait("choose a model").await;
    assert!(!screen.text().contains("restart"), "{}", screen.text());
    screen.press("r");
    // A key of the page closes it and does its work.
    screen.press("?");
    screen.wait("Copy the address of the model.").await;
    screen.press("s");
    screen.wait_gone("Copy the address of the model.").await;
    assert_eq!(puppet.order().await, Order::Stop { role: Role::System1 });
    screen.press("ctrl+c");
    assert_eq!(screen.end().await, 0);
}

#[tokio::test]
async fn the_screen_tells_what_the_user_can_do() {
    let mut state = scenes::ready();
    state.system1.model = Some("me/gone".into());
    state.system1.status = Status::Failed("gone is not on this Mac".into());
    let world = World::new();
    // The file has an error, so the copy of the last correct settings gives the keys.
    std::fs::create_dir_all(world.path(".local/state/mlx-console")).unwrap();
    std::fs::write(world.path(".local/state/mlx-console/config.toml"), "[keys]\nclose = \"x\"\nchoose = \"m\"")
        .unwrap();
    std::fs::write(world.path(".config/mlx-console/config.toml"), "[keys]\nclose = 1").unwrap();
    let _puppet = Puppet::open(&world, &state);
    let mut screen = Screen::open(&world, 160, 45);
    screen.wait("Gone is not on this Mac").await;
    // A new start cannot help, but another model can.
    screen.wait("Press m to choose a model.").await;
    screen.wait("x close").await;
    screen.press("x");
    assert_eq!(screen.end().await, 0);
}

#[tokio::test]
async fn the_wrong_editor_gives_a_message() {
    let world = World::new();
    std::fs::remove_file(world.path(".config/mlx-console/config.toml")).unwrap();
    let _puppet = Puppet::open(&world, &scenes::ready());
    let screen = Screen::open_with(&world, 160, 45, DARK, &[COLOR[0], COLOR[1], ("EDITOR", "no-such-editor -w")]);
    screen.wait("Inference").await;
    screen.press("e");
    screen.wait("Cannot start your editor: no-such-editor -w").await;
    // The settings of a new user are there now.
    assert!(world.config().contains("[keys]"));
}

#[tokio::test]
async fn keys_control_the_selected_model() {
    let mut state = scenes::ready();
    let (_world, puppet, mut screen) = open(&state, 160, 45).await;
    screen.press("s");
    assert_eq!(puppet.order().await, Order::Stop { role: Role::System1 });
    state.system1.status = Status::Stopped;
    puppet.show(&state);
    screen.wait("Press s to start the model.").await;
    screen.press("s");
    assert_eq!(puppet.order().await, Order::Start { role: Role::System1 });
    screen.press("tab");
    screen.press("r");
    assert_eq!(puppet.order().await, Order::Restart { role: Role::Inference });
    screen.press("l");
    assert_eq!(puppet.order().await, Order::Log { role: Some(Role::Inference) });
    puppet.reply(&Reply::Log { role: Role::Inference, fresh: true, lines: scenes::log() });
    screen.wait("ValueError: the prompt is longer").await;
    puppet.reply(&Reply::Log { role: Role::Inference, fresh: false, lines: vec!["a new line".into()] });
    screen.wait("a new line").await;
    screen.press("home");
    screen.wait_gone("a new line").await;
    screen.wait("Inference starts: python").await;
    screen.press("end");
    screen.wait("a new line").await;
    screen.press("esc");
    assert_eq!(puppet.order().await, Order::Log { role: None });
    screen.press("?");
    screen.wait("~/.config/mlx-console/config.toml").await;
    screen.press("esc");
    screen.wait("Qwen3.6-35B-A3B-8bit").await;

    // To stop all, the key must come two times in a row.
    screen.press("Q");
    screen.wait("Press Q again").await;
    screen.press("tab");
    screen.press("Q");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(puppet.orders(), []);
    screen.press("Q");
    assert_eq!(puppet.order().await, Order::Shutdown);
    puppet.close();
    assert_eq!(screen.end().await, 0);
    assert!(screen.text().contains("mlx-console stopped"), "{}", screen.text());
}

#[tokio::test]
async fn the_mouse_can_do_the_same() {
    let (_world, puppet, screen) = open(&scenes::busy(), 160, 45).await;
    // The large number shows the request under the mouse, in the list and in the chart.
    screen.wait("last decision, usually").await;
    let (x, y) = screen.find("Questions").unwrap();
    screen.hover((x, y + 3));
    screen.wait("1 question at").await;
    screen.hover((x, y - 3));
    screen.until("the number of a bar", |text| text.contains("questions at")).await;
    screen.hover(screen.find("at least one question is required").unwrap());
    screen.wait("failed at").await;
    screen.hover((0, 0));
    screen.wait("last decision, usually").await;
    screen.hover((140, y - 3));
    screen.wait("at this moment").await;

    screen.click(screen.find("Inference").unwrap());
    screen.wait("Inference ━").await;
    screen.click(screen.find("r restart").unwrap());
    assert_eq!(puppet.order().await, Order::Restart { role: Role::Inference });
    let (x, y) = screen.find("http://127.0.0.1:8003").unwrap();
    screen.click((x, y - 1));
    assert_eq!(puppet.order().await, Order::Search { role: Role::Inference, text: String::new() });
    screen.wait("On this Mac").await;
    screen.click(screen.find("Qwen3-0.6B-4bit").unwrap());
    assert_eq!(puppet.order().await, choose(Role::Inference, "mlx-community/Qwen3-0.6B-4bit"));
    // The wheel moves through the requests of the column under the mouse.
    let (x, y) = screen.find("Questions").unwrap();
    screen.wheel((x, y + 3), 2);
    screen.until("the second request", |text| text.contains("questions at")).await;
}

#[tokio::test]
async fn an_address_goes_to_the_clipboard() {
    let world = World::new();
    let puppet = Puppet::open(&world, &scenes::ready());
    // Over SSH, the terminal has the clipboard. So this test does not change the one of this Mac.
    let env = [COLOR[0], COLOR[1], ("SSH_CONNECTION", "test")];
    let screen = Screen::open_with(&world, 160, 45, DARK, &env);
    screen.wait("http://127.0.0.1:8002").await;
    screen.click(screen.find("http://127.0.0.1:8002").unwrap());
    screen.wait("Copied http://127.0.0.1:8002").await;
    // `http://127.0.0.1:8002` in Base64.
    let raw = String::from_utf8_lossy(&screen.raw()).to_string();
    assert!(raw.contains("]52;c;aHR0cDovLzEyNy4wLjAuMTo4MDAy"));
    screen.press("c");
    screen.wait("Copied http://127.0.0.1:8001").await;
    assert_eq!(puppet.orders(), []);
}

#[tokio::test]
async fn the_settings_of_the_user_apply_at_once() {
    let world = World::new();
    world.settings("[keys]\nclose = \"x\"\nswitch = \"f5\"");
    let puppet = Puppet::open(&world, &scenes::ready());
    let mut screen = Screen::open(&world, 160, 45);
    screen.wait("x close").await;
    screen.press("q");
    screen.press("\x1b[15~");
    screen.press("r");
    assert_eq!(puppet.order().await, Order::Restart { role: Role::Inference });

    let config = world.config();
    let write = |text: String| std::fs::write(world.path(".config/mlx-console/config.toml"), text).unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    write(config.replace("\"x\"", "\"y\""));
    screen.wait("y close").await;
    // A theme that does not exist is a problem, and the screen continues.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    write(format!("theme = \"sea\"\n{config}"));
    screen.wait("there is no theme file ~/.config/mlx-console/themes/sea.toml").await;
    let themes = world.path(".config/mlx-console/themes");
    std::fs::create_dir_all(&themes).unwrap();
    std::fs::write(themes.join("sea.toml"), "system1 = \"#010203\"\nbackground = \"#040506\"").unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    write(format!("theme = \"sea\"\n\n{config}"));
    screen.wait_gone("there is no theme file").await;
    until("the colors of the theme", || {
        let raw = String::from_utf8_lossy(&screen.raw()).to_string();
        raw.contains("8;2;1;2;3") && raw.contains("48;2;4;5;6")
    })
    .await;
    // A change in the theme file shows at once.
    std::fs::write(themes.join("sea.toml"), "system1 = \"#0a0b0c\"").unwrap();
    until("the new color", || String::from_utf8_lossy(&screen.raw()).contains("8;2;10;11;12")).await;
    screen.press("x");
    assert_eq!(screen.end().await, 0);
}

#[tokio::test]
async fn the_editor_of_the_user_opens_the_settings() {
    let world = World::new();
    let _puppet = Puppet::open(&world, &scenes::ready());
    let env = [COLOR[0], COLOR[1], ("EDITOR", "sh -c 'cat \"$0\"; echo EDITOR; read line'")];
    let screen = Screen::open_with(&world, 160, 45, DARK, &env);
    screen.wait("Inference").await;
    screen.press("e");
    screen.wait("# my note").await;
    screen.wait("EDITOR").await;
    screen.press("enter");
    screen.wait_gone("# my note").await;
    screen.wait("choose a model").await;
    // The keys work after the editor, too.
    screen.press("?");
    screen.wait("Copy the address of the model.").await;
}

#[tokio::test]
async fn the_terminal_is_clean_after_the_screen() {
    let (_world, _puppet, mut screen) = open(&scenes::ready(), 160, 45).await;
    screen.press("ctrl+c");
    assert_eq!(screen.end().await, 0);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let raw = String::from_utf8_lossy(&screen.raw()).to_string();
    for (on, off) in [
        ("\x1b[?1049h", "\x1b[?1049l"),
        ("\x1b[?25l", "\x1b[?25h"),
        ("\x1b[?1003h", "\x1b[?1003l"),
        ("\x1b[?2004h", "\x1b[?2004l"),
    ] {
        assert!(raw.contains(on) && raw.rfind(off) > raw.rfind(on), "{on:?} is not on, or it stays on");
    }
    let last = "clef-8bit and Qwen3.6-35B-A3B-8bit continue. To stop them: mlx-console stop";
    assert!(screen.text().contains(last), "{}", screen.text());

    // A signal leaves a clean terminal, too.
    for signal in [libc::SIGINT, libc::SIGTERM] {
        let (_world, _puppet, mut screen) = open(&scenes::ready(), 160, 45).await;
        stage::signal(screen.process() as i32, signal);
        assert_eq!(screen.end().await, 0);
        pause(50).await;
        let raw = String::from_utf8_lossy(&screen.raw()).to_string();
        let (_, end) = raw.rsplit_once("\x1b[?1049l").unwrap();
        assert_eq!(end.replace("\x1b[?25h", ""), "");
    }
}

#[tokio::test]
async fn a_user_can_have_no_colors_and_no_motion() {
    let world = World::new();
    world.settings("");
    let text = format!("motion = false\nmouse = false\n{}", world.config());
    std::fs::write(world.path(".config/mlx-console/config.toml"), text).unwrap();
    let _puppet = Puppet::open(&world, &scenes::busy());
    let screen = Screen::open_with(&world, 160, 45, DARK, &[COLOR[0], COLOR[1], ("NO_COLOR", "1")]);
    screen.wait("Inference").await;
    // The first picture has the final values already.
    assert!(screen.text().contains("clef-8bit  28.8 GB"), "{}", screen.text());
    let raw = String::from_utf8_lossy(&screen.raw()).to_string();
    assert!(!raw.contains("8;2;") && !raw.contains("8;5;"));
    assert!(!raw.contains("\x1b[?1003h"));
}

#[tokio::test]
async fn the_screen_waits_quietly() {
    let (_world, _puppet, screen) = open(&scenes::ready(), 160, 45).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let before = screen.raw().len();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(screen.raw().len(), before, "the screen draws without a reason");
}

#[tokio::test]
async fn a_new_user_starts_two_models_and_they_stay() {
    let mut world = World::new();
    world.model("me/clef-a", "clef", 1000, json!({}));
    world.model("me/clef-b", "clef", 1000, json!({}));
    world.model("me/writer", "qwen3", 1000, json!({"speed": 400}));
    // No Hugging Face in this test.
    world.env.push(("HF_ENDPOINT".into(), "http://127.0.0.1:9".into()));
    let mut screen = Screen::open(&world, 160, 45);
    screen.wait("clef-b").await;
    screen.press("down");
    screen.press("enter");
    screen.wait("writer").await;
    screen.press("enter");
    screen.until("both models are ready", |text| text.matches(" ready").count() == 2).await;
    screen.wait("No requests yet").await;
    assert!(world.config().contains("model = \"me/clef-b\"") && world.config().contains("model = \"me/writer\""));

    let ask = json!({"state": "x", "questions": {"a": {"type": "noul", "instructions": "b"}}});
    assert_eq!(world.post(Role::System1, "/v1/systemone", ask.clone()).await.0, 200);
    screen.wait("last decision, usually").await;
    screen.press("q");
    assert_eq!(screen.end().await, 0);

    // The models work without the screen, and the next screen shows them at once.
    assert_eq!(world.post(Role::System1, "/v1/systemone", ask.clone()).await.0, 200);
    let mut screen = Screen::open(&world, 160, 45);
    screen.wait("last decision, usually").await;
    assert_eq!(screen.text().matches(" ready").count(), 2, "{}", screen.text());
    screen.press("Q");
    screen.wait("Press Q again").await;
    screen.press("Q");
    assert_eq!(screen.end().await, 0);
    assert_eq!(world.programs(), Vec::<u32>::new());

    // The next start brings the same models back.
    let mut screen = Screen::open(&world, 160, 45);
    screen.until("both models are ready", |text| text.matches(" ready").count() == 2).await;
    assert_eq!(world.post(Role::System1, "/v1/systemone", ask).await.0, 200);
    screen.press("Q");
    screen.wait("Press Q again").await;
    screen.press("Q");
    assert_eq!(screen.end().await, 0);
}
