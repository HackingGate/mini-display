//! Icons from fonts and SVG files. In a text, an icon is one character from a
//! range that Unicode leaves to programs, given out when it is first used.
use crate::config::Config;
use crate::files::{self, Dirs};
use skrifa::{DrawMemory, Font, GlyphId, PathSink, ScalerFont};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tiny_skia::{FillRule, PathBuilder, Transform};
use usvg::{ImageHrefResolver, Node, Options, Tree};

/// The first character of the last private range of Unicode.
const FIRST: u32 = 0x10_0000;
/// The most icons, and the most names without one, to remember: they can come
/// from commands, without end.
const MOST: usize = 2000;
/// How many names in `[icons]` can stand for each other.
const DEEPEST: usize = 8;
/// No icon needs more bytes.
const LARGEST_SVG: u64 = 1 << 20;
/// How far below the baseline an SVG icon starts, as a part of its height. Icon
/// fonts do about the same.
const DESCENT: f32 = 0.125;

/// From empty to full.
pub const BATTERY: [&str; 5] =
    ["battery-empty", "battery-1", "battery-2", "battery-3", "battery-full"];
pub const CHARGE: &str = "charge";
/// The same sign, with as much room as a battery.
pub const CHARGING: &str = "battery-charge";
/// From weak to strong.
const WIFI: [&str; 4] = ["net-wifi-1", "net-wifi-2", "net-wifi-3", "net-wifi-4"];

/// The name of the icon for a signal of Wi-Fi with so many dBm: the weakest is below -80,
/// the strongest from -60 on.
pub fn wifi(dbm: i8) -> &'static str {
    WIFI[(i32::from(dbm).div_euclid(10) + 9).clamp(0, 3) as usize]
}

/// The name of the icon of a battery that is so full, or charges.
pub fn battery_level(percent: f64, charging: bool) -> &'static str {
    let level = (percent.clamp(0.0, 100.0) as usize + 12) / 25;
    if charging { CHARGING } else { BATTERY[level] }
}

/// The name of the icon of a battery with its percentage in it.
pub fn numbered(percent: f64, charging: bool) -> String {
    let kind = if charging { CHARGE } else { "battery" };
    format!("{kind}:{}", percent.clamp(0.0, 100.0).round())
}

/// The shape of an icon for text that is 1 high, from where the baseline starts.
/// Like everything on the screen, it counts y downwards.
#[derive(Debug, Default)]
pub struct Icon {
    pub width: f32,
    pub parts: Vec<(tiny_skia::Path, FillRule)>,
}

#[derive(Default)]
struct Found {
    names: HashMap<String, char>,
    unknown: HashSet<String>,
    icons: Vec<Arc<Icon>>,
}

#[derive(Default)]
pub struct Icons {
    dirs: Dirs,
    fonts: Vec<PathBuf>,
    /// For the number in a battery.
    digits: Option<PathBuf>,
    /// The `[icons]` section.
    named: BTreeMap<String, String>,
    found: Mutex<Found>,
}

/// Adds the outline of a letter to a path. Fonts count y upwards.
pub struct Pen<'a> {
    pub path: &'a mut PathBuilder,
    pub x: f32,
    pub y: f32,
}

impl PathSink for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(self.x + x, self.y - y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(self.x + x, self.y - y);
    }
    fn quad_to(&mut self, ax: f32, ay: f32, x: f32, y: f32) {
        self.path.quad_to(self.x + ax, self.y - ay, self.x + x, self.y - y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (left, base) = (self.x, self.y);
        self.path.cubic_to(left + ax, base - ay, left + bx, base - by, left + x, base - y);
    }
    fn close(&mut self) {
        self.path.close();
    }
}

/// The character that "U+F1EB" names.
fn code_point(text: &str) -> Option<char> {
    char::from_u32(u32::from_str_radix(text.strip_prefix("U+")?, 16).ok()?)
}

