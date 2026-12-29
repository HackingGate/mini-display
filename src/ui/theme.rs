//! The colors and measures of `[colors]` and `[layout]`. Their usual
//! values are in default.ini, and nowhere else.
use crate::config::{Config, MOST_COLUMNS};
use std::collections::BTreeMap;

/// The colors that the others are made of by default.
const BASIC: [&str; 6] = ["background", "foreground", "dim", "accent", "alert", "charging"];
/// How many names of colors can stand for each other.
const DEEPEST: u32 = 5;
/// How many values of a color to try: the last ones, and after them the first, which
/// is that of the defaults. Each can name another color, so trying all of many takes for ever.
const LAYERS: usize = 3;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Tint {
    /// 0xRRGGBB
    pub rgb: u32,
    pub opacity: f32,
}

/// What was set for a color, the last first.
fn values<'a>(config: &'a Config, key: &'a str) -> impl Iterator<Item = &'a str> {
    let mut all: Vec<_> = config.all("colors", key).rev().filter(|v| !v.is_empty()).collect();
    if all.len() > LAYERS {
        all.drain(LAYERS..all.len() - 1);
    }
    all.into_iter()
}

/// "RRGGBB" or the name of a color, and after it how much of it in percent.
fn parse(config: &Config, text: &str, deepest: u32) -> Option<Tint> {
    let part =
        text.rsplit_once(' ').and_then(|(color, part)| Some((color, part.strip_suffix('%')?)));
    let (color, percent) = match part {
        Some((color, percent)) => (color.trim(), percent.parse::<u8>().ok().filter(|p| *p <= 100)?),
        None => (text, 100),
    };
    let mut set = values(config, color).peekable();
    let mut tint = match set.peek() {
        Some(_) => {
            let deepest = deepest.checked_sub(1)?;
            set.find_map(|other| parse(config, other, deepest))?
        }
        None => {
            let digits = color.len() == 6 && color.bytes().all(|b| b.is_ascii_hexdigit());
            let rgb = u32::from_str_radix(color, 16).ok().filter(|_| digits)?;
            Tint { rgb, opacity: 1.0 }
        }
    };
    tint.opacity *= f32::from(percent) / 100.0;
    Some(tint)
}

/// The color of each part of the screen.
pub struct Palette {
    pub background: u32,
    pub foreground: Tint,
    pub alert: Tint,
    pub title: Tint,
    pub caption: Tint,
    /// In front of a large number, and behind it.
    pub lead: Tint,
    pub unit: Tint,
    pub bar: Tint,
    pub chart: Tint,
    /// The part of a bar that is not filled, and the strip's other segments.
    pub track: Tint,
    pub line: Tint,
    pub strip: Tint,
    /// Another page's segment with a value beyond its limit.
    pub strip_alert: Tint,
    named: BTreeMap<String, Tint>,
}

/// The basic colors that count, as 0xRRGGBB.
pub fn basic(config: &Config) -> Vec<(&'static str, u32)> {
    let palette = Palette::new(config);
    let rgb = |name: &str| palette.named.get(name).map_or(0xFFFFFF, |tint| tint.rgb);
    BASIC.into_iter().map(|name| (name, rgb(name))).collect()
}

impl Palette {
    pub fn new(config: &Config) -> Palette {
        // Where the last value is wrong, one before it counts.
        let color = |key| {
            let tint = |text: &str| parse(config, text, DEEPEST);
            let mut values = values(config, key);
            let last = values.next();
            if let Some(wrong) = last.filter(|text| tint(text).is_none()) {
                config.wrong_value("colors", key, wrong, "expected a color");
            }
            let tint = last.into_iter().chain(values).find_map(tint);
            tint.unwrap_or(Tint { rgb: 0xFFFFFF, opacity: 1.0 })
        };
        let names = config.keys_of("colors").into_iter();
        let named: BTreeMap<_, _> = names.map(|name| (name.to_owned(), color(name))).collect();
        let get =
            |name: &str| named.get(name).copied().unwrap_or(Tint { rgb: 0xFFFFFF, opacity: 1.0 });
        Palette {
            background: get("background").rgb,
            foreground: get("foreground"),
            alert: get("alert"),
            title: get("title"),
            caption: get("caption"),
            lead: get("lead"),
            unit: get("unit"),
            bar: get("bar"),
            chart: get("chart"),
            track: get("track"),
            line: get("line"),
            strip: get("strip"),
            strip_alert: get("strip_alert"),
            named,
        }
    }

    /// A color as an item or `[tint]` names it.
    pub fn find(&self, text: &str) -> Option<Tint> {
        let empty = Config::default();
        let part = text.rsplit_once(' ').filter(|(_, part)| part.ends_with('%'));
        let (name, part) = part.unwrap_or((text, ""));
        let Some(tint) = self.named.get(name.trim()) else { return parse(&empty, text, 0) };
        let rest = parse(&empty, &format!("000000 {part}"), 0).filter(|_| !part.is_empty());
        let opacity = if part.is_empty() { 1.0 } else { rest?.opacity };
        Some(Tint { opacity: tint.opacity * opacity, ..*tint })
    }
}

