//! The colors. Text and background come from the terminal, so the screen looks at home in it.

use super::paint::RISE;
use crate::config;
use crate::paths;
use crate::proto::Role;
use ratatui::buffer::Buffer;
use ratatui::style::{Color, Modifier, Style};
use serde::{Deserialize, Deserializer, de};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

const DARK: Theme = Theme {
    back: Rgb(0x15, 0x19, 0x1f),
    text: Rgb(0xdc, 0xdc, 0xdc),
    muted: Rgb(0, 0, 0),
    faint: Rgb(0, 0, 0),
    system1: Rgb(0x46, 0xa8, 0xd8),
    inference: Rgb(0xd9, 0x87, 0x2c),
    warning: Rgb(0xe3, 0xc5, 0x4b),
    error: Rgb(0xf0, 0x61, 0x6d),
    paints_text: false,
    paints_back: false,
    depth: Depth::Full,
};
const LIGHT: Theme = Theme {
    back: Rgb(0xff, 0xff, 0xff),
    text: Rgb(0x22, 0x22, 0x22),
    system1: Rgb(0x17, 0x79, 0xb0),
    inference: Rgb(0xb3, 0x64, 0x0c),
    warning: Rgb(0x8a, 0x6a, 0x00),
    error: Rgb(0xc6, 0x2f, 0x3b),
    ..DARK
};

#[derive(Clone, Debug)]
pub struct Theme {
    pub back: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub faint: Rgb,
    system1: Rgb,
    inference: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    /// The terminal shows its own text color and background, if they go with this theme.
    paints_text: bool,
    paints_back: bool,
    depth: Depth,
}

/// The colors that the terminal can show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Depth {
    Full,
    /// 256 colors.
    Indexed,
    /// The user asks for no colors.
    None,
}

/// A theme file. Each color is optional.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    system1: Option<Rgb>,
    inference: Option<Rgb>,
    warning: Option<Rgb>,
    error: Option<Rgb>,
    text: Option<Rgb>,
    muted: Option<Rgb>,
    faint: Option<Rgb>,
    background: Option<Rgb>,
}

impl Theme {
    /// Makes the theme with this name. `terminal` has the text color and the background of the terminal,
    /// if the terminal told them.
    pub fn load(name: &str, terminal: Option<(Rgb, Rgb)>, depth: Depth) -> (Theme, Option<String>) {
        let (file, problem) = match name {
            "auto" | "dark" | "light" => (File::default(), None),
            _ => match read(name) {
                Ok(file) => (file, None),
                Err(problem) => (File::default(), Some(problem)),
            },
        };
        let goes_with = |back: Rgb| match name {
            "dark" => !back.is_light(),
            "light" => back.is_light(),
            _ => file.background.is_none(),
        };
        let terminal = terminal.filter(|(_, back)| goes_with(*back));
        let back = file.background.or(terminal.map(|(_, back)| back));
        let is_light = back.map_or(name == "light", Rgb::is_light);
        let base = if is_light { LIGHT } else { DARK };
        let back = back.unwrap_or(base.back);
        let text = file.text.or(terminal.map(|(text, _)| text)).unwrap_or(base.text);
        let theme = Theme {
            back,
            text,
            muted: file.muted.unwrap_or(back.mix(text, 0.62)),
            faint: file.faint.unwrap_or(back.mix(text, 0.24)),
            system1: file.system1.unwrap_or(base.system1),
            inference: file.inference.unwrap_or(base.inference),
            warning: file.warning.unwrap_or(base.warning),
            error: file.error.unwrap_or(base.error),
            paints_text: file.text.is_some() || terminal.is_none(),
            paints_back: terminal.is_none(),
            depth,
        };
        (theme, problem)
    }

    pub fn role(&self, role: Role) -> Rgb {
        match role {
            Role::System1 => self.system1,
            Role::Inference => self.inference,
        }
    }

    pub fn normal(&self) -> Style {
        if self.paints_text { self.ink(self.text) } else { Style::new().fg(Color::Reset) }
    }

    pub fn strong(&self) -> Style {
        self.normal().add_modifier(Modifier::BOLD)
    }

    pub fn quiet(&self) -> Style {
        self.ink(self.muted)
    }