/// The glyphs that the font itself gives a name.
fn real_names(font: &Font) -> impl Iterator<Item = (GlyphId, String)> + '_ {
    let real = font.glyph_names().filter(|(id, name)| id.to_u32() > 0 && !name.is_synthesized());
    real.map(|(id, name)| (id, name.as_str().to_owned()))
}

/// An icon of a font, by its character or by the name that the font gives it.
fn from_font(data: Vec<u8>, name: &str) -> Option<Icon> {
    let font = Font::new(data, 0).filter(|f| f.units_per_em() > 0)?;
    let id: GlyphId = match code_point(name) {
        Some(c) => font.charmap().map_unicode(c)?,
        None => real_names(&font).find(|(_, n)| n == name)?.0,
    };
    let units = f32::from(font.units_per_em());
    let scaler = ScalerFont::unhinted(font, None);
    let width = scaler.linear_glyph_metrics().h_advance(id) / units;
    let mut path = PathBuilder::new();
    let mut pen = Pen { path: &mut path, x: 0.0, y: 0.0 };
    scaler.outline(id)?.draw(DrawMemory::Scratch, &mut pen).ok()?;
    let path = path.finish()?.transform(Transform::from_scale(1.0 / units, 1.0 / units))?;
    Some(Icon { width, parts: vec![(path, FillRule::Winding)] })
}

/// A rectangle with round corners.
fn rounded(to: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    // A curve with this much bend is close enough to a part of a circle.
    let k = r * 0.4477;
    let (right, bottom) = (x + w, y + h);
    to.move_to(x + r, y);
    to.line_to(right - r, y);
    to.cubic_to(right - k, y, right, y + k, right, y + r);
    to.line_to(right, bottom - r);
    to.cubic_to(right, bottom - k, right - k, bottom, right - r, bottom);
    to.line_to(x + r, bottom);
    to.cubic_to(x + k, bottom, x, bottom - k, x, bottom - r);
    to.line_to(x, y + r);
    to.cubic_to(x, y + k, x + k, y, x + r, y);
    to.close();
}

/// A battery out of which a number is cut, and the sign after it if it is `charging`. It
/// is a little higher than the digits of the text around it, and always has the same width:
/// with room for two digits and the sign, or for a full battery, which goes without the sign.
fn battery(font: &Font, number: &str, sign: Option<Icon>, charging: bool) -> Option<Icon> {
    const DIGITS: f32 = 0.8;
    const SIGN: f32 = 0.5;
    /// Between the number and the sign, which would look like one shape.
    const SPACE: f32 = 0.075;
    const HEIGHT: f32 = 0.9;
    const ROOM: f32 = 0.16;
    let scale = DIGITS / f32::from(font.units_per_em());
    let scaler = ScalerFont::unhinted(font.clone(), None);
    let glyph = |c| {
        let id = font.charmap().map_unicode(c)?;
        Some((id, scaler.linear_glyph_metrics().h_advance(id) * scale))
    };
    let width = |text: &str| text.chars().map(|c| Some(glyph(c)?.1)).sum::<Option<f32>>();
    let zero = |to: &mut PathBuilder| {
        let mut pen = Pen { path: to, x: 0.0, y: 0.0 };
        scaler.outline(glyph('0')?.0)?.draw(DrawMemory::Scratch, &mut pen).ok()
    };
    let mut digit = PathBuilder::new();
    zero(&mut digit)?;
    let high = -digit.finish()?.bounds().top() * scale;
    // The middle of the digits around it.
    let middle = -high / DIGITS / 2.0;
    let digits = width(number)?;
    let after = sign.as_ref().map_or(0.0, |sign| SPACE + sign.width * SIGN);
    // Two of the widest digit: in many fonts they differ.
    let widest = ('0'..='9').map(|c| Some(glyph(c)?.1)).try_fold(0.0, |most, w| Some(w?.max(most)));
    let two = 2.0 * widest?;
    let inner = (two + after).max(width("100")?);
    let body = inner + 2.0 * ROOM;
    let sign = sign.filter(|_| charging && number != "100");
    // The digits have the room before the sign, or all of it.
    let (start, room) =
        if sign.is_some() { (ROOM + (inner - two - after) / 2.0, two) } else { (ROOM, inner) };
    let mut shape = PathBuilder::new();
    rounded(&mut shape, 0.0, middle - HEIGHT / 2.0, body, HEIGHT, HEIGHT / 4.0);
    let mut x = start + (room - digits) / 2.0;
    for c in number.chars() {
        let (id, advance) = glyph(c)?;
        let mut outline = PathBuilder::new();
        let mut pen = Pen { path: &mut outline, x: 0.0, y: 0.0 };
        scaler.outline(id)?.draw(DrawMemory::Scratch, &mut pen).ok()?;
        let place = Transform::from_scale(scale, scale).post_translate(x, middle + high / 2.0);
        shape.push_path(&outline.finish()?.transform(place)?);
        x += advance;
    }
    for (path, _) in sign.iter().flat_map(|sign| &sign.parts) {
        let bounds = path.bounds();
        let down = middle - (bounds.top() + bounds.bottom()) / 2.0 * SIGN;
        let place = Transform::from_scale(SIGN, SIGN).post_translate(start + room + SPACE, down);
        shape.push_path(&path.clone().transform(place)?);
    }
    let mut end = PathBuilder::new();
    let high = HEIGHT / 3.0;
    rounded(&mut end, body + 0.04, middle - high / 2.0, 0.08, high, 0.03);
    let parts = vec![(shape.finish()?, FillRule::EvenOdd), (end.finish()?, FillRule::Winding)];
    Some(Icon { width: body + 0.12, parts })
}

