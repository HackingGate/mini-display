//! INI configuration built from several files, later files overriding earlier
//! ones key by key. A `[page.*]` or `[metric.*]` section is one unit instead: a
//! later file that contains it replaces it whole.
//!
//! No library reads this: the keys of a page repeat and keep their order, and every
//! message names the file and the line.
use crate::collect::PICKS;
use crate::files;
use crate::input::code_of;
use std::cell::{Ref, RefCell};
use std::collections::HashSet;
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::Arc;

/// The largest key code that Linux knows.
pub const KEY_MAX: u16 = 0x2ff;

struct Entry {
    section: String,
    /// None for the section header itself.
    pair: Option<(String, String)>,
    /// None for what no file holds.
    place: Option<Place>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub file: Arc<str>,
    pub line: usize,
}

/// Something that is wrong in the configuration.
#[derive(Debug, PartialEq)]
pub struct Mistake {
    pub place: Option<Place>,
    /// None for a line that cannot be understood.
    pub section: Option<String>,
    pub key: Option<String>,
    pub value: Option<String>,
    pub wrong: String,
}

impl fmt::Display for Mistake {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if let Some(Place { file, line }) = &self.place {
            write!(f, "{file}:{line}: ")?;
        }
        if let Some(section) = &self.section {
            write!(f, "[{section}]")?;
            if let Some(key) = &self.key {
                write!(f, " {key}")?;
            }
            if let Some(value) = &self.value {
                write!(f, " = {value}")?;
            }
            write!(f, ": ")?;
        }
        f.write_str(&self.wrong)
    }
}

#[derive(Default)]
pub struct Config {
    entries: Vec<Entry>,
    mistakes: RefCell<Vec<Mistake>>,
    /// Whether mistakes are only collected, and not logged.
    silent: bool,
}

impl Config {
    /// One that does not log its mistakes.
    pub fn silent() -> Config {
        Config { silent: true, ..Config::default() }
    }

    /// An empty one for a file that is read apart.
    pub fn apart(&self) -> Config {
        Config { silent: self.silent, ..Config::default() }
    }

    pub fn load(&mut self, path: &Path) -> io::Result<()> {
        let bytes = std::fs::read(path)?;
        self.parse(&path.display().to_string(), &String::from_utf8_lossy(&bytes));
        Ok(())
    }

