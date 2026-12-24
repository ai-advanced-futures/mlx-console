//! Runs the screen in a test terminal, uses it, and takes pictures.
//!
//!     cargo run --example stage -- 160x45 busy shot:/tmp/busy.png press:enter sleep:300 text
//!
//! The first word is the size. The second word is a scene from `tests/all/stage/scenes.rs`, or
//! `live:FOLDER` to use a real server with this folder as its home. The words `light` and `frame`
//! change all pictures: they get light colors, or a thin line with round corners.

#[path = "../tests/all/stage/mod.rs"]
mod stage;

use stage::proto::{Reply, Role};
use stage::puppet::Puppet;
use stage::screen::{DARK, LIGHT, Screen};
use stage::{World, scenes};
use std::path::Path;
use std::time::Duration;

#[tokio::main]
async fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let size = |text: &str| text.split_once('x').map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap())).unwrap();
    let point = |text: &str| text.split_once(',').map(|(x, y)| (x.parse().unwrap(), y.parse().unwrap())).unwrap();
    let role = |text: &str| if text == "system1" { Role::System1 } else { Role::Inference };
    let (width, height): (u16, u16) = size(&words[0]);
    let mut world = World::new();
    let mut env = vec![("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];
    let given = std::env::var("STAGE_ENV").unwrap_or_default();
    env.extend(given.split(' ').filter_map(|pair| pair.split_once('=')));
    let puppet = match words[1].strip_prefix("live:") {
        Some(home) => {
            world.env.push(("HOME".into(), home.into()));
            None
        }
        None => Some(Puppet::open(&world, &scenes::scene(&words[1]))),
    };
    let has = |wanted: &str| words.iter().any(|word| word == wanted);
    let colors = if has("light") { LIGHT } else { DARK };
    let screen = Screen::open_with(&world, width, height, colors, &env);
    tokio::time::sleep(Duration::from_millis(700)).await;
    for word in &words[2..] {
        let (name, value) = word.split_once(':').unwrap_or((word, ""));
        match name {
            "press" => screen.press(value),
            "paste" => screen.paste(value),
            "click" => screen.click(point(value)),
            "hover" => screen.hover(point(value)),
            "on" => screen.hover(screen.find(value).expect("the text is on the screen")),
            "push" => screen.click(screen.find(value).expect("the text is on the screen")),
            "wheel" => screen.wheel((width / 2, height / 2), value.parse().unwrap()),
            "sleep" => tokio::time::sleep(Duration::from_millis(value.parse().unwrap())).await,
            "wait" => screen.wait(value).await,
            "resize" => {
                let (width, height) = size(value);
                screen.resize(width, height);
            }
            "scene" => puppet.as_ref().unwrap().show(&scenes::scene(value)),
            "found" => {
                let (role, text) = (role(value), String::new());
                let reply = Reply::Found { role, text, models: scenes::found(role), problem: None };
                puppet.as_ref().unwrap().reply(&reply);
            }
            "log" => {
                let reply = Reply::Log { role: role(value), fresh: true, lines: scenes::log() };
                puppet.as_ref().unwrap().reply(&reply);
            }
            "text" => println!("{}", screen.text()),
            "shot" => {
                // shot:FILE or shot:FILE@x,y,width,height or shot:FILE@x,y,width,height*2
                let (value, scale) = value.split_once('*').map_or((value, 1), |(a, b)| (a, b.parse().unwrap()));
                let (path, part) = value.split_once('@').map_or((value, None), |(path, part)| {
                    let numbers: Vec<u16> = part.split(',').map(|number| number.parse().unwrap()).collect();
                    (path, Some(numbers.try_into().unwrap()))
                });
                screen.picture(Path::new(path), part, scale, has("frame"));
            }
            // These words are for all pictures.
            "dark" | "light" | "frame" => {}
            _ => panic!("unknown step: {word}"),
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}
