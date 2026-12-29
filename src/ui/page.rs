//! The `[page.*]` sections as they are written in the configuration.
use super::code::Code;
use super::template;
use super::text::Style;
use super::theme::{Palette, Tint};
use crate::config::{Config, MOST_COLUMNS};
use crate::files;
use crate::icons::Icons;
use crate::live::Chart;
use crate::metrics::{Metrics, NO_NAME, is_name};
use crate::words::Words;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const CHART_POINTS: usize = 60;
/// The most names in `[ui] pages`.
const MOST_LISTED: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Big,
    Text,
    Caption,
    Row,
    Bar,
    Chart,
    /// A small upright bar for each metric that a pattern stands for.
    Bars,
    /// A QR code.
    Code,
    Line,
    /// What follows starts a new column.
    Break,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

/// What can follow the arguments of an item, as in "| color = warm".
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Options {
    pub color: Option<Tint>,
    pub align: Align,
    pub size: Option<Style>,
    /// In units that grow with the panel.
    pub height: Option<f64>,
    /// Text that is too wide moves past instead of taking several lines.
    pub scroll: bool,
}

/// What a bar or chart shows from its lower to its upper end.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Range {
    Fixed(f64, f64),
    /// From 0 to the highest sample.
    Highest,
    /// From the lowest sample to the highest.
    Samples,
}

impl Range {
    /// "LOW..HIGH", or "auto" for a chart.
    fn parse(text: &str, chart: bool) -> Option<Range> {
        if text == "auto" && chart {
            return Some(Range::Samples);
        }
        let number = |text| files::leading_number(text).filter(|(_, rest)| rest.trim().is_empty());
        let (low, high) = text.split_once("..")?;
        let (low, high) = (number(low)?.0, number(high)?.0);
        (low < high && (high - low).is_finite()).then_some(Range::Fixed(low, high))
    }

    /// Both ends, for these samples.
    fn ends(self, samples: &[Option<f64>]) -> (f64, f64) {
        let all = || samples.iter().flatten().copied();
        match self {
            Range::Fixed(low, high) => (low, high),
            Range::Highest => (0.0, all().fold(0.0, f64::max)),
            Range::Samples => {
                (all().fold(f64::INFINITY, f64::min), all().fold(f64::NEG_INFINITY, f64::max))
            }
        }
    }

    /// Where a value is in the range, from 0 to 1.
    pub fn place(self, value: f64, samples: &[Option<f64>]) -> f64 {
        let (low, high) = self.ends(samples);
        if high > low {
            // Halves, because the whole can be more than a number holds.
            ((value / 2.0 - low / 2.0) / (high / 2.0 - low / 2.0)).clamp(0.0, 1.0)
        } else if self == Range::Samples {
            0.5 // a value that never changed is neither low nor high
        } else {
            0.0
        }
    }
}

/// The samples of a chart, the oldest first.
pub struct History {
    pub samples: [Option<f64>; CHART_POINTS],
    every: Duration,
    at: Option<Instant>,
}

pub struct Item {
    pub kind: Kind,
    /// Shown only while all its metrics have values.
    pub optional: bool,
    pub args: Vec<String>,
    /// The value has a line of its own in the sizes from this number on; stays so
    /// once needed.
    pub stacked_from: usize,
    pub history: Option<History>,
    pub range: Range,
    pub options: Options,
    /// The text of the QR code that was made last, and the code.
    code: Option<(String, Option<Rc<Code>>)>,
}

pub struct Page {
    pub name: String,
    pub title: String,
    /// None for as many as suit the panel.
    pub columns: Option<i32>,
    pub items: Vec<Item>,
}

impl Kind {
    /// How many of the arguments, from the first, are templates.
    fn templates(self) -> usize {
        match self {
            Kind::Line | Kind::Break => 0,
            Kind::Row => 2,
            Kind::Big | Kind::Text | Kind::Caption | Kind::Bar | Kind::Chart => 1,
            Kind::Bars | Kind::Code => 1,
        }
    }

    /// Whether the second argument is a metric, or a pattern for some.
    fn shows_one(self) -> bool {
        matches!(self, Kind::Big | Kind::Bar | Kind::Chart | Kind::Bars)
    }

    /// Whether the templates are for people, and can have a translation.
    fn is_read(self) -> bool {
        self != Kind::Code
    }
}