    /// Adds the contents of one file. `name` is for messages.
    pub fn parse(&mut self, name: &str, text: &str) {
        let file: Arc<str> = name.into();
        let mut start = self.entries.len();
        let mut section = String::new();
        // Some editors start a file with a byte order mark.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for (no, line) in text.lines().enumerate() {
            let line = line.trim();
            let place = Some(Place { file: file.clone(), line: no + 1 });
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                let Some(title) = rest.strip_suffix(']').filter(|t| !t.contains(']')) else {
                    self.wrong_line(place, "malformed section header");
                    continue;
                };
                section = title.trim().to_owned();
                if is_unit(&section) {
                    let mut i = 0;
                    let before = self.entries.len();
                    self.entries.retain(|e| {
                        i += 1;
                        i > start || e.section != section
                    });
                    start -= before - self.entries.len();
                }
                self.entries.push(Entry { section: section.clone(), pair: None, place });
                continue;
            }
            match line.split_once('=') {
                Some((key, value)) if !key.is_empty() && !section.is_empty() => {
                    let pair = Some((key.trim().to_owned(), value.trim().to_owned()));
                    self.entries.push(Entry { section: section.clone(), pair, place });
                }
                _ => self.wrong_line(place, "expected \"key = value\" inside a [section]"),
            }
        }
    }

    /// Overrides everything loaded so far.
    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let pair = Some((key.to_owned(), value.to_owned()));
        self.entries.push(Entry { section: section.to_owned(), pair, place: None });
    }

    /// Those found so far.
    pub fn mistakes(&self) -> Ref<'_, Vec<Mistake>> {
        self.mistakes.borrow()
    }

    pub fn errors(&self) -> usize {
        self.mistakes().len()
    }

    fn mistake(&self, mistake: Mistake) {
        // More than one part of the program can read the same key.
        if self.mistakes().contains(&mistake) {
            return;
        }
        if !self.silent {
            warning!("{mistake}");
        }
        self.mistakes.borrow_mut().push(mistake);
    }

    fn wrong_line(&self, place: Option<Place>, wrong: &str) {
        let wrong = wrong.to_owned();
        self.mistake(Mistake { place, section: None, key: None, value: None, wrong });
    }

    /// Tells what is wrong with a section.
    pub fn wrong_section(&self, section: &str, wrong: impl fmt::Display) {
        self.wrong(section, None, None, &wrong);
    }

    /// Tells what is wrong with a key, or with a part of its value.
    pub fn wrong_key(&self, section: &str, key: &str, wrong: impl fmt::Display) {
        self.wrong(section, Some(key), None, &wrong);
    }

    /// Tells what is wrong with a value of a key.
    pub fn wrong_value(&self, section: &str, key: &str, value: &str, wrong: impl fmt::Display) {
        self.wrong(section, Some(key), Some(value), &wrong);
    }

    /// The same for a value that can be a secret, which is not told.
    pub fn wrong_secret(&self, section: &str, key: &str, value: &str, wrong: impl fmt::Display) {
        let place = self.place(section, Some(key), Some(value));
        self.mistake(Mistake {
            place,
            section: Some(section.to_owned()),
            key: Some(key.to_owned()),
            value: None,
            wrong: wrong.to_string(),
        });
    }

    /// Where the value stands that counts.
    fn place(&self, section: &str, key: Option<&str>, value: Option<&str>) -> Option<Place> {
        let is_it = |e: &&Entry| match (&e.pair, key) {
            (None, None) => true,
            // Of the values that a key has, an empty one is never the wrong one.
            (Some((k, v)), Some(key)) => {
                k == key && value.map_or(!v.is_empty(), |value| v == value)
            }
            _ => false,
        };
        // The last one counts.
        let of_section = || self.entries.iter().rev().filter(|e| e.section == section);
        // Without any other value, the key itself is wrong.
        let is_key = |e: &&Entry| e.pair.as_ref().is_some_and(|(k, _)| Some(k.as_str()) == key);
        let entry = of_section().find(is_it).or_else(|| of_section().find(is_key));
        entry.and_then(|e| e.place.clone())
    }

    fn wrong(
        &self,
        section: &str,
        key: Option<&str>,
        value: Option<&str>,
        wrong: &dyn fmt::Display,
    ) {
        self.mistake(Mistake {
            place: self.place(section, key, value),
            section: Some(section.to_owned()),
            key: key.map(str::to_owned),
            value: value.map(str::to_owned),
            wrong: wrong.to_string(),
        });
    }

    /// Adds what counts only where nothing else is set, as if it had been loaded
    /// before.
    pub fn add_beneath(&mut self, mut lower: Config) {
        self.mistakes.borrow_mut().append(lower.mistakes.get_mut());
        lower.entries.retain(|e| !is_unit(&e.section) || !self.has_section(&e.section));
        lower.entries.append(&mut self.entries);
        self.entries = lower.entries;
    }

    /// Adds a file without pages and metrics that was read apart, as if it had been
    /// loaded now.
    pub fn add_above(&mut self, mut upper: Config) {
        self.mistakes.borrow_mut().append(upper.mistakes.get_mut());
        self.entries.append(&mut upper.entries);
    }

    /// Tells what is wrong with something that is no part of a file.
    pub fn wrong_place(&self, wrong: impl fmt::Display) {
        self.wrong_line(None, &wrong.to_string());
    }

    /// Drops a value that cannot be used, so that the one before it counts.
    pub fn drop_value(&mut self, section: &str, key: &str, value: &str) {
        let is_it = |e: &Entry| {
            e.section == section && e.pair.as_ref().is_some_and(|(k, v)| k == key && v == value)
        };
        self.entries.retain(|e| !is_it(e));
    }

    /// Drops the keys of a section that hold a path instead of the name of a file.
    pub fn drop_paths(&mut self, section: &str, keys: &[&str]) {
        let is_path = |e: &Entry| match &e.pair {
            Some((key, value)) => {
                e.section == section && keys.contains(&key.as_str()) && value.contains('/')
            }
            None => false,
        };
        for (key, value) in self.entries.iter().filter(|e| is_path(e)).flat_map(|e| &e.pair) {
            self.wrong_value(section, key, value, "a path is not allowed here");
        }
        self.entries.retain(|e| !is_path(e));
    }

    /// Drops all other sections.
    pub fn keep_only(&mut self, sections: &[&str]) {
        for other in self.sections("").into_iter().filter(|s| !sections.contains(s)) {
            self.wrong_section(other, "this section has no meaning here");
        }
        self.entries.retain(|e| sections.contains(&e.section.as_str()));
    }

    /// The values of a key that may repeat.
    pub fn all<'a>(
        &'a self,
        section: &'a str,
        key: &'a str,
    ) -> impl DoubleEndedIterator<Item = &'a str> {
        self.entries.iter().filter(move |e| e.section == section).filter_map(move |e| {
            e.pair.as_ref().filter(|(k, _)| k == key).map(|(_, value)| value.as_str())
        })
    }

    /// The value that counts. An empty one is as good as none.
    pub fn get<'a>(&'a self, section: &'a str, key: &'a str) -> Option<&'a str> {
        self.all(section, key).next_back().filter(|v| !v.is_empty())
    }

    /// The value set last. Unlike with `get`, an empty one changes nothing.
    pub fn required<'a>(&'a self, section: &'a str, key: &'a str) -> Option<&'a str> {
        self.all(section, key).rfind(|v| !v.is_empty())
    }

    /// The parts of a value, which are separated by commas.
    pub fn list<'a>(&'a self, section: &'a str, key: &'a str) -> Vec<&'a str> {
        let parts = self.get(section, key).unwrap_or_default().split(',');
        parts.map(str::trim).filter(|part| !part.is_empty()).collect()
    }

    fn bad(&self, section: &str, key: &str, value: &str, wanted: &str) {
        self.wrong_value(section, key, value, format_args!("expected {wanted}"));
    }

    /// The number if it is in the range. `validate` reports others.
    pub fn within(&self, section: &str, key: &str, least: i64, most: i64) -> Option<i64> {
        parse_int(self.get(section, key)?).filter(|n| (least..=most).contains(n))
    }

    /// The number, if it is in the range that `KNOWN` has for the key. Where "auto" is
    /// right, it stands for the default as well.
    pub fn int(&self, section: &str, key: &str, default: i64) -> i64 {
        let Some(v) = self.get(section, key) else { return default };
        if let Some(wanted) = type_of(section, key).and_then(|kind| kind.refuses(v)) {
            self.bad(section, key, v, &wanted);
            return default;
        }
        parse_int(v).unwrap_or_else(|| {
            if v != "auto" {
                self.bad(section, key, v, "a number");
            }
            default
        })
    }

    pub fn flag(&self, section: &str, key: &str, default: bool) -> bool {
        let Some(v) = self.get(section, key) else { return default };
        parse_flag(v).unwrap_or_else(|| {
            self.bad(section, key, v, "yes or no");
            default
        })
    }

    /// A size from `least` to `most`. Where the last value is wrong, one before it
    /// counts.
    pub fn measure(&self, section: &str, key: &str, least: f64, most: f64) -> f64 {
        let number = |text: &str| {
            let (n, rest) = files::leading_number(text)?;
            (rest.is_empty() && (least..=most).contains(&n)).then_some(n)
        };
        let mut values = self.all(section, key).rev().filter(|v| !v.is_empty());
        let last = values.next();
        if let Some(wrong) = last.filter(|text| number(text).is_none()) {
            self.bad(section, key, wrong, &format!("a number from {least} to {most}"));
        }
        last.into_iter().chain(values).find_map(number).unwrap_or(least)
    }

    /// One of `choices`, if any.
    pub fn choice<'a>(
        &'a self,
        section: &'a str,
        key: &'a str,
        choices: &[&str],
    ) -> Option<&'a str> {
        let v = self.get(section, key)?;
        if choices.contains(&v) {
            return Some(v);
        }
        self.bad(section, key, v, &choices.join(", "));
        None
    }

    /// The keys of a section whose names are up to the user, and their values.
    pub fn pairs<'a>(&'a self, section: &'a str) -> Vec<(&'a str, &'a str)> {
        let keys = self.keys_of(section).into_iter();
        keys.filter_map(|key| Some((key, self.get(section, key)?))).collect()
    }

    /// The same, in the order in which they were set last, and those with an empty value
    /// as well.
    pub fn last_pairs<'a>(&'a self, section: &'a str) -> Vec<(&'a str, &'a str)> {
        let mut seen = HashSet::new();
        let entries = self.entries.iter().rev().filter(|e| e.section == section);
        let last = entries.filter_map(|e| e.pair.as_ref()).filter(|(key, _)| seen.insert(key));
        let mut pairs: Vec<_> = last.map(|(k, v)| (k.as_str(), v.as_str())).collect();
        pairs.reverse();
        pairs
    }

    /// Whether the section says the same in both.
    pub fn same_section(&self, other: &Config, section: &str) -> bool {
        let of = |config: &Config| {
            let entries = config.entries.iter().filter(|e| e.section == section);
            entries.filter_map(|e| e.pair.clone()).collect::<Vec<_>>()
        };
        of(self) == of(other)
    }

    /// Those with an empty value as well.
    pub fn keys_of<'a>(&'a self, section: &'a str) -> Vec<&'a str> {
        let mut keys = Vec::new();
        for e in self.entries.iter().filter(|e| e.section == section) {
            if let Some((key, _)) = e.pair.as_ref().filter(|(k, _)| !keys.contains(&k.as_str())) {
                keys.push(key.as_str());
            }
        }
        keys
    }

    /// Distinct section names that start with `prefix`, in order.
    pub fn sections<'a>(&'a self, prefix: &str) -> Vec<&'a str> {
        let mut names = Vec::new();
        for e in &self.entries {
            let name = e.section.as_str();
            if e.pair.is_none() && name.starts_with(prefix) && !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    pub fn has_section(&self, section: &str) -> bool {
        self.entries.iter().any(|e| e.section == section)
    }

    /// Reports unknown sections and keys, and values of the wrong type. Values
    /// that `ui` and `display` read at start are left to them.
    pub fn validate(&self) {
        for (i, e) in self.entries.iter().enumerate() {
            let mut of_section =
                KNOWN.iter().filter(|(s, _, _)| same_section(s, &e.section)).peekable();
            let section_known = of_section.peek().is_some();
            let Some((key, value)) = &e.pair else {
                if !section_known {
                    self.wrong_section(&e.section, "unknown section");
                }
                continue;
            };
            let again = |later: &Entry| {
                later.section == e.section && later.pair.as_ref().is_some_and(|(k, _)| k == key)
            };
            if !section_known || self.entries[i + 1..].iter().any(again) {
                continue; // reported once, at the value that counts
            }
            match of_section.find(|(_, k, _)| same_key(k, key)) {
                None => self.wrong_key(&e.section, key, "unknown key"),
                Some((_, _, kind)) => {
                    if let Some(wanted) = kind.refuses(value) {
                        self.bad(&e.section, key, value, &wanted);
                    }
                }
            }
        }
    }

    /// Tells which values are of the wrong type, and drops them, so that the one before
    /// each counts for every part of the program. A page or a metric has no value before
    /// that of its file.
    pub fn drop_wrong(&mut self) {
        let wanted = |e: &Entry| {
            let (key, value) = e.pair.as_ref().filter(|_| !is_unit(&e.section))?;
            type_of(&e.section, key)?.refuses(value)
        };
        let mut wrong = Vec::new();
        for e in &self.entries {
            if let (Some((key, value)), Some(wanted)) = (&e.pair, wanted(e)) {
                self.bad(&e.section, key, value, &wanted);
                wrong.push((e.section.clone(), key.clone(), value.clone()));
            }
        }
        for (section, key, value) in wrong {
            self.drop_value(&section, &key, &value);
        }
    }

    /// Drops the values of a section that `is_right` refuses, which tells what is wrong with
    /// them. That can depend on other settings.
    pub fn keep_right(&mut self, section: &str, is_right: impl Fn(&Config, &str, &str) -> bool) {
        let pairs = self.entries.iter().filter(|e| e.section == section);
        let set = pairs.filter_map(|e| e.pair.as_ref()).filter(|(_, value)| !value.is_empty());
        let wrong: Vec<_> = set.filter(|(k, v)| !is_right(self, k, v)).cloned().collect();
        for (key, value) in wrong {
            self.drop_value(section, &key, &value);
        }
    }
}

