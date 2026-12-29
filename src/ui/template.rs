//! The templates that show metrics, and how a value becomes text on the screen:
//!
//! | | |
//! |---|---|
//! | `{key}` | value and unit |
//! | `{key:value}` | value only |
//! | `{time:%H:%M}` | strftime |
//! | `{icon:wifi}` | icon |
//! | `[ ... ]` | dropped whole when a metric inside is missing |
//! | `\x` | x itself |
use crate::config::Config;
use crate::files;
use crate::icons::Icons;
use crate::metrics::{Kind, Metric, Metrics, NO_NAME, in_line, is_name, rounded};
use crate::words::{self, Words};
use jiff::fmt::strtime::{BrokenDownTime, Config as TimeConfig};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Shown in place of a value that does not exist.
pub const MISSING: &str = "–";

/// A part of an expanded template.
#[derive(Debug, Default, PartialEq)]
pub struct Part<'a> {
    pub text: String,
    /// The metric that it shows.
    pub key: Option<&'a str>,
    /// Whether the end of its value is lost.
    is_cut: bool,
}

/// Why a template has no exact text.
#[derive(Debug, PartialEq)]
pub enum Inexact {
    Missing,
    Cut,
}

/// What `[units]` has for a unit: another one, what to multiply by, and what to add. Tells
/// what is wrong with it.
fn other(config: &Config, unit: &str, text: &str) -> Option<(String, f64, f64)> {
    let parts: Vec<_> = text.split(',').map(str::trim).collect();
    let number = |i: usize, default| match parts.get(i) {
        None => Some(default),
        Some(part) => files::leading_number(part).filter(|(_, r)| r.is_empty()).map(|n| n.0),
    };
    match (parts[0], number(1, 1.0), number(2, 0.0)) {
        (other, Some(scale), Some(offset)) if !other.is_empty() && parts.len() <= 3 => {
            Some((other.to_owned(), scale, offset))
        }
        _ => {
            let wrong = "expected a unit, and what to multiply by and to add";
            config.wrong_value("units", unit, text, wrong);
            None
        }
    }
}

/// Tells which values of `[units]` are wrong and drops them, so that the one before each
/// counts.
pub fn drop_wrong(config: &mut Config) {
    config.keep_right("units", |config, unit, text| other(config, unit, text).is_some());
}

/// How values are shown, whatever they are measured in.
#[derive(Debug, Default)]
pub struct Units {
    /// What to show instead of a unit, by what to multiply, and what to add.
    others: BTreeMap<String, (String, f64, f64)>,
    /// A thousand bytes to a KB, instead of 1024.
    decimal: bool,
}

impl Units {
    /// Those of `[units]`, such as "°C = °F, 1.8, 32".
    pub fn new(config: &Config) -> Units {
        let pairs = config.pairs("units").into_iter();
        let others = pairs.filter_map(|(u, text)| Some((u.to_owned(), other(config, u, text)?)));
        let decimal = config.get("ui", "kilobyte") == Some("1000");
        Units { others: others.collect(), decimal }
    }

    /// A number, how many decimals it is shown with, and its unit.
    fn number<'a>(&self, metric: &'a Metric) -> Option<(f64, usize, &'a str)> {
        let num = metric.num?;
        Some(match metric.kind {
            Kind::Bytes => scaled(num, if self.decimal { 1000.0 } else { 1024.0 }, words::BYTES),
            Kind::Bitrate => scaled(num, 1000.0, words::BIT_RATES),
            Kind::Number => {
                let decimals = metric.value.split_once('.').map_or(0, |(_, d)| d.len().min(9));
                (num, decimals, &metric.unit)
            }
            _ => return None,
        })
    }

    /// The value and the unit in English, before any conversion, in one line.
    pub fn plain(&self, metric: &Metric) -> (String, String) {
        if let (Kind::Duration, Some(seconds)) = (metric.kind, metric.num) {
            return (duration(seconds as u64, &Words::default()), String::new());
        }
        match self.number(metric).filter(|_| metric.kind != Kind::Number) {
            Some((number, decimals, unit)) => (rounded(number, decimals), unit.to_owned()),
            None => (in_line(&metric.value), metric.unit.clone()),
        }
    }

    /// Only for the screen: limits and ranges keep to what the value is measured
    /// in.
    fn convert(&self, metric: &Metric) -> Option<(String, String)> {
        let (number, decimals, unit) = self.number(metric)?;
        let (other, scale, offset) = self.others.get(unit)?;
        // As many digits as before: 2.5 W are 2500 mW, and 3 W are 0.003 kW.
        let shift = scale.abs().log10().round() as i32;
        let decimals = (decimals as i32).saturating_sub(shift).clamp(0, 9) as usize;
        Some((rounded(number * scale + offset, decimals), other.clone()))
    }
}