    pub fn ink(&self, color: Rgb) -> Style {
        Style::new().fg(color.into())
    }

    /// This color, mixed into the background.
    pub fn tint(&self, color: Rgb, share: f32) -> Rgb {
        self.back.mix(color, share)
    }

    /// The color of a chart at a height from 0 to 1. The 256 colors have no good shades, so there the
    /// chart has one color.
    pub fn glow(&self, color: Rgb, height: f32) -> Rgb {
        match self.depth {
            Depth::Indexed => color,
            _ => self.tint(color, 0.15 + 0.8 * height.powf(1.4)),
        }
    }

    /// Changes the colors of a complete picture to colors that the terminal can show.
    pub fn finish(&self, buffer: &mut Buffer) {
        for cell in &mut buffer.content {
            if self.paints_back && self.depth != Depth::None && cell.bg == Color::Reset {
                cell.bg = self.back.into();
            }
            match self.depth {
                Depth::Full => {}
                Depth::Indexed => {
                    cell.fg = indexed(cell.fg);
                    cell.bg = indexed(cell.bg);
                }
                Depth::None => {
                    // A part of a chart has its form without a color.
                    if cell.bg != Color::Reset && !RISE.contains(&cell.symbol()) {
                        cell.modifier.insert(Modifier::REVERSED);
                    }
                    (cell.fg, cell.bg) = (Color::Reset, Color::Reset);
                }
            }
        }
    }
}

impl Depth {
    pub fn of_terminal() -> Depth {
        let get = |name| std::env::var(name).unwrap_or_default();
        let is_full = matches!(get("COLORTERM").as_str(), "truecolor" | "24bit")
            || ["kitty", "ghostty", "direct"].iter().any(|name| get("TERM").contains(name));
        match (get("NO_COLOR").is_empty(), is_full) {
            (false, _) => Depth::None,
            (true, true) => Depth::Full,
            (true, false) => Depth::Indexed,
        }
    }
}

/// The file of the theme with this name.
pub fn path(name: &str) -> PathBuf {
    paths::config().join("themes").join(format!("{name}.toml"))
}

fn read(name: &str) -> Result<File, String> {
    let path = path(name);
    let text = std::fs::read_to_string(&path).map_err(|_| format!("there is no theme file {}", paths::short(&path)))?;
    toml::from_str(&text).map_err(|error| format!("{}, {}", paths::short(&path), config::explain(&text, &error)))
}

/// The nearest one of the 256 colors, as the eye sees it. The first 16 depend on the terminal, so they
/// are not in use.
fn indexed(color: Color) -> Color {
    thread_local! {
        static KNOWN: RefCell<HashMap<Rgb, u8>> = RefCell::default();
    }
    let Color::Rgb(r, g, b) = color else { return color };
    let color = Rgb(r, g, b);
    let nearest = || {
        let far = |index: &u8| color.distance(of_index(*index));
        (16..=255).min_by(|a, b| far(a).total_cmp(&far(b))).unwrap_or(16)
    };
    Color::Indexed(KNOWN.with_borrow_mut(|known| *known.entry(color).or_insert_with(nearest)))
}

/// The color with this number, from 16 to 255: a cube of 6 × 6 × 6 colors, then 24 grays.
fn of_index(index: u8) -> Rgb {
    let level = |step: u8| if step == 0 { 0 } else { 55 + step * 40 };
    match index {
        232.. => Rgb(8 + (index - 232) * 10, 8 + (index - 232) * 10, 8 + (index - 232) * 10),
        _ => Rgb(level((index - 16) / 36), level((index - 16) / 6 % 6), level((index - 16) % 6)),
    }
}

impl Rgb {
    pub fn mix(self, other: Rgb, share: f32) -> Rgb {
        let mix = |a: u8, b: u8| {
            let (a, b) = (f32::from(a), f32::from(b));
            (a + (b - a) * share.clamp(0.0, 1.0)).round() as u8
        };
        Rgb(mix(self.0, other.0), mix(self.1, other.1), mix(self.2, other.2))
    }

    /// How different two colors look, in the OKLab color space.
    fn distance(self, other: Rgb) -> f32 {
        let (a, b) = (self.lab(), other.lab());
        (0..3).map(|at| (a[at] - b[at]).powi(2)).sum()
    }