/// The most columns that a page can have.
pub const MOST_COLUMNS: i64 = 8;
/// 365 days in seconds.
const YEAR: i64 = 31_536_000;
/// The code or name of a key, as evtest shows it (such as 116 or KEY_POWER).
pub fn key_code(text: &str) -> Option<u16> {
    let text = text.trim();
    let code = parse_int(text).and_then(|n| u16::try_from(n).ok()).or_else(|| code_of(text));
    code.filter(|n| (1..=KEY_MAX).contains(n))
}

/// Whether a later file replaces the section whole.
fn is_unit(section: &str) -> bool {
    section.starts_with("page.") || section.starts_with("metric.")
}

/// Decimal, or hexadecimal after "0x".
fn parse_int(v: &str) -> Option<i64> {
    match v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        Some(hex) => i64::from_str_radix(hex, 16).ok().filter(|_| !hex.starts_with(['+', '-'])),
        None => v.parse().ok(),
    }
}

fn parse_flag(v: &str) -> Option<bool> {
    match v.to_ascii_lowercase().as_str() {
        "yes" | "true" | "on" | "1" => Some(true),
        "no" | "false" | "off" | "0" => Some(false),
        _ => None,
    }
}

/// Pixels, from a size such as "1024x600".
pub fn parse_pixels(text: &str) -> Option<u64> {
    let (width, height) = text.split_once('x')?;
    let side = |text: &str| text.trim().parse::<u32>().ok().map(u64::from);
    Some(side(width)? * side(height)?)
}