/// Sizes in units that grow with the panel.
#[derive(Clone, Copy)]
pub struct Measures {
    pub column_width: f64,
    pub page_height: f64,
    pub max_columns: i32,
    pub column_gap: f64,
    /// Percent of the panel's shorter side.
    pub margin: f64,
    pub text: f64,
    pub caption: f64,
    pub big: f64,
    pub title: f64,
    /// How much smaller and larger the text of a page can get, in percent.
    pub shrink: f64,
    pub grow: f64,
    /// The smallest text, in pixels.
    pub min_text: i32,
    pub item_gap: f64,
    /// How much an item's gap can grow to fill a page.
    pub item_spread: f64,
    pub bar: f64,
    pub chart: f64,
    pub chart_line: f64,
    pub strip: f64,
    pub round_bars: bool,
}

impl Measures {
    pub fn new(config: &Config) -> Measures {
        let get = |key, least, most| config.measure("layout", key, least, most);
        Measures {
            column_width: get("column_width", 40.0, 2000.0),
            page_height: get("page_height", 40.0, 2000.0),
            max_columns: get("max_columns", 1.0, MOST_COLUMNS as f64) as i32,
            column_gap: get("column_gap", 0.0, 200.0),
            margin: get("margin", 0.0, 25.0),
            text: get("text", 4.0, 200.0),
            caption: get("caption", 4.0, 200.0),
            big: get("big", 4.0, 400.0),
            title: get("title", 4.0, 200.0),
            shrink: get("shrink", 50.0, 100.0),
            grow: get("grow", 100.0, 200.0),
            min_text: get("min_text", 6.0, 100.0) as i32,
            item_gap: get("item_gap", 0.0, 200.0),
            item_spread: get("item_spread", 0.0, 1000.0),
            bar: get("bar", 1.0, 200.0),
            chart: get("chart", 4.0, 1000.0),
            chart_line: get("chart_line", 0.5, 50.0),
            strip: get("strip", 1.0, 100.0),
            round_bars: config.flag("layout", "round_bars", true),
        }
    }
}

/// The sizes of `[layout]` that count.
pub fn sizes(config: &Config) -> Vec<(&'static str, f64)> {
    let m = Measures::new(config);
    vec![
        ("column_width", m.column_width),
        ("page_height", m.page_height),
        ("max_columns", m.max_columns.into()),
        ("column_gap", m.column_gap),
        ("margin", m.margin),
        ("text", m.text),
        ("caption", m.caption),
        ("big", m.big),
        ("title", m.title),
        ("shrink", m.shrink),
        ("grow", m.grow),
        ("min_text", m.min_text.into()),
        ("item_gap", m.item_gap),
        ("item_spread", m.item_spread),
        ("bar", m.bar),
        ("chart", m.chart),
        ("chart_line", m.chart_line),
        ("strip", m.strip),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// However many files have a wrong color, the default is still there.
    #[test]
    fn default_colors_stay() {
        let mut config = Config::default();
        let steps =
            [("0E141B", 0x0E141B), ("112233", 0x112233), ("black", 0x112233), ("blue", 0x112233)];
        // The last is one too many.
        for (color, wanted) in steps.into_iter().chain([("red", 0x0E141B), ("x", 0x0E141B)]) {
            config.parse(color, &format!("[colors]\nbackground = {color}\n"));
            assert_eq!(Palette::new(&config).background, wanted, "{color}");
        }
    }

    #[test]
    fn colors() {
        let mut config = Config::default();
        config.parse(
            "a",
            "[colors]\naccent = 102030\ndim = 0000FF\ntrack = dim 50%\nbar = warm\n\
             warm = accent 50%\nline = track 50%\na = b\nb = a\n",
        );
        config.parse("b", "[colors]\naccent = yellow\nfacade = 010203\nwarm = 0A0B0C 101%\n");
        let palette = Palette::new(&config);
        let tint = |rgb, opacity| Some(Tint { rgb, opacity });
        // "a", "b", "accent" and "warm", but not what refers to them.
        assert_eq!(config.errors(), 4);
        for (text, wanted) in [
            ("accent", tint(0x102030, 1.0)),
            ("track", tint(0x0000FF, 0.5)),
            ("line 50%", tint(0x0000FF, 0.125)),
            ("bar", tint(0x102030, 0.5)),
            ("facade", tint(0x010203, 1.0)),
            ("AABBCC", tint(0xAABBCC, 1.0)),
            ("AABBCC 0%", tint(0xAABBCC, 0.0)),
            ("nothing", None),
            ("dim x%", None),
            ("", None),
        ] {
            assert_eq!(palette.find(text), wanted, "{text}");
        }
    }

    /// Without a value, a color is the one of the file before.
    #[test]
    fn empty_colors() {
        let mut config = Config::default();
        config.parse("a", "[colors]\naccent = 102030\nbar = accent\ntitle = 0000FF\n");
        config.parse("b", "[colors]\naccent =\ntitle =\n");
        let palette = Palette::new(&config);
        assert_eq!((palette.bar.rgb, palette.title.rgb), (0x102030, 0x0000FF));
        assert_eq!(palette.find("accent").unwrap().rgb, 0x102030);
        assert_eq!(config.errors(), 0);
    }

    /// A wrong size leaves the usual one.
    #[test]
    fn measures() {
        let mut config = Config::default();
        config
            .load(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/default.ini"))
            .unwrap();
        config.parse("a", "[layout]\ntext = 20.5\nbig = huge\nmax_columns = 99\nround_bars = no\n");
        let m = Measures::new(&config);
        assert_eq!((m.text, m.big, m.max_columns, m.round_bars), (20.5, 40.0, 3, false));
        assert_eq!(config.errors(), 2);
    }
}
