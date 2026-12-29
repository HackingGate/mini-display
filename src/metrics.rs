//! Named values, which collectors write and everything else reads. They are kept
//! as they were measured; `ui::template` makes text for the screen of them.
use crate::files::matches;
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Enough for a message or a QR code. Longer values cannot be shown anyway.
const LONGEST: usize = 600;
/// What is kept of a longer value: more than that, wherever a character ends, which
/// tells that it is not whole.
const KEPT: usize = LONGEST + char::MAX.len_utf8();
/// The most digits of a number.
const MOST_DIGITS: usize = 95;

/// What a value is, which decides how it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Text,
    Number,
    /// A number of bytes.
    Bytes,
    /// A number of bits per second.
    Bitrate,
    /// A number of seconds.
    Duration,
    /// A text that can have a translation.
    Word,
    /// The name of an icon.
    Icon,
}

impl Kind {
    const NAMES: [(Kind, &str); 7] = [
        (Kind::Text, "text"),
        (Kind::Number, "number"),
        (Kind::Bytes, "bytes"),
        (Kind::Bitrate, "bitrate"),
        (Kind::Duration, "duration"),
        (Kind::Word, "word"),
        (Kind::Icon, "icon"),
    ];

    pub fn name(self) -> &'static str {
        Kind::NAMES.iter().find(|(kind, _)| *kind == self).map_or("text", |(_, name)| name)
    }

    pub fn named(name: &str) -> Option<Kind> {
        Kind::NAMES.iter().find(|(_, other)| *other == name).map(|(kind, _)| *kind)
    }
}

/// What is wrong where `is_name` is false.
pub const NO_NAME: &str = "the name of a metric has no spaces and none of : { } | *";

/// Whether a metric can have this name, so that templates and patterns can hold it.
pub fn is_name(text: &str) -> bool {
    let is_apart = |c: char| c.is_whitespace() || c.is_control() || ":{}|*".contains(c);
    !text.is_empty() && !text.contains(is_apart)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Metric {
    /// The same in every language. Sizes, rates and durations are whole numbers
    /// of `unit`.
    pub value: String,
    pub unit: String,
    /// None when the value is not a number.
    pub num: Option<f64>,
    pub kind: Kind,
}

impl Metric {
    /// Whether nothing was cut off because of the length.
    pub fn is_whole(&self) -> bool {
        self.value.len() <= LONGEST
    }
}

#[derive(Default)]
pub struct Metrics(Mutex<BTreeMap<String, Metric>>);

/// A number with so many decimals.
pub fn rounded(num: f64, decimals: usize) -> String {
    let mut text = format!("{num:.decimals$}");
    // No "-0.0" for tiny negative readings.
    if text.starts_with('-') && text[1..].bytes().all(|b| matches!(b, b'0' | b'.')) {
        text.remove(0);
    }
    if text.len() > MOST_DIGITS { format!("{num:.2e}") } else { text }
}

/// The text in one line. Control characters would have no picture.
pub fn in_line(text: &str) -> String {
    text.replace(|c: char| c.is_control(), " ")
}

impl Metrics {
    fn table(&self) -> MutexGuard<'_, BTreeMap<String, Metric>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, key: &str, value: String, unit: &str, num: Option<f64>, kind: Kind) {
        let metric = Metric { value, unit: unit.to_owned(), num, kind };
        self.table().insert(key.to_owned(), metric);
    }

    pub fn copy(&self, key: &str, metric: Metric) {
        self.table().insert(key.to_owned(), metric);
    }

    /// An empty text removes the metric.
    pub fn text(&self, key: &str, value: &str) {
        self.any_text(key, value, Kind::Text);
    }

    /// A text that can have a translation.
    pub fn word(&self, key: &str, value: &str) {
        self.any_text(key, value, Kind::Word);
    }

    /// The name of an icon, which is shown instead of it.
    pub fn icon(&self, key: &str, name: &str) {
        self.any_text(key, name, Kind::Icon);
    }

    fn any_text(&self, key: &str, value: &str, kind: Kind) {
        let value = clip(value.trim(), KEPT).to_owned();
        if value.is_empty() {
            return self.clear(key);
        }
        let num = value.parse().ok().filter(|n: &f64| n.is_finite());
        self.set(key, value, "", num, kind);
    }

    pub fn number(&self, key: &str, num: f64, decimals: usize, unit: &str) {
        self.set(key, rounded(num, decimals), unit, Some(num), Kind::Number);
    }

    fn whole(&self, key: &str, num: f64, unit: &str, kind: Kind) {
        self.set(key, rounded(num, 0), unit, Some(num), kind);
    }

    pub fn bitrate(&self, key: &str, bits_per_second: f64) {
        self.whole(key, bits_per_second, "bps", Kind::Bitrate);
    }

    pub fn bytes(&self, key: &str, bytes: f64) {
        self.whole(key, bytes, "B", Kind::Bytes);
    }

    pub fn duration(&self, key: &str, seconds: u64) {
        self.whole(key, seconds as f64, "s", Kind::Duration);
    }

    pub fn clear(&self, key: &str) {
        self.table().remove(key);
    }

    pub fn get(&self, key: &str) -> Option<Metric> {
        self.table().get(key).cloned()
    }

    pub fn num(&self, key: &str) -> Option<f64> {
        self.table().get(key)?.num
    }

    /// Whether the metric has exactly this value.
    pub fn is(&self, key: &str, value: &str) -> bool {
        self.table().get(key).is_some_and(|m| m.value == value)
    }

    /// The names that a pattern such as "cpu.*.percent" stands for, with 2 before 10.
    pub fn matching(&self, pattern: &str) -> Vec<String> {
        let table = self.table();
        let mut names: Vec<_> = table.keys().filter(|k| matches(pattern, k)).cloned().collect();
        names.sort_by_cached_key(|name| in_order(name));
        names
    }

    /// All of them, sorted by key.
    pub fn list(&self) -> Vec<(String, Metric)> {
        self.table().iter().map(|(k, m)| (k.clone(), m.clone())).collect()
    }
}