/// The number in the largest unit in which it is not below 1, and how many
/// decimals leave three digits.
fn scaled<'a>(num: f64, base: f64, units: &[&'a str]) -> (f64, usize, &'a str) {
    let (mut v, mut i) = (num, 0);
    // 999.5 would print as a four-digit "1000".
    while i + 1 < units.len() && v >= 999.5 {
        v /= base;
        i += 1;
    }
    let decimals = match v {
        _ if i == 0 => 0,
        ..9.995 => 2,
        ..99.95 => 1,
        _ => 0,
    };
    (v, decimals, units[i])
}

/// Shows metrics in the language, the icons and the units of the user.
#[derive(Default)]
pub struct View {
    words: Arc<Words>,
    icons: Arc<Icons>,
    units: Units,
    /// For programs, which get the values as they were measured.
    exact: bool,
}

impl View {
    pub fn new(words: Arc<Words>, icons: Arc<Icons>, units: Units) -> View {
        View { words, icons, units, exact: false }
    }

    /// The value and the unit of a metric as the user reads them.
    pub fn shown(&self, metric: &Metric) -> (String, String) {
        if self.exact {
            return (metric.value.clone(), metric.unit.clone());
        }
        let words = &self.words;
        let converted = self.units.convert(metric);
        let (value, unit) = converted.unwrap_or_else(|| self.units.plain(metric));
        let text = match metric.kind {
            Kind::Text => value,
            Kind::Number | Kind::Bytes | Kind::Bitrate => {
                value.replace('.', words.say(words::POINT))
            }
            Kind::Duration => duration(metric.num.unwrap_or(0.0) as u64, words),
            Kind::Word => words.say(&value).to_owned(),
            // A name says more than nothing.
            Kind::Icon => self.icons.find(&value).map_or(value, String::from),
        };
        (text, words.say(&unit).to_owned())
    }

    /// The text of a template, and whether every metric outside brackets had a
    /// value.
    pub fn expand(&self, m: &Metrics, template: &str) -> (String, bool) {
        let (parts, complete) = self.parts(m, template);
        (parts.into_iter().map(|part| part.text).collect(), complete)
    }

    /// The text of a template for whatever reads a QR code.
    pub fn exact(&self, m: &Metrics, template: &str) -> Result<String, Inexact> {
        let (words, icons) = (Arc::default(), self.icons.clone());
        let view = View { words, icons, units: Units::default(), exact: true };
        match view.parts(m, template) {
            (_, false) => Err(Inexact::Missing),
            (parts, _) if parts.iter().any(|part| part.is_cut) => Err(Inexact::Cut),
            (parts, _) => Ok(parts.into_iter().map(|part| part.text).collect()),
        }
    }