impl Options {
    fn set(&mut self, kind: Kind, key: &str, value: &str, palette: &Palette) -> Option<()> {
        let is_text = matches!(kind, Kind::Text | Kind::Caption);
        match key {
            // A camera needs a dark code on something light.
            "color" if !matches!(kind, Kind::Break | Kind::Code) => {
                self.color = Some(palette.find(value)?)
            }
            "align" if is_text || matches!(kind, Kind::Big | Kind::Code) => {
                self.align = match value {
                    "left" => Align::Left,
                    "center" => Align::Center,
                    "right" => Align::Right,
                    _ => return None,
                }
            }
            "size" if is_text => {
                self.size = Some(match value {
                    "caption" => Style::Small,
                    "text" => Style::Body,
                    "title" => Style::Title,
                    "big" => Style::Big,
                    _ => return None,
                });
            }
            "height" if matches!(kind, Kind::Bar | Kind::Chart | Kind::Bars | Kind::Code) => {
                let (height, rest) = files::leading_number(value)?;
                let valid = rest.is_empty() && (1.0..=1000.0).contains(&height);
                self.height = Some(valid.then_some(height)?);
            }
            "scroll" if is_text || kind == Kind::Row => {
                self.scroll = match value {
                    "yes" => true,
                    "no" => false,
                    _ => return None,
                }
            }
            _ => return None,
        }
        Some(())
    }
}

/// An argument such as "color = warm".
fn option(text: &str) -> Option<(&str, &str)> {
    let (key, value) = text.split_once('=')?;
    let key = key.trim();
    ["color", "align", "size", "height", "scroll"].contains(&key).then(|| (key, value.trim()))
}

/// An item as it is written.
struct Written {
    kind: Kind,
    optional: bool,
    args: Vec<String>,
    options: Vec<(String, String)>,
}

impl Item {
    /// Whether the text is for a QR code, also with a mistake in it.
    fn is_code(text: &str) -> bool {
        let name = text.split('|').next().unwrap_or_default().trim();
        name.strip_suffix('?').unwrap_or(name) == "qr"
    }

    fn split(text: &str) -> Result<Written, String> {
        let mut parts = text.split('|').map(str::trim);
        let name = parts.next().unwrap_or_default();
        let (name, optional) = name.strip_suffix('?').map_or((name, false), |n| (n, true));
        let (kind, wanted) = match name {
            "big" => (Kind::Big, 2..=2),
            "text" => (Kind::Text, 1..=1),
            "caption" => (Kind::Caption, 1..=1),
            "row" => (Kind::Row, 2..=2),
            "bar" => (Kind::Bar, 2..=3),
            "chart" => (Kind::Chart, 2..=4),
            "bars" => (Kind::Bars, 2..=3),
            "qr" => (Kind::Code, 1..=1),
            "line" => (Kind::Line, 0..=0),
            "break" => (Kind::Break, 0..=0),
            _ => return Err("unknown item type".to_owned()),
        };
        let mut args: Vec<_> = parts.map(str::to_owned).collect();
        let mut options = Vec::new();
        // Text that an item needs is text, whatever it looks like.
        while args.len() > *wanted.start() {
            let Some((key, value)) = args.last().and_then(|arg| option(arg)) else { break };
            options.push((key.to_owned(), value.to_owned()));
            args.pop();
        }
        if !wanted.contains(&args.len()) {
            return Err(format!("\"{name}\" takes {} argument(s)", wanted.start()));
        }
        Ok(Written { kind, optional, args, options })
    }

    fn parse(text: &str, words: &Words, icons: &Icons, palette: &Palette) -> Result<Item, String> {
        let Written { kind, optional, mut args, options: written } = Item::split(text)?;
        let mut options = Options::default();
        if kind == Kind::Code {
            options.align = Align::Center;
        }
        for (key, value) in &written {
            let set = options.set(kind, key, value, palette);
            set.ok_or_else(|| match kind {
                Kind::Code => format!("this \"{key}\" does not work here"),
                _ => format!("\"{key} = {value}\" does not work here"),
            })?;
        }
        for arg in args.iter_mut().take(kind.templates()).filter(|_| kind.is_read()) {
            *arg = words.say(arg).to_owned();
        }
        for arg in &args {
            template::check(arg, icons)?;
        }
        if kind.shows_one() {
            // Bars are for all that a pattern stands for.
            let name = args.get(1).map_or("", String::as_str);
            let is_right = match kind {
                Kind::Bars => name.split('*').all(|part| part.is_empty() || is_name(part)),
                _ => is_name(name),
            };
            if !is_right {
                return Err(format!("\"{name}\": {NO_NAME}"));
            }
        }
        let (range, default) = match kind {
            Kind::Chart => (args.get(3), Range::Highest),
            _ => (
                args.get(2).filter(|_| matches!(kind, Kind::Bar | Kind::Bars)),
                Range::Fixed(0.0, 100.0),
            ),
        };
        let range = match range.filter(|text| !text.is_empty()) {
            Some(text) => Range::parse(text, kind == Kind::Chart)
                .ok_or_else(|| format!("\"{text}\" is no range such as 20..90"))?,
            None => default,
        };
        let minutes = match args.get(2).filter(|m| kind == Kind::Chart && !m.is_empty()) {
            Some(text) => files::leading_number(text)
                .filter(|(n, rest)| rest.is_empty() && (1.0..=1440.0).contains(n))
                .map(|(n, _)| n)
                .ok_or_else(|| format!("\"{text}\" is no number of minutes from 1 to 1440"))?,
            None => 5.0,
        };
        let history = (kind == Kind::Chart).then(|| {
            let seconds = minutes * 60.0 / CHART_POINTS as f64;
            let every = Duration::from_secs_f64(seconds);
            History { samples: [None; CHART_POINTS], every, at: None }
        });
        Ok(Item {
            kind,
            optional,
            args,
            stacked_from: usize::MAX,
            history,
            range,
            options,
            code: None,
        })
    }