/// The parts of a name between dots, where shorter numbers come first.
fn in_order(name: &str) -> Vec<(usize, String)> {
    let is_number = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let order = |part: &str| (if is_number(part) { part.len() } else { 0 }, part.to_owned());
    name.split('.').map(order).collect()
}

/// The start of the text, at most `most` bytes of it.
fn clip(text: &str, most: usize) -> &str {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the settings for the screen are, other programs get the number.
    #[test]
    fn keeps_what_was_measured() {
        let m = Metrics::default();
        m.bytes("size", 1.5e9);
        m.bitrate("rate", 1234.6);
        m.duration("up", 93784);
        m.number("t", 48.17, 1, "°C");
        for (key, value, unit, num) in [
            ("size", "1500000000", "B", 1.5e9),
            ("rate", "1235", "bps", 1234.6),
            ("up", "93784", "s", 93784.0),
            ("t", "48.2", "°C", 48.17),
        ] {
            let metric = m.get(key).unwrap();
            assert_eq!((metric.value.as_str(), metric.unit.as_str()), (value, unit));
            assert_eq!((metric.num, m.is(key, value)), (Some(num), true));
        }
    }

    #[test]
    fn matches_names() {
        let m = Metrics::default();
        for key in
            ["cpu.10.percent", "cpu.2.percent", "cpu.percent", "cpu.b.percent", "cpu.a.percent"]
        {
            m.number(key, 1.0, 0, "%");
        }
        let names = ["cpu.a.percent", "cpu.b.percent", "cpu.2.percent", "cpu.10.percent"];
        assert_eq!(m.matching("cpu.*.percent"), names);
        assert_eq!(m.matching("cpu.percent"), ["cpu.percent"]);
        assert!(m.matching("disk.*").is_empty());
    }

    #[test]
    fn texts() {
        let m = Metrics::default();
        m.text("name", " a\tb ");
        assert_eq!(m.get("name").unwrap().value, "a\tb");
        assert_eq!(in_line("a\tb\n\u{85}c"), "a b  c");
        assert_eq!(m.num("name"), None);
        m.text("name", "");
        assert_eq!(m.get("name"), None);
        m.text("name", &"°".repeat(LONGEST));
        assert_eq!(m.get("name").unwrap().value.chars().count(), KEPT / 2);
        for (long, whole) in [(LONGEST / 2, true), (LONGEST / 2 + 1, false), (LONGEST, false)] {
            m.text("name", &"°".repeat(long));
            assert_eq!(m.get("name").unwrap().is_whole(), whole, "{long}");
        }
        m.text("name", "42");
        assert_eq!(m.num("name"), Some(42.0));
    }
}