/// The shapes of an SVG image, whatever colors they have.
pub fn from_svg(data: &[u8]) -> Option<Icon> {
    // An icon has no reason to read other files.
    let nothing = ImageHrefResolver {
        resolve_data: Box::new(|_, _, _| None),
        resolve_string: Box::new(|_, _| None),
    };
    let options = Options { image_href_resolver: nothing, ..Options::default() };
    let tree = Tree::from_data(data, &options).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let place = Transform::from_scale(1.0 / h, 1.0 / h).post_translate(0.0, DESCENT - 1.0);
    let mut parts = Vec::new();
    add_shapes(tree.root(), place, &mut parts);
    (!parts.is_empty()).then_some(Icon { width: w / h, parts })
}

fn add_shapes(group: &usvg::Group, place: Transform, to: &mut Vec<(tiny_skia::Path, FillRule)>) {
    for node in group.children() {
        match node {
            Node::Group(group) => add_shapes(group, place, to),
            Node::Path(path) if path.is_visible() => {
                let place = path.abs_transform().post_concat(place);
                let mut add = |shape: tiny_skia::Path, rule| {
                    to.extend(shape.transform(place).map(|shape| (shape, rule)));
                };
                if let Some(fill) = path.fill() {
                    let rule = match fill.rule() {
                        usvg::FillRule::NonZero => FillRule::Winding,
                        usvg::FillRule::EvenOdd => FillRule::EvenOdd,
                    };
                    add(path.data().clone(), rule);
                }
                // Curves need to be right at the size of the screen.
                let outline =
                    path.stroke().and_then(|s| path.data().stroke(&s.to_tiny_skia(), 8.0));
                if let Some(outline) = outline {
                    add(outline, FillRule::Winding);
                }
            }
            Node::Path(_) | Node::Image(_) | Node::Text(_) => {}
        }
    }
}

fn read_svg(path: &Path) -> Option<Icon> {
    let icon = files::read(path, LARGEST_SVG).ok().and_then(|data| from_svg(&data));
    if icon.is_none() {
        warning!("cannot use the icon {}", path.display());
    }
    icon
}