    pub fn arg(&self, i: usize) -> &str {
        self.args.get(i).map_or("", String::as_str)
    }

    /// The metrics that it shows.
    pub fn metrics(&self) -> impl Iterator<Item = &str> {
        let templates = self.args.iter().take(self.kind.templates());
        templates
            .flat_map(|text| template::keys(text))
            .chain(self.kind.shows_one().then(|| self.arg(1)))
    }

    /// The QR code of this text, which is only made when the text changes.
    pub fn code(&mut self, text: &str) -> Option<Rc<Code>> {
        if self.code.as_ref().is_none_or(|(before, _)| before != text) {
            self.code = Some((text.to_owned(), Code::new(text).map(Rc::new)));
        }
        self.code.as_ref()?.1.clone()
    }

    /// Goes on with the chart of the same metric and length in `old`.
    pub fn keep_history<'a>(&mut self, mut old: impl Iterator<Item = &'a mut Item>) {
        let Some(new) = &mut self.history else { return };
        let metric = self.args.get(1);
        let same = |i: &&mut Item| {
            i.args.get(1) == metric && i.history.as_ref().is_some_and(|h| h.every == new.every)
        };
        if let Some(history) = old.find(same).and_then(|item| item.history.as_mut()) {
            (new.samples, new.at) = (history.samples, history.at);
        }
    }

    /// The chart as it is now.
    pub fn chart(&self) -> Option<Chart> {
        let h = self.history.as_ref()?;
        let period_ms = h.every.as_millis() as u64;
        Some(Chart { metric: self.arg(1).to_owned(), period_ms, samples: h.samples.to_vec() })
    }

    /// Shows the chart of the same metric and length, if it is among them.
    pub fn set_chart(&mut self, charts: &[Chart]) {
        let metric = self.arg(1).to_owned();
        let Some(h) = &mut self.history else { return };
        let same = |c: &&Chart| {
            c.metric == metric
                && u128::from(c.period_ms) == h.every.as_millis()
                && c.samples.len() == CHART_POINTS
        };
        if let Some(chart) = charts.iter().find(same) {
            h.samples.copy_from_slice(&chart.samples);
        }
    }

    /// Adds the current value to a chart, when that is due or `now`.
    pub fn sample(&mut self, m: &Metrics, now: bool) {
        let Some(h) = &mut self.history else { return };
        let time = Instant::now();
        if now || h.at.is_none_or(|at| time >= at) {
            // From when it was due, not from now, which is always a little later.
            let next = h.at.filter(|_| !now).map(|at| at + h.every);
            h.at = Some(next.filter(|next| *next > time).unwrap_or(time + h.every));
            h.samples.rotate_left(1);
            h.samples[CHART_POINTS - 1] = self.args.get(1).and_then(|key| m.num(key));
        }
    }
}

impl Page {
    /// The number of columns if a large number has to fit into them.
    pub fn columns_of_big(&self) -> Option<i32> {
        self.columns.filter(|_| self.items.iter().any(|item| item.kind == Kind::Big))
    }
}