    /// The same as `expand`, with the text of each metric apart from what is around it.
    pub fn parts<'a>(&self, m: &Metrics, template: &'a str) -> (Vec<Part<'a>>, bool) {
        let (mut out, mut complete) = (Vec::<Part>::new(), true);
        let plain = |out: &mut Vec<Part>, c: char| match out.last_mut() {
            Some(Part { text, key: None, .. }) => text.push(c),
            _ => out.push(Part { text: c.into(), ..Part::default() }),
        };
        // Where a [group] starts in `out`, and whether its metrics have values.
        let mut group: Option<(usize, bool)> = None;
        let mut rest = template.chars();
        while let Some(c) = rest.next() {
            match c {
                '\\' => plain(&mut out, rest.next().unwrap_or(c)),
                '[' if group.is_none() => {
                    out.push(Part::default()); // what follows is dropped alone
                    group = Some((out.len() - 1, true));
                }
                ']' if group.is_some() => {
                    if let Some((start, false)) = group.take() {
                        out.truncate(start);
                    }
                }
                '{' => {
                    let Some((name, after)) = rest.as_str().split_once('}') else { break };
                    rest = after.chars();
                    let mut text = String::new();
                    let (found, is_cut) = self.field(m, name, &mut text);
                    out.push(Part { text, key: key(name), is_cut });
                    if !found {
                        match &mut group {
                            Some((_, ok)) => *ok = false,
                            None => complete = false,
                        }
                    }
                }
                c => plain(&mut out, c),
            }
        }
        (out, complete)
    }

    /// Adds what the text between braces stands for. Returns whether there is such a
    /// metric, and whether the end of its value is lost.
    fn field(&self, m: &Metrics, name: &str, out: &mut String) -> (bool, bool) {
        if let Some(format) = name.strip_prefix("time:") {
            out.push_str(&time(format, &jiff::ZonedDateTime::now(), &self.words));
            return (true, false);
        }
        if let Some(icon) = name.strip_prefix("icon:") {
            out.extend(self.icons.find(icon));
            return (true, false);
        }
        let (key, bare) = name.strip_suffix(":value").map_or((name, false), |key| (key, true));
        let Some(metric) = m.get(key) else {
            out.push_str(MISSING);
            return (false, false);
        };
        let (value, unit) = self.shown(&metric);
        out.push_str(&value);
        if !bare && !unit.is_empty() {
            if unit != "%" {
                out.push(' ');
            }
            out.push_str(&unit);
        }
        (true, !metric.is_whole())
    }
}

/// The two largest units of a duration.
fn duration(seconds: u64, words: &Words) -> String {
    let (days, hours, minutes) = (seconds / 86400, seconds / 3600, seconds / 60);
    let form = match (days, hours) {
        (1.., _) => words::DAYS,
        (_, 1..) => words::HOURS,
        _ => words::MINUTES,
    };
    let hours = if days > 0 { hours % 24 } else { hours };
    let text = words.say(form).replace("{d}", &days.to_string());
    text.replace("{h}", &hours.to_string()).replace("{m}", &(minutes % 60).to_string())
}

/// Formats a time as strftime does, with the names of the language.
fn time(format: &str, at: &jiff::ZonedDateTime, words: &Words) -> String {
    let at = BrokenDownTime::from(at);
    let print = |format: &str| {
        let mut text = String::new();
        let config = TimeConfig::new().lenient(true);
        at.format_with_config(&config, format, &mut text).map(|()| text).unwrap_or_default()
    };
    // The library has no %c and %x, and no modifiers.
    let whole = |c| match c {
        'c' => Some(words.say(words::DATE_AND_TIME)),
        'x' => Some(words.say(words::DATE)),
        _ => None,
    };
    let full = replace_directives(format, |c| whole(c).map(str::to_owned));
    let named = replace_directives(&full, |c| {
        let is_name = matches!(c, 'a' | 'A' | 'b' | 'B' | 'h' | 'p');
        is_name.then(|| words.say(&print(&format!("%{c}"))).replace('%', "%%"))
    });
    print(&named)
}

/// Replaces those directives of a format for which there is a text, and drops
/// the modifiers E and O of all.
fn replace_directives(format: &str, text: impl Fn(char) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = format.chars();
    while let Some(c) = rest.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut kind = rest.next();
        if matches!(kind, Some('E' | 'O')) {
            kind = rest.next();
        }
        match kind.map(|c| (c, text(c))) {
            Some((_, Some(text))) => out.push_str(&text),
            Some((c, None)) => out.extend(['%', c]),
            None => out.push('%'),
        }
    }
    out
}

/// The metrics that a template shows.
pub fn keys(template: &str) -> impl Iterator<Item = &str> {
    let mut rest = template;
    let fields = std::iter::from_fn(move || {
        loop {
            let at = rest.find(['\\', '{'])?;
            let is_field = rest[at..].starts_with('{');
            rest = &rest[at + 1..];
            if is_field {
                let (name, after) = rest.split_once('}')?;
                rest = after;
                return Some(name);
            }
            // What follows stands for itself.
            let mut letters = rest.chars();
            letters.next()?;
            rest = letters.as_str();
        }
    });
    fields.filter_map(key)
}

/// The metric that a name in braces stands for, if it is not a time or an icon.
fn key(name: &str) -> Option<&str> {
    let is_other = name.starts_with("time:") || name.starts_with("icon:");
    (!is_other).then(|| name.strip_suffix(":value").unwrap_or(name))
}