impl Icons {
    pub fn new(config: &Config, dirs: &Dirs) -> Icons {
        let find = |name: &str| {
            let font = dirs.find("fonts", name);
            if font.is_none() {
                config.wrong_key("ui", "icon_fonts", format_args!("there is no {name}"));
            }
            font
        };
        let fonts = config.list("ui", "icon_fonts").into_iter().filter_map(find).collect();
        let named = config.pairs("icons").into_iter();
        let named = named.map(|(name, icon)| (name.to_owned(), icon.to_owned())).collect();
        let digits = config.required("ui", "font_bold").and_then(|name| dirs.find("fonts", name));
        Icons { dirs: dirs.clone(), fonts, digits, named, found: Mutex::default() }
    }

    fn found(&self) -> MutexGuard<'_, Found> {
        self.found.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The character that stands for the icon.
    pub fn find(&self, name: &str) -> Option<char> {
        let mut found = self.found();
        if let Some(known) = found.names.get(name) {
            return Some(*known);
        }
        if found.icons.len() >= MOST || found.unknown.contains(name) {
            return None;
        }
        let Some(icon) = self.load(name) else {
            // Names that change all the time do not keep others from being found.
            if found.unknown.len() >= MOST {
                found.unknown.clear();
            }
            found.unknown.insert(name.to_owned());
            return None;
        };
        let c = char::from_u32(FIRST + found.icons.len() as u32)?;
        found.icons.push(Arc::new(icon));
        found.names.insert(name.to_owned(), c);
        Some(c)
    }

    /// The icon that a character from `find` stands for.
    pub fn icon(&self, c: char) -> Option<Arc<Icon>> {
        let i = u32::from(c).checked_sub(FIRST)?;
        self.found().icons.get(i as usize).cloned()
    }

    /// The icon with a name from `numbered`.
    fn load_battery(&self, name: &str) -> Option<Icon> {
        let (kind, number) = name.split_once(':')?;
        let is_percent = number.parse::<u8>().is_ok_and(|n| n <= 100 && n.to_string() == number);
        if !is_percent || !["battery", CHARGE].contains(&kind) {
            return None;
        }
        let font = Font::new(std::fs::read(self.digits.as_ref()?).ok()?, 0);
        let sign = self.load_as(CHARGE, false);
        battery(&font.filter(|f| f.units_per_em() > 0)?, number, sign, kind == CHARGE)
    }

    fn load(&self, name: &str) -> Option<Icon> {
        let icon = self.load_as(name, true);
        if name == CHARGING { icon.or_else(|| self.load_charging()) } else { icon }
    }

    /// The sign in the middle of the room that a battery takes, so that nothing beside it
    /// moves when a charger comes or goes.
    fn load_charging(&self) -> Option<Icon> {
        let sign = self.load_as(CHARGE, true)?;
        let battery = self.load_as(BATTERY[4], true).map_or(0.0, |battery| battery.width);
        let width = battery.max(sign.width);
        let place = Transform::from_translate((width - sign.width) / 2.0, 0.0);
        let parts = sign.parts.into_iter().map(|(path, rule)| Some((path.transform(place)?, rule)));
        Some(Icon { width, parts: parts.collect::<Option<_>>()? })
    }

    /// The sign in a battery cannot be a battery with a sign again: it is not `numbered`.
    fn load_as(&self, name: &str, numbered: bool) -> Option<Icon> {
        // A name can come from a command; only the configuration names paths.
        let file = |name: &str| {
            if name.contains('/') {
                return None;
            }
            read_svg(&self.dirs.find("icons", &format!("{name}.svg"))?)
        };
        // A name can stand for another one, but not in circles.
        let mut name = name;
        for _ in 0..DEEPEST {
            let battery = if numbered { self.load_battery(name) } else { None };
            if let Some(icon) = battery.or_else(|| file(name)) {
                return Some(icon);
            }
            match self.named.get(name) {
                Some(svg) if svg.ends_with(".svg") => {
                    return read_svg(&self.dirs.find("icons", svg)?);
                }
                Some(other) => name = other,
                None => break,
            }
        }
        let mut fonts = self.fonts.iter().filter_map(|path| std::fs::read(path).ok());
        fonts.find_map(|data| from_font(data, name))
    }