enum Type {
    /// "auto", or a number of seconds from 0 to a year.
    Auto,
    Flag,
    Choice(&'static [&'static str]),
    /// A number from the first to the second.
    Within(i64, i64),
    /// Such as "1024x600".
    Size,
    Text,
}

impl Type {
    /// What was expected in place of this value, if it is wrong. An empty one is as good
    /// as none.
    fn refuses(&self, value: &str) -> Option<String> {
        let fits = match self {
            _ if value.is_empty() => true,
            Type::Auto => value == "auto" || Type::Within(0, YEAR).refuses(value).is_none(),
            Type::Flag => parse_flag(value).is_some(),
            Type::Choice(choices) => choices.contains(&value),
            Type::Within(least, most) => {
                parse_int(value).is_some_and(|n| (*least..=*most).contains(&n))
            }
            Type::Size => parse_pixels(value).is_some(),
            Type::Text => true,
        };
        (!fits).then(|| match self {
            Type::Auto => format!("auto or a number from 0 to {YEAR}"),
            Type::Flag => "yes or no".to_owned(),
            Type::Choice(choices) => choices.join(", "),
            Type::Within(least, most) => format!("a number from {least} to {most}"),
            Type::Size => "a size such as 1024x600".to_owned(),
            Type::Text => String::new(),
        })
    }
}

