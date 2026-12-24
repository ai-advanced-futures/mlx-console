//! Numbers and sentences as text.

use crate::keys::Keys;

/// A problem at the start of a line gets a capital letter. A name such as `config.toml` stays as it is.
pub fn sentence(text: &str) -> String {
    let word = text.split(' ').next().unwrap_or_default();
    match word.chars().all(|letter| letter.is_ascii_lowercase()) {
        true => text[..1.min(text.len())].to_uppercase() + &text[1.min(text.len())..],
        false => text.to_string(),
    }
}

/// `Press r to try again, or l to read the log.` The text has only the actions that have a key.
pub fn press(actions: &[(&Keys, &str)]) -> String {
    let actions = actions.iter().map(|(keys, text)| (keys.hint(), text)).filter(|(key, _)| !key.is_empty());
    let parts: Vec<String> = actions.map(|(key, text)| format!("{key} to {text}")).collect();
    if parts.is_empty() { String::new() } else { format!("Press {}.", parts.join(", or ")) }
}

/// `35.3 GB`. This is the unit of macOS: a Mac with 128 GB has 128 × 1024³ bytes.
pub fn memory(bytes: u64) -> String {
    let gb = bytes as f64 / (1_u64 << 30) as f64;
    match gb {
        99.95.. => format!("{gb:.0} GB"),
        0.95.. => format!("{gb:.1} GB"),
        _ => format!("{:.0} MB", gb * 1024.0),
    }
}

/// `663 ms`, `1.92 s`, `12.4 s`, `2 min 5 s`
pub fn time(millis: u64) -> String {
    match millis {
        0..1000 => format!("{millis} ms"),
        1000..60_000 => format!("{} s", seconds(millis)),
        _ => format!("{} min {} s", millis / 60_000, millis / 1000 % 60),
    }
}

/// A number for large digits, and its unit.
pub fn large_time(millis: u64) -> (String, &'static str) {
    match millis {
        0..1000 => (millis.to_string(), "ms"),
        _ => (seconds(millis), "s"),
    }
}

fn seconds(millis: u64) -> String {
    let seconds = millis as f64 / 1000.0;
    match millis {
        0..9995 => format!("{seconds:.2}"),
        9995..99_950 => format!("{seconds:.1}"),
        _ => format!("{seconds:.0}"),
    }
}

/// `71` or `8.4`
pub fn speed(speed: f32) -> String {
    match speed {
        0.05..9.95 => format!("{speed:.1}"),
        _ => format!("{speed:.0}"),
    }
}

/// `5,210`
pub fn number(value: u64) -> String {
    let digits = value.to_string();
    let mut text = String::new();
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// `940`, `18k`, `1.2M`
pub fn about(value: u64) -> String {
    match value {
        0..1000 => value.to_string(),
        1000..1_000_000 => format!("{}k", value / 1000),
        _ => format!("{:.1}M", value as f64 / 1e6),
    }
}

/// `1 question`, `3 questions`
pub fn count(value: u64, name: &str) -> String {
    format!("{} {name}{}", number(value), if value == 1 { "" } else { "s" })
}

/// A round number for the top of a chart. It is not smaller than `value`.
pub fn round_up(value: f32) -> f32 {
    let unit = 10_f32.powf(value.max(1.0).log10().floor());
    let steps = [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0];
    steps.iter().map(|step| step * unit).find(|step| *step >= value).unwrap_or(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_starts_with_a_capital_letter() {
        let texts = ["the disk is full", "config.toml, line 2: no", "ValueError: no", "mlx-console stopped", ""];
        let correct = ["The disk is full", "config.toml, line 2: no", "ValueError: no", "mlx-console stopped", ""];
        assert_eq!(texts.map(sentence), correct);
    }

    #[test]
    fn the_text_has_only_the_keys_that_exist() {
        let (r, l, none) = (Keys::new(&["r"]), Keys::new(&["l"]), Keys::new(&[]));
        assert_eq!(press(&[(&r, "try again"), (&l, "read the log")]), "Press r to try again, or l to read the log.");
        assert_eq!(press(&[(&none, "try again"), (&l, "read the log")]), "Press l to read the log.");
        assert_eq!(press(&[(&none, "try again")]), "");
    }

    #[test]
    fn times_have_a_useful_unit() {
        let texts = [7, 663, 1000, 1924, 9_994, 9_995, 12_440, 59_999, 125_000].map(time);
        assert_eq!(texts, ["7 ms", "663 ms", "1.00 s", "1.92 s", "9.99 s", "10.0 s", "12.4 s", "60.0 s", "2 min 5 s"]);
        assert_eq!(large_time(125_000), ("125".to_string(), "s"));
    }

    #[test]
    fn memory_uses_the_unit_of_macos() {
        assert_eq!(memory(137_438_953_472), "128 GB");
        assert_eq!(memory(37_900_000_000), "35.3 GB");
        assert_eq!(memory(1_073_741_824), "1.0 GB");
        assert_eq!(memory(351_000_000), "335 MB");
    }

    #[test]
    fn numbers_are_easy_to_read() {
        assert_eq!([0, 999, 5210, 1_234_567].map(number), ["0", "999", "5,210", "1,234,567"]);
        assert_eq!([940, 18_204, 1_234_567].map(about), ["940", "18k", "1.2M"]);
        assert_eq!([0.0, 8.42, 71.3].map(speed), ["0", "8.4", "71"]);
        assert_eq!([count(1, "question"), count(3, "question")], ["1 question", "3 questions"]);
    }

    #[test]
    fn the_top_of_a_chart_is_a_round_number() {
        assert_eq!([71.0, 80.0, 81.0, 1924.0, 0.0].map(round_up), [80.0, 80.0, 100.0, 2000.0, 1.0]);
    }
}