    /// The names in `[icons]` and those of files and fonts, for a list.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.named.keys().cloned().collect();
        for file in self.dirs.list("icons") {
            names.extend(file.strip_suffix(".svg").map(str::to_owned));
        }
        for data in self.fonts.iter().filter_map(|path| std::fs::read(path).ok()) {
            let Some(font) = Font::new(data, 0) else { continue };
            names.extend(real_names(&font).map(|(_, name)| name));
        }
        names.sort_unstable();
        names.dedup();
        names
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn data() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("data")
    }

    /// Those that are installed.
    pub fn icons() -> Icons {
        let mut config = Config::default();
        config.load(&data().join("default.ini")).unwrap();
        Icons::new(&config, &Dirs::new([data()]))
    }

    #[test]
    fn every_named_icon_exists() {
        let icons = icons();
        assert!(icons.named.len() > 20);
        for name in icons.named.keys().map(String::as_str).chain(BATTERY).chain([CHARGE, CHARGING])
        {
            let c = icons.find(name).unwrap_or_else(|| panic!("{name}"));
            let icon = icons.icon(c).unwrap();
            assert!(icon.width > 0.2 && icon.width < 2.0, "{name}");
        }
        assert_eq!(icons.find("nope"), None);
        assert_eq!(icons.find("wifi"), icons.find("wifi"));
        assert!(icons.icon('a').is_none() && icons.icon('\u{10FFFD}').is_none());
    }

    #[test]
    fn puts_the_number_in_the_battery() {
        let icons = icons();
        let icon = |name: &str| icons.find(name).and_then(|c| icons.icon(c));
        let width = |name| icon(name).unwrap().width;
        assert_eq!(numbered(94.6, false), "battery:95");
        assert_eq!(
            (numbered(150.0, true), numbered(-1.0, true)),
            ("charge:100".into(), "charge:0".into())
        );
        // It has a sign while it charges, except when it is full.
        let shape = |name: &str| icon(name).unwrap().parts[0].0.clone();
        for percent in 0..=100 {
            let [with, without] = ["charge", "battery"].map(|k| shape(&format!("{k}:{percent}")));
            assert_eq!(with.len() > without.len(), percent < 100, "{percent}");
        }
        for percent in 0..=100 {
            for charging in [false, true] {
                let icon = icon(&numbered(f64::from(percent), charging)).unwrap();
                let body = icon.parts[0].0.bounds();
                assert!(body.left() == 0.0 && body.right() < icon.width, "{percent}");
                assert!(body.top() > -1.0 && body.bottom() < 0.2, "{percent}");
                // Nothing beside it moves, whatever it shows.
                assert_eq!(icon.width, width("battery:55"), "{percent} {charging}");
            }
        }
        for name in ["battery:101", "battery:-1", "battery:05", "battery:", "wifi:5"] {
            assert!(icon(name).is_none(), "{name}");
        }
    }

    #[test]
    fn finds_glyphs_by_name() {
        let mut config = Config::default();
        config.load(&data().join("default.ini")).unwrap();
        // The font for icons has no names in it; that for text does.
        config.set("ui", "icon_fonts", "icons.ttf, BarlowSemiCondensed-Medium.ttf, gone.ttf");
        config.set("icons", "and", "ampersand");
        let icons = Icons::new(&config, &Dirs::new([data()]));
        assert_eq!(config.errors(), 1);
        for name in ["ampersand", "and", "U+0026", "U+F1EB", "wifi"] {
            assert!(icons.find(name).is_some(), "{name}");
        }
        for name in ["U+110000", "U+", ".notdef", "gid5"] {
            assert!(icons.find(name).is_none(), "{name}");
        }
        let names = icons.names();
        assert!(["wifi", "and", "ampersand"].iter().all(|n| names.iter().any(|name| name == n)));
        assert!(!names.iter().any(|name| name.starts_with("gid")));
    }

    #[test]
    fn reads_svg() {
        let svg = |inside: &str| {
            let head = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 48 24\"";
            from_svg(format!("{head} fill=\"none\">{inside}</svg>").as_bytes())
        };
        let filled = svg("<rect x=\"12\" width=\"24\" height=\"24\" fill=\"#123456\"/>").unwrap();
        assert_eq!((filled.width, filled.parts.len()), (2.0, 1));
        let edges = filled.parts[0].0.bounds();
        assert_eq!((edges.left(), edges.right()), (0.5, 1.5));
        assert_eq!((edges.top(), edges.bottom()), (DESCENT - 1.0, DESCENT));
        // Many sets only have strokes, in the color of the text around them.
        let stroke = "<g transform=\"scale(2)\"><path d=\"M1 1h9\" stroke=\"currentColor\"/></g>";
        let line = svg(stroke).unwrap().parts[0].0.bounds();
        assert!((line.height() - 2.0 / 24.0).abs() < 1e-3, "{line:?}");
        for nothing in ["", "<image href=\"/etc/hostname\" width=\"9\" height=\"9\"/>", "<path"] {
            assert!(svg(nothing).is_none(), "{nothing}");
        }
    }

    #[test]
    fn a_charging_battery_is_as_wide_as_any() {
        let icons = icons();
        let icon = |name: &str| icons.find(name).and_then(|c| icons.icon(c)).unwrap();
        for name in BATTERY {
            assert_eq!(icon(name).width, icon(CHARGING).width, "{name}");
        }
        let (sign, charging) = (icon(CHARGE), icon(CHARGING));
        let (sign_at, at) = (sign.parts[0].0.bounds(), charging.parts[0].0.bounds());
        assert!((at.width() - sign_at.width()).abs() < 1e-3);
        let moved = (charging.width - sign.width) / 2.0;
        assert!(moved > 0.0 && (at.left() - sign_at.left() - moved).abs() < 1e-3);
    }

    #[test]
    fn follows_names() {
        let mut config = Config::default();
        config.load(&data().join("default.ini")).unwrap();
        for (name, other) in [("a", "b"), ("b", "up"), ("c", "d"), ("d", "c"), ("e", "e")] {
            config.set("icons", name, other);
        }
        config.set("icons", "half", "battery:50");
        config.set("icons", "charge", "charge:50");
        // As with other text, no font means that of the defaults.
        config.set("ui", "font_bold", "");
        let icons = Icons::new(&config, &Dirs::new([data()]));
        assert!(icons.find("a").is_some());
        assert_eq!(["c", "d", "e"].map(|name| icons.find(name)), [None; 3]);
        assert!(icons.find("half").is_some() && icons.find("battery:50").is_some());
        // The sign in this one would be itself.
        icons.find("charge");
        // Whatever a command prints, other icons are still found.
        for i in 0..=MOST {
            icons.find(&format!("reading {i}"));
        }
        assert!(icons.find("wifi").is_some() && icons.found().unknown.len() <= MOST);
    }

    /// Files of the user come first, and a name cannot lead out of the directory.
    #[test]
    fn files_replace_icons() {
        let dir = std::env::temp_dir().join(format!("mini-display-icons-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("icons")).unwrap();
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 30 10\">\
            <path d=\"M0 0h30v10z\"/></svg>";
        std::fs::write(dir.join("icons/wifi.svg"), svg).unwrap();
        std::fs::write(dir.join("outside.svg"), svg).unwrap();
        let mut config = Config::default();
        config.load(&data().join("default.ini")).unwrap();
        let outside = dir.join("outside.svg");
        config.set("icons", "absolute", outside.to_str().unwrap());
        config.set("icons", "other", "wifi");
        config.set("icons", "gone", "gone.svg");
        let icons = Icons::new(&config, &Dirs::new([dir.clone(), data()]));
        let width = |name| icons.find(name).and_then(|c| icons.icon(c)).map(|i| i.width);
        assert_eq!(["wifi", "absolute", "other"].map(width), [Some(3.0); 3]);
        assert_eq!(["../outside", "gone"].map(width), [None; 2]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
