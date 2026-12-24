//! The page that explains the keys, the mouse, and the files.

use super::paint::{Paint, wrap};
use crate::config::{self, KeyMap};
use crate::paths;
use ratatui::layout::Rect;

/// The room for the names at the left side.
const INDENT: u16 = 10;

/// A name and a line of its text. A title has no text.
type Row = (String, String);

/// Draws the page. It starts with the row `first` if the window is too small for all rows.
pub fn draw(paint: &mut Paint, area: Rect, keys: &KeyMap, has_mouse: bool, first: &mut usize) {
    let keys = [
        (keys.choose.hint(), "Choose a model. The list has the models on this Mac and on Hugging Face."),
        (keys.switch.hint(), "Go to the other column."),
        (keys.stop.hint(), "Stop the model. Press it again to start the model."),
        (keys.restart.hint(), "Start the model again."),
        (keys.log.hint(), "Show the log of the model."),
        (keys.copy.hint(), "Copy the address of the model."),
        ("up, down".into(), "Look at a request. Its numbers replace the large number."),
        (keys.settings.hint(), "Open the settings. A change applies when you save the file."),
        (keys.close.hint(), "Close this screen. The models continue."),
        (keys.stop_all.hint(), "Stop the models and close this screen. Press it two times."),
    ];
    let files = [
        ("Settings", paths::short(&config::path())),
        ("Themes", paths::short(&paths::config().join("themes"))),
        ("Logs", paths::short(&paths::logs())),
        ("Models", paths::short(&paths::hub())),
    ];
    let mouse = [
        ("click", "A model name opens the list. An address goes to the clipboard."),
        ("move", "Over a chart or a request, to see its numbers."),
        ("scroll", "Through the requests, the list, or the log."),
    ];

    let is_wide = area.width >= 120;
    let left = if is_wide { Rect { width: area.width * 3 / 5, ..area } } else { area };
    let right = if is_wide { Rect { x: left.right() + 4, width: area.width - left.width - 4, ..area } } else { area };
    let mut page = part("Keys", keys.iter().map(|(key, text)| (key.as_str(), *text)), left.width);
    let mut rest = part("Files", files.iter().map(|(name, path)| (*name, path.as_str())), right.width);
    if has_mouse {
        rest.push(Row::default());
        rest.extend(part("Mouse", mouse.into_iter(), right.width));
    }
    let columns = if is_wide {
        vec![(left, page), (right, rest)]
    } else {
        page.push(Row::default());
        page.extend(rest);
        vec![(area, page)]
    };

    let longest = columns.iter().map(|(_, rows)| rows.len()).max().unwrap_or(0);
    *first = (*first).min(longest.saturating_sub(area.height as usize));
    let theme = paint.theme;
    for (area, rows) in &columns {
        for (y, (name, text)) in (area.y..area.bottom()).zip(rows.iter().skip(*first)) {
            let style = if text.is_empty() { theme.strong() } else { theme.normal() };
            paint.text(area.x, y, INDENT - 1, name, style);
            paint.text(area.x + INDENT, y, area.width - INDENT, text, theme.quiet());
        }
    }
    paint.mark(area, longest, *first);
}

/// A title and its lines. A line without a name is about a key that the user turned off.
fn part<'a>(title: &str, lines: impl Iterator<Item = (&'a str, &'a str)>, width: u16) -> Vec<Row> {
    let mut rows = vec![(title.to_string(), String::new())];
    for (name, text) in lines.filter(|(name, _)| !name.is_empty()) {
        for (at, line) in wrap(text, width.saturating_sub(INDENT).into()).into_iter().enumerate() {
            rows.push((if at == 0 { name.to_string() } else { String::new() }, line));
        }
    }
    rows
}
