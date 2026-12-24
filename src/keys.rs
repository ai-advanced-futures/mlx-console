//! Keys as text: `q`, `Q`, `ctrl+c`, `enter`, `f5`.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{Deserialize, Deserializer, de};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    code: KeyCode,
    ctrl: bool,
}

/// One key or more for one action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys(Vec<Key>);

const NAMES: [(&str, KeyCode); 14] = [
    ("enter", KeyCode::Enter),
    ("tab", KeyCode::Tab),
    ("esc", KeyCode::Esc),
    ("space", KeyCode::Char(' ')),
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pageup", KeyCode::PageUp),
    ("pagedown", KeyCode::PageDown),
];

impl Key {
    fn parse(text: &str) -> Option<Key> {
        let (ctrl, name) = match text.strip_prefix("ctrl+") {
            Some(name) => (true, name),
            None => (false, text),
        };
        let mut chars = name.chars();
        let code = match (chars.next(), chars.next()) {
            (Some(one), None) => KeyCode::Char(one),
            _ => match NAMES.iter().find(|(known, _)| *known == name) {
                Some((_, code)) => *code,
                None => KeyCode::F(name.strip_prefix('f')?.parse().ok().filter(|n| (1..=12).contains(n))?),
            },
        };
        Some(Key { code, ctrl })
    }

    /// The screen uses these keys itself, to move and to edit.
    pub fn is_fixed(self) -> bool {
        use KeyCode::*;
        !self.ctrl && matches!(self.code, Esc | Up | Down | Home | End | PageUp | PageDown | Backspace | Delete)
    }

    /// In a text field, this key writes a letter.
    fn is_letter(self) -> bool {
        !self.ctrl && matches!(self.code, KeyCode::Char(_))
    }

    fn is(self, event: &KeyEvent) -> bool {
        // With two columns, back and forward are the same.
        let code = if event.code == KeyCode::BackTab { KeyCode::Tab } else { event.code };
        self.code == code && self.ctrl == event.modifiers.contains(KeyModifiers::CONTROL) && !has_alt(event)
    }
}

/// Alt and a letter is not that letter.
pub fn has_alt(event: &KeyEvent) -> bool {
    event.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META)
}

impl fmt::Display for Key {
    fn fmt(&self, out: &mut fmt::Formatter) -> fmt::Result {
        if self.ctrl {
            out.write_str("ctrl+")?;
        }
        match (NAMES.iter().find(|(_, code)| *code == self.code), self.code) {
            (Some((name, _)), _) => out.write_str(name),
            (None, KeyCode::Char(one)) => write!(out, "{one}"),
            (None, KeyCode::F(number)) => write!(out, "f{number}"),
            _ => Ok(()),
        }
    }
}

impl Keys {
    pub fn new(names: &[&str]) -> Keys {
        Keys(names.iter().filter_map(|name| Key::parse(name)).collect())
    }

    pub fn iter(&self) -> impl Iterator<Item = Key> {
        self.0.iter().copied()
    }

    pub fn has(&self, event: &KeyEvent) -> bool {
        self.iter().any(|key| key.is(event))
    }

    /// The first key, for the hint line. An empty text if the action has no key.
    pub fn hint(&self) -> String {
        self.0.first().map(Key::to_string).unwrap_or_default()
    }

    /// The first key that also works while the user types a text.
    pub fn hint_in_text(&self) -> String {
        self.iter().find(|key| !key.is_letter()).map(|key| key.to_string()).unwrap_or_default()
    }
}

impl<'de> Deserialize<'de> for Keys {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Keys, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged, expecting = "give a key such as \"s\", or a list of keys")]
        enum Text {
            One(String),
            More(Vec<String>),
        }
        let names = match Text::deserialize(input)? {
            Text::One(name) => vec![name],
            Text::More(names) => names,
        };
        let known =
            |name: &String| Key::parse(name).ok_or_else(|| de::Error::custom(format!("\"{name}\" is not a key")));
        names.iter().map(known).collect::<Result<_, _>>().map(Keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_reads_and_shows_the_same_name() {
        for name in ["q", "Q", "?", "ctrl+c", "enter", "space", "f5", "pagedown"] {
            assert_eq!(Key::parse(name).unwrap().to_string(), name);
        }
        for name in ["", "f13", "fx", "hello", "ctrl+"] {
            assert_eq!(Key::parse(name), None, "{name}");
        }
    }

    #[test]
    fn a_capital_letter_is_another_key() {
        let press = |code, modifiers| KeyEvent::new(code, modifiers);
        let capital = Keys::new(&["Q"]);
        assert!(capital.has(&press(KeyCode::Char('Q'), KeyModifiers::SHIFT)));
        assert!(!capital.has(&press(KeyCode::Char('q'), KeyModifiers::NONE)));
        assert!(!Keys::new(&["c"]).has(&press(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        assert!(!Keys::new(&["c"]).has(&press(KeyCode::Char('c'), KeyModifiers::ALT)));
    }

    #[test]
    fn a_text_field_has_other_hints() {
        let hints = |names| (Keys::new(names).hint(), Keys::new(names).hint_in_text());
        assert_eq!(hints(&["q", "ctrl+c"]), ("q".into(), "ctrl+c".into()));
        assert_eq!(hints(&["tab", "left"]), ("tab".into(), "tab".into()));
        assert_eq!(hints(&["l"]), ("l".into(), String::new()));
        assert_eq!(hints(&[]), (String::new(), String::new()));
    }
}