/// A section name that ends in a dot stands for all that start with it.
fn same_section(pattern: &str, section: &str) -> bool {
    if pattern.ends_with('.') {
        section.len() > pattern.len() && section.starts_with(pattern)
    } else {
        section == pattern
    }
}

/// The key "*" stands for any.
fn same_key(pattern: &str, key: &str) -> bool {
    pattern == "*" || pattern == key
}

/// What a `[metric.*]` can be shown as, besides a number with a unit.
pub const SHOWN_AS: &[&str] = &["bytes", "bitrate", "duration", "word", "icon"];

/// Whether something in `[collect]` runs.
pub const COLLECT: &[&str] = &["auto", "yes", "no"];

fn type_of(section: &str, key: &str) -> Option<&'static Type> {
    let is_it =
        |known: &&(&str, &str, Type)| same_section(known.0, section) && same_key(known.1, key);
    KNOWN.iter().find(is_it).map(|(_, _, kind)| kind)
}

/// Every section and key; see `same_section` and `same_key`. The limits of a number are only
/// here: what reads it does not have to look again.
const KNOWN: &[(&str, &str, Type)] = &[
    ("screen", "brightness", Type::Within(1, 100)),
    ("screen", "off_level", Type::Within(0, i32::MAX as i64)),
    ("screen", "fade_in_ms", Type::Within(0, 10_000)),
    ("screen", "fade_out_ms", Type::Within(0, 10_000)),
    ("screen", "timeout_ac", Type::Auto),
    ("screen", "timeout_battery", Type::Auto),
    ("screen", "power", Type::Text),
    ("screen", "wake_on", Type::Text),
    ("screen", "backlight", Type::Text),
    ("ui", "pages", Type::Text),
    ("ui", "page_seconds", Type::Auto),
    ("ui", "status_left", Type::Text),
    ("ui", "status_right", Type::Text),
    ("ui", "header", Type::Flag),
    ("ui", "strip", Type::Flag),
    ("ui", "theme", Type::Text),
    ("ui", "kilobyte", Type::Choice(&["1000", "1024"])),
    ("ui", "slide_ms", Type::Within(0, 5000)),
    ("ui", "scale", Type::Within(10, 1000)),
    ("ui", "language", Type::Text),
    ("ui", "icon_fonts", Type::Text),
    ("ui", "font", Type::Text),
    ("ui", "font_bold", Type::Text),
    ("ui", "font_fallback", Type::Text),
    ("colors", "*", Type::Text),
    ("tint", "*", Type::Text),
    ("layout", "column_width", Type::Text),
    ("layout", "page_height", Type::Text),
    ("layout", "max_columns", Type::Text),
    ("layout", "column_gap", Type::Text),
    ("layout", "margin", Type::Text),
    ("layout", "text", Type::Text),
    ("layout", "caption", Type::Text),
    ("layout", "big", Type::Text),
    ("layout", "title", Type::Text),
    ("layout", "shrink", Type::Text),
    ("layout", "grow", Type::Text),
    ("layout", "min_text", Type::Text),
    ("layout", "item_gap", Type::Text),
    ("layout", "item_spread", Type::Text),
    ("layout", "bar", Type::Text),
    ("layout", "chart", Type::Text),
    ("layout", "chart_line", Type::Text),
    ("layout", "strip", Type::Text),
    ("layout", "round_bars", Type::Flag),
    ("page.", "title", Type::Text),
    ("page.", "columns", Type::Within(1, MOST_COLUMNS)),
    ("page.", "item", Type::Text),
    ("metric.", "command", Type::Text),
    ("metric.", "interval", Type::Within(1, YEAR)),
    ("metric.", "timeout", Type::Within(1, 60)),
    ("metric.", "file", Type::Text),
    ("metric.", "from", Type::Text),
    ("metric.", "expression", Type::Text),
    ("metric.", "pattern", Type::Text),
    ("metric.", "not", Type::Text),
    ("metric.", "pick", Type::Choice(PICKS)),
    ("metric.", "rate", Type::Flag),
    ("metric.", "stream", Type::Flag),
    ("metric.", "json", Type::Flag),
    ("metric.", "as", Type::Choice(SHOWN_AS)),
    ("metric.", "scale", Type::Text),
    ("metric.", "offset", Type::Text),
    ("metric.", "decimals", Type::Within(0, 9)),
    ("metric.", "unit", Type::Text),
    ("alert", "*", Type::Text),
    ("text", "*", Type::Text),
    ("icons", "*", Type::Text),
    ("disks", "*", Type::Text),
    ("control", "socket", Type::Text),
    ("system", "interval", Type::Within(1, 3600)),
    ("collect", "battery", Type::Choice(COLLECT)),
    ("collect", "cpu", Type::Choice(COLLECT)),
    ("collect", "disk", Type::Choice(COLLECT)),
    ("collect", "net", Type::Choice(COLLECT)),
    ("collect", "wifi", Type::Choice(COLLECT)),
    ("network", "uplink", Type::Text),
    ("network", "lan", Type::Text),
    ("network", "lan_first", Type::Text),
    ("network", "lan_never", Type::Text),
    ("network", "mobile", Type::Text),
    ("network", "tunnel", Type::Text),
    ("network", "hidden", Type::Text),
    ("keys", "*", Type::Text),
    ("units", "*", Type::Text),
    ("input", "device", Type::Text),
    ("input", "hold_ms", Type::Within(0, 60_000)),
    ("input", "grab", Type::Flag),
    ("input", "wake_file", Type::Text),
    ("display", "driver", Type::Text),
    ("display", "command", Type::Text),
    ("display", "device", Type::Text),
    ("display", "connector", Type::Text),
    ("display", "largest", Type::Size),
    ("display", "safe_area", Type::Text),
    ("display", "width", Type::Text),
    ("display", "height", Type::Text),
    ("display", "rotation", Type::Text),
    ("display", "dc", Type::Text),
    ("display", "reset", Type::Text),
    ("display", "speed_hz", Type::Within(0, u32::MAX as i64)),
    ("display", "offset_x", Type::Within(0, 4096)),
    ("display", "offset_y", Type::Within(0, 4096)),
    ("display", "mirror_x", Type::Flag),
    ("display", "mirror_y", Type::Flag),
    ("display", "bgr", Type::Flag),
    ("display", "invert", Type::Flag),
    ("display", "init", Type::Text),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers() {
        let mut c = Config::default();
        c.parse(
            "a",
            "# comment\n[a]\n x = 1 \ny=two = 2\nempty=\n\
             [page.p]\nitem = one\nitem = two\n[page.q]\nitem = q\n",
        );
        assert_eq!(c.int("a", "x", 0), 1);
        assert_eq!(c.get("a", "y"), Some("two = 2"));
        assert_eq!(c.get("a", "empty"), None);
        assert_eq!(c.int("a", "nothing", 7), 7);

        // Later files win key by key, but replace a page whole.
        c.parse("b", "[a]\nx = 0x10\n[page.p]\nitem = three\nitem = four\n");
        assert_eq!(c.int("a", "x", 0), 16);
        assert_eq!(c.get("a", "y"), Some("two = 2"));
        assert_eq!(c.all("page.p", "item").collect::<Vec<_>>(), ["three", "four"]);
        assert_eq!(c.all("page.q", "item").collect::<Vec<_>>(), ["q"]);
        assert_eq!(c.sections("page."), ["page.q", "page.p"]);
        assert!(c.has_section("page.p") && !c.has_section("page.z"));

        // Within one file, a section may be continued.
        c.parse("c", "[page.q]\nitem = 1\n[a]\n[page.q]\nitem = 2\n");
        assert_eq!(c.all("page.q", "item").collect::<Vec<_>>(), ["1", "2"]);
        assert_eq!(c.errors(), 0);
        c.set("a", "x", "9");
        assert_eq!(c.int("a", "x", 0), 9);
        assert!(c.load(Path::new("/nonexistent")).is_err());
    }

    #[test]
    #[cfg_attr(not(feature = "input-evdev"), ignore = "needs a part that was left out")]
    fn types() {
        let mut c = Config::default();
        c.parse("a", "[b]\nn = 12x\nb = maybe\nt = Yes\n");
        assert_eq!(c.int("b", "n", 3), 3);
        assert!(c.flag("b", "b", true));
        assert!(c.flag("b", "t", false));
        assert_eq!(c.errors(), 2);
        let codes = ["1", "0x10", "KEY_POWER", "BTN_TOUCH"].map(key_code);
        assert_eq!(codes, [Some(1), Some(16), Some(116), Some(330)]);
        assert_eq!(key_code("KEY_RESERVED"), None);
        assert_eq!(key_code("power"), None);
    }

    #[test]
    fn layers_beneath() {
        let mut c = Config::default();
        c.parse("a", "[text]\na = 1\n[ui]\nfont = x\n");
        c.parse("b", "[ui]\nfont =\npages = a, ,b ,\n");
        let mut lower = Config::default();
        lower.parse("c", "[text]\na = 2\nb = 3\n[ui]\nscale = 1\n");
        lower.keep_only(&["text"]);
        c.add_beneath(lower);
        assert_eq!(c.pairs("text"), [("a", "1"), ("b", "3")]);
        assert_eq!((c.get("ui", "scale"), c.errors()), (None, 1));
        assert_eq!((c.get("ui", "font"), c.required("ui", "font")), (None, Some("x")));
        assert_eq!(c.list("ui", "pages"), ["a", "b"]);
    }

    /// A byte order mark is no part of the first section's name.
    #[test]
    fn skips_a_byte_order_mark() {
        let mut c = Config::silent();
        c.parse("a", "\u{feff}[ui]\nfont = 1\n");
        assert_eq!(c.get("ui", "font"), Some("1"));
        assert!(c.mistakes().is_empty());
    }

    #[test]
    fn mistakes_have_a_place() {
        let mut c = Config::silent();
        c.parse("a", "[ui]\nx\nfont = 1\n\n[page.p]\nitem = 1\nitem = 2\n");
        c.parse("b", "[ui]\n# comment\nfont = 2\nfont =\n[none]\n[none]\n");
        c.set("ui", "scale", "x");
        c.wrong_value("page.p", "item", "1", "one");
        c.wrong_value("ui", "font", "1", "one");
        c.wrong_key("ui", "font", "any");
        c.wrong_key("ui", "font", "any");
        c.wrong_section("page.p", "header");
        c.wrong_key("ui", "scale", "set");
        c.validate();
        let all: Vec<_> = c.mistakes().iter().map(Mistake::to_string).collect();
        assert_eq!(
            all,
            [
                "a:2: expected \"key = value\" inside a [section]",
                "a:6: [page.p] item = 1: one",
                "a:3: [ui] font = 1: one",
                "b:3: [ui] font: any",
                "a:5: [page.p]: header",
                "[ui] scale: set",
                "b:6: [none]: unknown section",
                "[ui] scale = x: expected a number from 10 to 1000",
            ]
        );
    }

    /// A program that checks a draft leaves out what has no place in it.
    #[test]
    fn an_empty_value_has_a_place() {
        let mut c = Config::silent();
        c.parse("a", "[ui]\n\naccent =\n");
        c.wrong_key("ui", "accent", "unknown key");
        let all: Vec<_> = c.mistakes().iter().map(Mistake::to_string).collect();
        assert_eq!(all, ["a:3: [ui] accent: unknown key"]);
    }

    /// Every key that the program knows is in the manual, below the name of its section.
    #[test]
    fn keys_are_documented() {
        let manual = include_str!("../docs/configuration.md");
        for (section, key, kind) in KNOWN {
            let name =
                section.strip_suffix('.').map_or(section.to_string(), |s| s.to_owned() + ".NAME");
            // Some sections have no heading of their own.
            let start = manual.find(&format!("# `[{name}]`")).unwrap_or_else(|| {
                assert!(["text", "icons"].contains(section), "[{name}] has no heading");
                0
            });
            let text = manual[start..].split_once('\n').unwrap().1;
            let text = text.split("\n## ").next().unwrap();
            assert!(
                *key == "*"
                    || text.contains(&format!("`{key}`"))
                    || text.contains(&format!("`{key} = ")),
                "[{name}] {key}"
            );
            // With its limit, but for those that only keep numbers from being absurd.
            if let Type::Within(_, most @ ..YEAR) = kind {
                let mut rows = text.lines().filter(|line| line.contains(&format!("`{key}`")));
                let has = |line: &str| {
                    line.split(|c: char| !c.is_ascii_digit()).any(|n| n == most.to_string())
                };
                assert!(rows.any(has), "[{name}] {key} can be at most {most}");
            }
        }
    }

    /// What is out of range does not become something else in silence.
    #[test]
    fn numbers_have_limits() {
        for (section, key, kind) in KNOWN {
            let section =
                if section.ends_with('.') { format!("{section}x") } else { section.to_string() };
            let (least, most) = match kind {
                Type::Within(least, most) => (*least, *most),
                Type::Auto => (0, YEAR),
                _ => continue,
            };
            let read = |n: i64| {
                let mut c = Config::silent();
                c.parse("a", &format!("[{section}]\n{key} = {n}\n"));
                (c.int(&section, key, -7), c.errors())
            };
            assert_eq!([read(least), read(most)], [(least, 0), (most, 0)], "{key}");
            assert_eq!([read(least - 1), read(most + 1)], [(-7, 1), (-7, 1)], "{key}");
        }
        // An empty value is not a wrong one.
        let mut c = Config::silent();
        c.parse("a", "[screen]\nbrightness =\ntimeout_ac =\n");
        c.validate();
        assert_eq!((c.int("screen", "brightness", 7), c.errors()), (7, 0));
    }

    #[test]
    fn free_keys() {
        let mut c = Config::default();
        c.parse("a", "[disks]\na = /a\nb = /b\n[metric.x]\nfrom = cpu\nas = bytes\n");
        c.parse("b", "[disks]\na = /c\nb =\n[metric.y]\nfrom = x\nas = octets\n");
        assert_eq!(c.pairs("disks"), [("a", "/c")]);
        c.validate();
        // Once, however often it is read.
        c.validate();
        assert_eq!(c.errors(), 1);
    }
}