    /// The lightness, and the two parts of the hue. Björn Ottosson describes these numbers at
    /// https://bottosson.github.io/posts/oklab/.
    fn lab(self) -> [f32; 3] {
        let linear = |part: u8| match f32::from(part) / 255.0 {
            part @ ..=0.04045 => part / 12.92,
            part => ((part + 0.055) / 1.055).powf(2.4),
        };
        let (r, g, b) = (linear(self.0), linear(self.1), linear(self.2));
        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
        [
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        ]
    }

    fn is_light(self) -> bool {
        u32::from(self.0) * 299 + u32::from(self.1) * 587 + u32::from(self.2) * 114 > 128_000
    }

    /// Reads `#rrggbb`.
    fn parse(text: &str) -> Option<Rgb> {
        let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6)?;
        let part = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
        Some(Rgb(part(0)?, part(2)?, part(4)?))
    }
}

impl From<Rgb> for Color {
    fn from(color: Rgb) -> Color {
        Color::Rgb(color.0, color.1, color.2)
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Rgb, D::Error> {
        let text = String::deserialize(input)?;
        Rgb::parse(&text).ok_or_else(|| de::Error::custom(format!("\"{text}\" is not a color such as \"#7cc4ff\"")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_color_is_six_digits() {
        assert_eq!(Rgb::parse("#7cc4ff"), Some(Rgb(0x7c, 0xc4, 0xff)));
        for bad in ["7cc4ff", "#7cc4f", "#7cc4fg", "blue", "#éééé"] {
            assert_eq!(Rgb::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_theme_follows_the_background_of_the_terminal() {
        let (white, black) = (Rgb(255, 255, 255), Rgb(0, 0, 0));
        assert_eq!(Theme::load("auto", Some((black, white)), Depth::Full).0.system1, LIGHT.system1);
        assert_eq!(Theme::load("auto", Some((white, black)), Depth::Full).0.system1, DARK.system1);
        assert_eq!(Theme::load("auto", None, Depth::Full).0.system1, DARK.system1);
        assert_eq!(Theme::load("light", Some((white, black)), Depth::Full).0.back, LIGHT.back);
    }

    #[test]
    fn the_screen_paints_its_colors_when_the_terminal_has_other_ones() {
        let (white, black) = (Rgb(255, 255, 255), Rgb(0, 0, 0));
        let (dark, light) = (Some((white, black)), Some((black, white)));
        for (name, terminal, paints) in [
            ("auto", dark, false),
            ("auto", light, false),
            ("dark", dark, false),
            ("light", light, false),
            // The theme does not go with the terminal, or the terminal did not tell its colors.
            ("dark", light, true),
            ("light", dark, true),
            ("auto", None, true),
            ("light", None, true),
        ] {
            let theme = Theme::load(name, terminal, Depth::Full).0;
            assert_eq!((theme.paints_text, theme.paints_back), (paints, paints), "{name} in {terminal:?}");
            assert_eq!(theme.text.is_light(), !theme.back.is_light(), "{name} in {terminal:?}");
            let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 1, 1));
            theme.finish(&mut buffer);
            assert_eq!(buffer[(0, 0)].bg == Color::Reset, !paints);
            // Without colors, there is no background to paint.
            buffer.reset();
            Theme { depth: Depth::None, ..theme }.finish(&mut buffer);
            assert_eq!((buffer[(0, 0)].bg, buffer[(0, 0)].modifier), (Color::Reset, Modifier::empty()));
        }
    }

    #[test]
    fn the_example_file_is_a_correct_theme() {
        let file: File = toml::from_str(include_str!("../../assets/themes/example.toml")).unwrap();
        assert!(file.system1.is_some() && file.faint.is_some());
    }

    #[test]
    fn a_terminal_with_256_colors_gets_the_nearest_one() {
        assert_eq!(indexed(Color::Rgb(0, 0, 0)), Color::Indexed(16));
        assert_eq!(indexed(Color::Rgb(255, 255, 255)), Color::Indexed(231));
        assert_eq!(indexed(Color::Rgb(95, 135, 175)), Color::Indexed(67));
        assert_eq!(indexed(Color::Rgb(38, 38, 38)), Color::Indexed(235));
        assert_eq!(indexed(Color::Reset), Color::Reset);
    }
}