/// Pages in the order of `[ui] pages`. What is wrong is told and left out.
pub fn parse(config: &Config, words: &Words, icons: &Icons, palette: &Palette) -> Vec<Page> {
    let mut pages = Vec::new();
    let listed = config.list("ui", "pages");
    let mut add = |name: &str| {
        let section = format!("page.{name}");
        if !config.has_section(&section) {
            let wrong = format!("\"{name}\" is named, but there is no [{section}]");
            return config.wrong_key("ui", "pages", wrong);
        }
        let own = title(config, &section);
        let mut title = words.say(&own).to_owned();
        if let Err(wrong) = template::check(&title, icons) {
            config.wrong_value(&section, "title", &own, wrong);
            title = capitalized(name);
        }
        let mut items = Vec::new();
        for text in config.all(&section, "item") {
            match Item::parse(text, words, icons, palette) {
                Ok(item) => items.push(item),
                // It can have a password.
                Err(wrong) if Item::is_code(text) => {
                    config.wrong_secret(&section, "item", text, wrong);
                }
                Err(wrong) => config.wrong_value(&section, "item", text, wrong),
            }
        }
        let columns = config.within(&section, "columns", 1, MOST_COLUMNS).map(|n| n as i32);
        pages.push(Page { name: name.to_owned(), title, columns, items });
    };
    if listed.len() > MOST_LISTED {
        config.wrong_key("ui", "pages", format!("there are more than {MOST_LISTED} names"));
    }
    let first = listed.iter().position(|name| *name == "*");
    for (i, name) in listed.iter().enumerate().take(MOST_LISTED) {
        if *name != "*" {
            add(name);
            continue;
        }
        if first != Some(i) {
            config.wrong_key("ui", "pages", "\"*\" can be there once");
            continue;
        }
        // Every other page, such as those from conf.d.
        for section in config.sections("page.") {
            if let Some(name) = section.strip_prefix("page.").filter(|n| !listed.contains(n)) {
                add(name);
            }
        }
    }
    pages
}

/// The title in the configuration, or the name of the page.
fn title(config: &Config, section: &str) -> String {
    let name = section.strip_prefix("page.").unwrap_or(section);
    config.get(section, "title").map_or_else(|| capitalized(name), str::to_owned)
}

/// Every text of the pages that can have a translation.
pub fn texts(config: &Config) -> Vec<String> {
    let mut texts = Vec::new();
    for section in config.sections("page.") {
        texts.push(title(config, section));
        let items = config.all(section, "item").filter_map(|text| Item::split(text).ok());
        let items = items.filter(|w| w.kind.is_read());
        texts.extend(items.flat_map(|w| w.args.into_iter().take(w.kind.templates())));
    }
    texts.retain(|text| template::has_words(text));
    texts
}