/// Whether a template has words of its own, which could be in another language.
pub fn has_words(template: &str) -> bool {
    let mut inside = false;
    let mut rest = template.chars();
    while let Some(c) = rest.next() {
        match c {
            '{' => inside = true,
            '}' => inside = false,
            _ if inside => {}
            // What follows stands for itself, so a brace there opens nothing.
            '\\' if rest.next().is_some_and(char::is_alphabetic) => return true,
            _ if c.is_alphabetic() => return true,
            _ => {}
        }
    }
    false
}

/// What is wrong with a template, if anything.
pub fn check(template: &str, icons: &Icons) -> Result<(), &'static str> {
    let mut group = false;
    let mut rest = template.chars();
    while let Some(c) = rest.next() {
        match c {
            '\\' => _ = rest.next(),
            '[' if group => return Err("nested ["),
            '[' => group = true,
            ']' if !group => return Err("] without ["),
            ']' => group = false,
            '{' => {
                let (name, after) = rest.as_str().split_once('}').ok_or("{ without }")?;
                rest = after.chars();
                if name.is_empty() {
                    return Err("empty {}");
                }
                if let Some(icon) = name.strip_prefix("icon:") {
                    icons.find(icon).ok_or("unknown icon")?;
                } else if !name.starts_with("time:")
                    && !is_name(name.strip_suffix(":value").unwrap_or(name))
                {
                    return Err(NO_NAME);
                }
            }
            _ => {}
        }
    }
    if group { Err("[ without ]") } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        let (view, m) = (View::default(), Metrics::default());
        for (v, bits, bytes) in [
            (0.0, "0 bps", "0 B"),
            (999.0, "999 bps", "999 B"),
            (1500.0, "1.50 kbps", "1.46 KB"),
            (999600.0, "1.00 Mbps", "976 KB"),
            (12.34e6, "12.3 Mbps", "11.8 MB"),
            (187.4e6, "187 Mbps", "179 MB"),
            (2.5e9, "2.50 Gbps", "2.33 GB"),
        ] {
            m.bitrate("r", v);
            m.bytes("b", v);
            assert_eq!(view.expand(&m, "{r}").0, bits);
            assert_eq!(view.expand(&m, "{b}").0, bytes);
        }
        for (s, text) in [(59, "0m"), (3700, "1h 1m"), (93784, "1d 2h")] {
            m.duration("d", s);
            assert_eq!(view.expand(&m, "{d}").0, text);
        }
        m.number("z", -0.04, 1, "W");
        assert_eq!(view.expand(&m, "{z}").0, "0.0 W");
    }

    /// The words and the decimal point change, but not what other metrics read.
    #[test]
    fn speaks_languages() {
        let mut config = Config::default();
        let text = "[text]\n. = ,\n{d}d {h}h = {d} T. {h} Std.\nFull = Voll\nMbps = Mbit/s\n\
            Sat = Sa\nDec = 100% Dez\n%m/%d/%y = %d.%m.%Y\n";
        config.parse("text", text);
        let words = Arc::new(Words::new(&config));
        let view = View::new(words.clone(), Arc::default(), Units::default());
        let m = Metrics::default();
        m.bitrate("rate", 1.5e6);
        m.duration("up", 93784);
        m.word("state", "Full");
        m.text("name", "Full");
        m.text("version", "6.12");
        for (template, text) in [
            ("{rate}", "1,50 Mbit/s"),
            ("{up}", "1 T. 2 Std."),
            ("{state} {name} {version}", "Voll Full 6.12"),
        ] {
            assert_eq!(view.expand(&m, template).0, text);
        }
        let plain = |key| view.units.plain(&m.get(key).unwrap());
        assert_eq!(plain("rate"), ("1.50".into(), "Mbps".into()));
        assert_eq!(plain("up"), ("1d 2h".into(), String::new()));

        // Not every system knows time zones by name.
        let at = jiff::civil::date(2026, 12, 26).at(21, 5, 0, 0);
        let at = at.to_zoned_datetime(jiff::tz::TimeZone::UTC).unwrap();
        for (format, text) in [
            ("%a %e. %b", "Sa 26. 100% Dez"),
            ("%A %Ey", "Saturday 26"),
            ("%x", "26.12.2026"),
            ("%%a %H", "%a 21"),
        ] {
            assert_eq!(time(format, &at, &words), text);
        }
    }

    #[test]
    fn converts_units() {
        let mut config = Config::default();
        config.parse(
            "a",
            "[ui]\nkilobyte = 1000\n[text]\n. = ,\n[units]\n°C = °F, 1.8, 32\nV = mV, 1000\n\
             GB = Go\nA = kA, 0.001\nW =\na = b, x\nc = , 2\nd = e, 1, 2, 3\n",
        );
        let units = Units::new(&config);
        assert_eq!((units.others.len(), config.errors()), (4, 3));
        let view = View::new(Arc::new(Words::new(&config)), Arc::default(), units);
        let m = Metrics::default();
        m.number("t", 48.17, 1, "°C");
        m.number("cold", -17.7778, 0, "°C");
        m.number("v", 3.7, 1, "V");
        m.number("w", 2.5, 1, "W");
        m.number("a", 3.0, 0, "A");
        assert_eq!(view.expand(&m, "{a}").0, "0,003 kA");
        m.bytes("b", 1.5e9);
        m.text("x", "n/a");
        assert_eq!(view.expand(&m, "{t} {cold} {v}").0, "118,7 °F 0 °F 3700 mV");
        assert_eq!(view.expand(&m, "{w} {b} {b:value} {x}").0, "2,5 W 1,50 Go 1,50 n/a");
        // Limits and other programs see what was measured.
        assert_eq!((m.num("t"), m.is("t", "48.2")), (Some(48.17), true));
    }

    #[test]
    fn templates() {
        let icons = Arc::new(crate::icons::tests::icons());
        let (view, m) = (View::new(Arc::default(), icons, Units::default()), Metrics::default());
        m.number("cpu", 42.0, 0, "%");
        m.text("name", "a b");
        for (template, text) in [
            ("CPU {cpu}", "CPU 42%"),
            ("{cpu:value}", "42"),
            ("{name}!", "a b!"),
            ("{gone}", MISSING),
            ("x[ {gone} y] z", "x z"),
            ("x[ {cpu}] z", "x 42% z"),
            ("\\[{cpu}\\]", "[42%]"),
            ("21 °C", "21 °C"),
        ] {
            assert_eq!(view.expand(&m, template).0, text);
        }
        let (parts, _) = view.parts(&m, "a[ {gone}][{cpu:value}] b");
        let parts: Vec<_> = parts.iter().map(|p| (p.text.as_str(), p.key)).collect();
        assert_eq!(parts, [("a", None), ("", None), ("42", Some("cpu")), (" b", None)]);
        assert!(view.expand(&m, "[{gone}]").1);
        assert!(!view.expand(&m, "{gone}").1);
        assert_eq!(view.expand(&m, "{time:%H:%M}").0.len(), 5);
        // As strftime does, an unknown directive does not lose the rest.
        assert!(view.expand(&m, "{time:%H %!}").0.len() > 2);
        assert_eq!(view.expand(&m, "{time:%x %Ey}").0.len(), 11);

        m.icon("sign", "wifi");
        assert_eq!(view.expand(&m, "{sign}").0, view.expand(&m, "{icon:wifi}").0);
        assert_eq!(view.expand(&m, "{sign}").0.chars().count(), 1);
        m.icon("sign", "no such icon");
        assert_eq!(view.expand(&m, "{sign}").0, "no such icon");
    }

    #[test]
    fn checks_templates() {
        let icons = crate::icons::tests::icons();
        let check = |template| check(template, &icons);
        assert_eq!(check("a {b} [c {d}] \\{ {icon:wifi}"), Ok(()));
        assert_eq!(keys(r"\{a} {b} \\{c:value} {time:%H} é\é{d").collect::<Vec<_>>(), ["b", "c"]);
        assert!(has_words(r"\{Name}") && has_words(r"\a") && !has_words(r"\{1} \\{a}"));
        assert!(has_words("{a} b") && has_words("Ping {a}") && !has_words("{a:value} 1 [{b}]"));
        for wrong in
            ["{a", "[a", "a]", "[[a]]", "{}", "{icon:nope}", "{a:foo}", "{a b}", "{:value}"]
        {
            assert!(check(wrong).is_err(), "{wrong}");
        }
    }
}