fn capitalized(name: &str) -> String {
    let mut letters = name.chars();
    letters.next().map(|c| c.to_ascii_uppercase()).into_iter().chain(letters).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Item, String> {
        let mut config = Config::default();
        config.parse("a", "[colors]\nwarm = FFB000\n");
        Item::parse(text, &Words::default(), &Icons::default(), &Palette::new(&config))
    }

    /// Captions and titles change with the language, metrics do not.
    #[test]
    fn translates() {
        let mut config = Config::default();
        config.parse(
            "a",
            "[ui]\npages = *\n[text]\nA = Titel\nload = Last\n{x} of y = y: {x}\n\
             [page.a]\nitem = bar | load | load\nitem = row | {x} of y | {load}\nitem = line\n",
        );
        assert_eq!(texts(&config), ["A", "load", "{x} of y"]);
        let pages =
            super::parse(&config, &Words::new(&config), &Icons::default(), &Palette::new(&config));
        let args = |i: usize| pages[0].items[i].args.join("|");
        assert_eq!((config.errors(), pages[0].title.as_str()), (0, "Titel"));
        assert_eq!([args(0), args(1)], ["Last|load", "y: {x}|{load}"]);
    }

    #[test]
    fn minutes_of_a_chart() {
        for right in ["", "1", "2.5", "1440"] {
            assert!(parse(&format!("chart | a | b | {right}")).is_ok(), "{right}");
        }
        for wrong in ["1O", "-5", "30s", "0", "1441", "x", "NaN"] {
            let told = parse(&format!("chart | a | b | {wrong}")).err().unwrap();
            assert_eq!(told, format!("\"{wrong}\" is no number of minutes from 1 to 1440"));
        }
    }

    /// Each page that is listed costs time and memory.
    #[test]
    fn lists_no_page_without_end() {
        let count = |listed: &str| {
            let mut config = Config::silent();
            config.parse("a", &format!("[ui]\npages = {listed}\n[page.a]\n[page.b]\n"));
            let pages =
                super::parse(&config, &Words::default(), &Icons::default(), &Palette::new(&config));
            (pages.len(), config.errors())
        };
        assert_eq!(count("*"), (2, 0));
        assert_eq!(count("b, *, b"), (3, 0));
        assert_eq!(count("*, *"), (2, 1));
        assert_eq!(count(&vec!["a"; MOST_LISTED + 1].join(", ")), (MOST_LISTED, 1));
    }

    /// What a QR code is made of can be a password, and stays out of the log.
    #[test]
    fn keeps_codes_secret() {
        for wrong in ["S:a;P:pass[word;;", "S:a;P:{pass;;", "P:a|pass;;", "P:a | color = pass"] {
            for name in ["qr", " qr? "] {
                let mut config = Config::silent();
                config.parse("a", &format!("[page.a]\nitem = line\nitem = {name} | {wrong}\n"));
                config.set("ui", "pages", "a");
                super::parse(&config, &Words::default(), &Icons::default(), &Palette::new(&config));
                let told: Vec<_> = config.mistakes().iter().map(|m| m.to_string()).collect();
                assert_eq!(told.len(), 1, "{told:?}");
                assert!(told[0].starts_with("a:3: [page.a] item: "), "{told:?}");
                assert!(!told[0].contains("pass"), "{told:?}");
            }
        }
    }

    #[test]
    fn options() {
        let item = parse("bar | a | b | 0..5 | height = 12 | color = warm 50%").unwrap();
        assert_eq!((item.args.len(), item.options.height), (3, Some(12.0)));
        assert_eq!(item.options.color, Some(Tint { rgb: 0xFFB000, opacity: 0.5 }));
        let item = parse("text | a = b | size = big | align = right").unwrap();
        assert_eq!((item.args.join("|"), item.options.align), ("a = b".into(), Align::Right));
        assert_eq!(item.options.size, Some(Style::Big));
        assert!(parse("break").is_ok());
        assert_eq!(parse("row | Size | size = {x}").unwrap().args[1], "size = {x}");
        assert!(parse("row | a | b | scroll = yes").unwrap().options.scroll);
        assert_eq!(parse("qr | {x}").unwrap().options.align, Align::Center);
        for wrong in [
            "qr | {x} | color = warm",
            "text | a | scroll = 5",
            "bar | a | b | scroll = yes",
            "break | color = warm",
            "text | a | color = cold",
            "text | a | align = top",
            "text | a | size = 12",
            "text | a | height = 5",
            "bar | a | b | height = 0",
            "bar | a | b | height = 5x",
            "row | a | b | align = left",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn parses_items() {
        let item = parse("chart? | Load | load.1 | 10").unwrap();
        assert!(item.kind == Kind::Chart && item.optional);
        assert_eq!(item.history.unwrap().every, Duration::from_secs(10));
        for wrong in [
            "",
            "row | a",
            "row | a | b | c",
            "text | {a",
            "line | x",
            "bigger | a | b",
            "qr",
            "bars | a",
            "bars | a | b | auto",
            "bar | a | b | 9",
            "bar | a | b | 9..1",
            "bar | a | b | auto",
            "bar | a | b | 1..2 | 3",
            "chart | a | b | 5 | 1..x",
            "chart | a | b | 5 | 1..1",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn ranges() {
        let range = |text| parse(text).unwrap().range;
        assert_eq!(range("bar | a | b"), Range::Fixed(0.0, 100.0));
        assert_eq!(range("bar | a | b | -20 .. 1.5e3"), Range::Fixed(-20.0, 1500.0));
        assert_eq!(range("chart | a | b | 5"), Range::Highest);
        assert_eq!(range("chart | a | b | | 20..90"), Range::Fixed(20.0, 90.0));
        let auto = parse("chart | a | b | | auto").unwrap();
        assert_eq!((auto.range, auto.history.unwrap().every.as_secs()), (Range::Samples, 5));

        let samples = [None, Some(40.0), Some(50.0)];
        for (range, value, place) in [
            (Range::Fixed(20.0, 60.0), 50.0, 0.75),
            (Range::Fixed(20.0, 60.0), 10.0, 0.0),
            (Range::Fixed(-10.0, 10.0), 99.0, 1.0),
            (Range::Fixed(-8e307, 8e307), 0.0, 0.5),
            (Range::Highest, 25.0, 0.5),
            (Range::Samples, 45.0, 0.5),
        ] {
            assert_eq!(range.place(value, &samples), place, "{range:?} {value}");
        }
        assert_eq!(Range::Highest.place(0.0, &[Some(0.0)]), 0.0);
        assert_eq!(Range::Samples.place(7.0, &[Some(7.0)]), 0.5);
        assert_eq!(Range::Samples.place(7.0, &[None]), 0.5);
    }
}
