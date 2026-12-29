//! Lines of text: choosing a font for each letter, shaping, wrapping, drawing.
use crate::config::Config;
use crate::files::Dirs;
use crate::icons::{Icon, Icons, Pen};
use crate::process;
use harfrust::{Buffer, Direction, Feature, ShapeOptions, ShaperFont};
use skrifa::{DrawMemory, Font, GlyphId, ScalerFont};
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::PathBuf;
use std::process::Command;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use tiny_skia::{FillRule, Mask, PathBuilder, Rect, Transform};
use unicode_linebreak::{BreakClass, break_property, linebreaks};

/// HarfRust counts in whole numbers, so this many make a pixel.
const UNITS: f32 = 64.0;
/// Shaped texts to remember; a page has far fewer.
const REMEMBERED: usize = 256;
/// Letters that a shortened text can have beyond those that seem to fit: next to other
/// letters, some are narrower.
const SPARE: usize = 2;
/// How often to look for a font, and for how long.
const SEARCHES: u32 = 8;
const SEARCH_TIME: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Style {
    Small,
    Body,
    Big,
    Title,
}

/// Where a letter comes from.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Source {
    Main,
    /// One of the fonts for what the main font lacks.
    Fallback(usize),
    /// The number of the glyph is the character that `Icons` gave out.
    Icon,
}

#[derive(Clone, PartialEq, Debug)]
struct Glyph {
    source: Source,
    id: GlyphId,
    x: f32,
    y: f32,
    /// The byte of the text that it starts at, and how far it moves the pen.
    at: usize,
    advance: f32,
}

/// One line of text, ready to be drawn.
#[derive(Debug)]
pub struct Line {
    pub style: Style,
    step: usize,
    glyphs: Vec<Glyph>,
    pub width: i32,
    ink: OnceCell<Option<Ink>>,
}

impl PartialEq for Line {
    fn eq(&self, other: &Line) -> bool {
        (self.style, self.step, self.width, &self.glyphs)
            == (other.style, other.step, other.width, &other.glyphs)
    }
}

/// How much of each pixel the letters of a line cover.
#[derive(Debug)]
pub struct Ink {
    /// Of the left upper corner, from where the line starts on its baseline.
    pub x: i32,
    pub y: i32,
    pub width: usize,
    pub coverage: Vec<u8>,
}

struct Size {
    font: Font,
    px: f32,
    line: i32,
    below: i32,
}

/// A font for what the others lack. Those for Chinese or Japanese are large and
/// rarely needed, so it is in memory only while text is shaped or drawn.
struct Fallback {
    path: PathBuf,
    /// Of the font in a TTC file.
    index: u32,
    /// Ranges of the characters it has, in order.
    covers: Vec<(u32, u32)>,
    loaded: RefCell<Option<Font>>,
}

/// The pixel sizes of the styles.
pub struct Sizes {
    pub small: i32,
    pub body: i32,
    pub big: i32,
    pub title: i32,
}

pub struct Fonts {
    regular: Font,
    bold: Font,
    icons: Arc<Icons>,
    fallbacks: RefCell<Vec<Fallback>>,
    /// None when only the configured fonts may be used.
    search: Option<RefCell<Search>>,
    /// The sizes that a page can have, from the smallest on.
    sizes: OnceCell<Vec<[Size; 4]>>,
    /// Which of them is in use, and which is that of the header.
    step: Cell<usize>,
    usual: Cell<usize>,
    lines: RefCell<HashMap<(usize, Style, String), Rc<Line>>>,
}

fn read(dirs: &Dirs, name: &str) -> io::Result<Font> {
    let path = dirs.find("fonts", name).ok_or(io::ErrorKind::NotFound)?;
    open(fs::read(path)?, 0).ok_or(io::ErrorKind::InvalidData.into())
}

/// The fonts that `[ui]` names, the bold one last. Where one cannot be used, that of
/// a file before it counts, down to the defaults: a wrong name does not keep the
/// display dark. The configuration keeps only what is in use.
pub fn main_fonts(config: &mut Config, dirs: &Dirs) -> io::Result<[Font; 2]> {
    let mut main = |key| {
        let mut last = format!("[ui] {key} is not set");
        while let Some(name) = config.required("ui", key).map(str::to_owned) {
            match read(dirs, &name) {
                Ok(font) => return Ok(font),
                Err(e) => {
                    config.wrong_value("ui", key, &name, format_args!("cannot use this font: {e}"));
                    config.drop_value("ui", key, &name);
                    last = format!("cannot use the font {name}: {e}");
                }
            }
        }
        Err(io::Error::other(last))
    };
    // Both, so that the configuration is right for each even if the other has none.
    let (regular, bold) = (main("font"), main("font_bold"));
    Ok([regular?, bold?])
}

/// `index` chooses one of the fonts in a TTC file.
fn open(data: Vec<u8>, index: u32) -> Option<Font> {
    Font::new(data, index).filter(|f| f.units_per_em() > 0 && f.metrics().h_line().is_some())
}

/// Asks fontconfig for the font that suits a pattern best: its number in the
/// file, and the file.
fn ask_fontconfig(pattern: &str) -> Option<String> {
    let mut command = Command::new("fc-match");
    command.args(["-f", "%{index} %{file}", pattern]);
    String::from_utf8(process::run(&mut command, SEARCH_TIME, || false, 4096).ok()?).ok()
}

/// Finds fonts for characters that all others lack.
struct Search {
    ask: fn(&str) -> Option<String>,
    /// Chinese, Japanese and Korean share characters that they write differently.
    language: Option<String>,
    tried: HashSet<char>,
    /// How many more times to look: names of networks can have any characters.
    left: u32,
}

impl Search {
    fn new(language: Option<&str>) -> Search {
        let language = language.map(|l| l.to_ascii_lowercase().replace('_', "-"));
        Search { ask: ask_fontconfig, language, tried: HashSet::new(), left: SEARCHES }
    }

    /// The installed font that has most of the characters, if any was not looked
    /// for before.
    fn find(&mut self, letters: &[char]) -> Option<Fallback> {
        let new = letters.iter().filter(|c| self.tried.insert(**c)).count();
        if new == 0 || self.left == 0 {
            return None;
        }
        let codes: Vec<_> = letters.iter().map(|c| format!("{:x}", u32::from(*c))).collect();
        let mut pattern = format!(":scalable=true:color=false:charset={}", codes.join(" "));
        if let Some(language) = &self.language {
            pattern += &format!(":lang={language}");
        }
        let Some(found) = (self.ask)(&pattern) else {
            // It is not installed, or hangs: the screen does not wait again.
            self.left = 0;
            return None;
        };
        self.left -= 1;
        let (index, path) = found.split_once(' ')?;
        // The upper half chooses a variant of a variable font.
        let font = Fallback::load(path.into(), index.parse::<u32>().ok()? & 0xFFFF).ok()?;
        if !letters.iter().any(|c| font.has(*c)) {
            return None; // the best can still have none of them
        }
        info!("font for other characters: {path}");
        // Another font may have the rest.
        for c in letters.iter().filter(|c| !font.has(**c)) {
            self.tried.remove(c);
        }
        Some(font)
    }
}

impl Fallback {
    fn load(path: PathBuf, index: u32) -> io::Result<Fallback> {
        let font = open(fs::read(&path)?, index).ok_or(io::ErrorKind::InvalidData)?;
        let mut codes: Vec<u32> = font.charmap().unicodes().map(|(code, _)| code).collect();
        codes.sort_unstable();
        let mut covers: Vec<(u32, u32)> = Vec::new();
        for code in codes {
            match covers.last_mut() {
                Some((_, last)) if code <= last.saturating_add(1) => *last = code,
                _ => covers.push((code, code)),
            }
        }
        covers.shrink_to_fit();
        Ok(Fallback { path, index, covers, loaded: RefCell::new(None) })
    }

    fn has(&self, c: char) -> bool {
        let code = u32::from(c);
        let after = self.covers.partition_point(|(first, _)| *first <= code);
        after > 0 && code <= self.covers[after - 1].1
    }

    fn font(&self) -> Option<Font> {
        let mut loaded = self.loaded.borrow_mut();
        if loaded.is_none() {
            *loaded = fs::read(&self.path).ok().and_then(|data| open(data, self.index));
        }
        loaded.clone()
    }
}

/// Whether a character needs a picture. Some only change others.
fn is_drawn(c: char) -> bool {
    let changes_others =
        matches!(u32::from(c), 0x200B..=0x200F | 0x2060..=0x2064 | 0xFE00..=0xFE0F);
    !c.is_whitespace() && !c.is_control() && !changes_others
}

/// Icon fonts use these characters, whose meaning Unicode leaves open.
fn is_private(c: char) -> bool {
    matches!(u32::from(c), 0xE000..=0xF8FF | 0xF_0000..=0xF_FFFD)
}

/// Where a line of at most `most` bytes may end: the bytes in front of it, in
/// order.
fn breaks(text: &str, most: usize) -> Vec<usize> {
    // Not inside of "MB/s" and "N/A".
    let by_unicode = linebreaks(text).map(|(end, _)| end).take_while(|end| *end <= most);
    let by_unicode = by_unicode.filter(|end| !text[..*end].ends_with('/'));
    // Unicode keeps an IPv6 address together, and a name or date with numbers,
    // which are too wide for small panels.
    let marks = text.match_indices([':', '-']).map(|(at, mark)| (at, at + 1, mark));
    let own = marks.take_while(|(_, end, _)| *end <= most).filter(|(at, end, mark)| {
        let next = text[*end..].chars().next();
        if *mark == ":" {
            return next.is_some_and(|c| c.is_alphanumeric() || c == '/');
        }
        // Not after the sign of a number.
        next.is_some_and(char::is_numeric) && text[..*at].ends_with(char::is_alphanumeric)
    });
    by_unicode.chain(own.map(|(_, end, _)| end)).collect::<BTreeSet<_>>().into_iter().collect()
}

/// Full stops, closing marks and small letters, and what changes the letter in
/// front of it.
fn starts_no_line(c: char) -> bool {
    use BreakClass::*;
    matches!(
        break_property(c.into()),
        ClosePunctuation
            | CloseParenthesis
            | Exclamation
            | InfixSeparator
            | NonStarter
            | ConditionalJapaneseStarter
            | CombiningMark
            | ZeroWidthJoiner
    )
}

/// The end of the letters that fit by the measures of the whole text. What is in front
/// of a break is shaped again, and that seldom changes its width.
fn letters_within(whole: &Line, text: &str, width: i32) -> usize {
    let mut advance = vec![0.0; text.len()];
    for glyph in &whole.glyphs {
        if let Some(a) = advance.get_mut(glyph.at) {
            *a += glyph.advance;
        }
    }
    let (mut x, mut letters) = (0.0, 0);
    for (i, c) in text.char_indices() {
        x += advance[i];
        // A space may reach over the edge, because it is not drawn.
        if x > width as f32 && c != ' ' {
            break;
        }
        letters = i + c.len_utf8();
    }
    letters
}

impl Fonts {
    /// `sizes` still have to be set before text can be shaped. The language, such
    /// as "ja", decides between fonts that have the same characters.
    pub fn load(
        config: &Config,
        dirs: &Dirs,
        icons: Arc<Icons>,
        language: Option<&str>,
        [regular, bold]: [Font; 2],
    ) -> Fonts {
        let (mut fallbacks, mut search) = (Vec::new(), None);
        for name in config.list("ui", "font_fallback") {
            if name == "auto" {
                search = Some(RefCell::new(Search::new(language)));
                continue;
            }
            // "FILE:2" is the third font in a TTC file.
            let numbered = name.rsplit_once(':').and_then(|(f, i)| Some((f, i.parse().ok()?)));
            let (file, index) = numbered.unwrap_or((name, 0));
            let path = dirs.find("fonts", file).ok_or(io::ErrorKind::NotFound.into());
            match path.and_then(|path| Fallback::load(path, index)) {
                Ok(font) => fallbacks.push(font),
                // Text without the fallback is better than none.
                Err(e) => {
                    let wrong = format!("cannot use the font {name}: {e}");
                    config.wrong_key("ui", "font_fallback", wrong);
                }
            }
        }
        Fonts {
            regular,
            bold,
            icons,
            fallbacks: RefCell::new(fallbacks),
            search,
            sizes: OnceCell::new(),
            step: Cell::new(0),
            usual: Cell::new(0),
            lines: RefCell::default(),
        }
    }

    /// The characters of a text that no font has, after looking for one.
    pub fn missing(&self, text: &str) -> String {
        let letters: BTreeSet<char> = text.chars().filter(|c| is_drawn(*c)).collect();
        loop {
            let is_missing = |c: &char| {
                [&self.regular, &self.bold].into_iter().any(|font| self.known(font, *c).is_none())
            };
            let missing: Vec<char> = letters.iter().copied().filter(is_missing).collect();
            if missing.is_empty() || !self.search(&missing) {
                return missing.into_iter().collect();
            }
        }
    }

    /// Looks for one more font; false when there is none.
    fn search(&self, letters: &[char]) -> bool {
        let found = self.search.as_ref().and_then(|search| search.borrow_mut().find(letters));
        let any = found.is_some();
        self.fallbacks.borrow_mut().extend(found);
        any
    }

    /// `usual` is the number of the sizes to start with.
    pub fn set_sizes(&self, steps: &[Sizes], usual: usize) {
        let size = |font: &Font, px: i32| {
            let px = px as f32;
            let line = font.metrics().scaled_f32(px).h_line();
            let (up, down, gap) =
                line.map_or((px, 0.0, 0.0), |l| (l.ascender, l.descender, l.line_gap.max(0.0)));
            Size {
                font: font.clone(),
                px,
                line: ((up - down + gap) as i32).max(1),
                below: (gap - down) as i32,
            }
        };
        let sizes = steps.iter().map(|px| {
            [
                size(&self.regular, px.small),
                size(&self.regular, px.body),
                size(&self.bold, px.big),
                size(&self.bold, px.title),
            ]
        });
        let _ = self.sizes.set(sizes.collect());
        self.usual.set(usual);
        self.step.set(usual);
    }

    /// Text has the sizes of this number from now on.
    pub fn use_step(&self, step: usize) {
        self.step.set(step);
    }

    fn size(&self, step: usize, style: Style) -> &Size {
        let sizes = self.sizes.get_or_init(|| unreachable!("the sizes are set at start"));
        &sizes[step][style as usize]
    }

    /// The height with the sizes of some number, as in the header.
    pub fn height_at(&self, step: usize, style: Style) -> i32 {
        self.size(step, style).line
    }

    pub fn height(&self, style: Style) -> i32 {
        self.size(self.step.get(), style).line
    }

    /// From the baseline down to the end of the line.
    pub fn below(&self, style: Style) -> i32 {
        self.size(self.step.get(), style).below
    }

    /// How wide digits would be in bold at some size.
    pub fn bold_width(&self, text: &str, px: i32) -> i32 {
        let (mut glyphs, mut x) = (Vec::new(), 0.0);
        shape(&self.bold, Source::Main, px as f32, text, 0, (&mut x, &mut glyphs), false);
        x.ceil() as i32
    }

    /// The icon that a character stands for, and the character of `Icons` for it.
    fn icon(&self, c: char) -> Option<(char, Arc<Icon>)> {
        let own = |c| self.icons.icon(c).map(|icon| (c, icon));
        own(c).or_else(|| {
            // Typed as it is in the icon font.
            let name = is_private(c).then(|| format!("U+{:X}", u32::from(c)))?;
            own(self.icons.find(&name)?)
        })
    }

    /// Where to take a character from, among the fonts that are in use.
    fn known(&self, font: &Font, c: char) -> Option<Source> {
        if self.icons.icon(c).is_some() {
            return Some(Source::Icon);
        }
        if font.charmap().map_unicode(c).is_some() {
            return Some(Source::Main);
        }
        let fallback = self.fallbacks.borrow().iter().position(|f| f.has(c));
        fallback.map(Source::Fallback).or_else(|| self.icon(c).map(|_| Source::Icon))
    }

    fn source(&self, font: &Font, c: char) -> Source {
        let known = self.known(font, c);
        known
            .or_else(|| (is_drawn(c) && self.search(&[c])).then(|| self.known(font, c)).flatten())
            .unwrap_or(Source::Main) // its box for a missing letter
    }

    fn font(&self, source: Source, main: &Font) -> Option<Font> {
        match source {
            Source::Main => Some(main.clone()),
            Source::Fallback(i) => self.fallbacks.borrow().get(i)?.font(),
            Source::Icon => None,
        }
    }

    /// Adds the icons of a text that has nothing else, and moves the pen.
    fn place_icons(&self, px: f32, text: &str, at: usize, x: &mut f32, glyphs: &mut Vec<Glyph>) {
        for (i, c) in text.char_indices() {
            let Some((c, icon)) = self.icon(c) else { continue };
            let advance = (icon.width * px * UNITS).round() / UNITS;
            let id = GlyphId::new(u32::from(c));
            glyphs.push(Glyph { source: Source::Icon, id, x: *x, y: 0.0, at: at + i, advance });
            *x += advance;
        }
    }

    pub fn line(&self, text: &str, style: Style) -> Rc<Line> {
        if text.contains(|c: char| c.is_ascii_control()) {
            // As many bytes as before, for those who cut the text.
            return self.line(&text.replace(|c: char| c.is_ascii_control(), " "), style);
        }
        let step = self.step.get();
        let key = (step, style, text.to_owned());
        if let Some(line) = self.lines.borrow().get(&key) {
            return line.clone();
        }
        let size = self.size(step, style);
        let (mut glyphs, mut x) = (Vec::new(), 0.0);
        let mut start = 0;
        while start < text.len() {
            let mut letters = text[start..].char_indices();
            let first = letters.next().map_or(' ', |(_, c)| c);
            let source = self.source(&size.font, first);
            let end = letters.find(|(_, c)| self.source(&size.font, *c) != source);
            let end = end.map_or(text.len(), |(i, _)| start + i);
            let part = &text[start..end];
            if source == Source::Icon {
                self.place_icons(size.px, part, start, &mut x, &mut glyphs);
            } else if let Some(font) = self.font(source, &size.font) {
                // A clock in the header is as wide at any time.
                let even = style == Style::Title;
                shape(&font, source, size.px, part, start, (&mut x, &mut glyphs), even);
            }
            start = end;
        }
        let width = x.ceil() as i32;
        let line = Rc::new(Line { style, step, glyphs, width, ink: OnceCell::new() });
        let mut lines = self.lines.borrow_mut();
        if lines.len() >= REMEMBERED {
            lines.retain(|_, line| Rc::strong_count(line) > 1); // those shown
        }
        lines.insert(key, line.clone());
        line
    }

    /// The letters of some of the bytes of a line, where they are in the whole.
    pub fn part(line: &Line, bytes: Range<usize>) -> Rc<Line> {
        let glyphs = line.glyphs.iter().filter(|g| bytes.contains(&g.at)).cloned().collect();
        let Line { style, step, width, .. } = *line;
        Rc::new(Line { style, step, glyphs, width, ink: OnceCell::new() })
    }

    pub fn width(&self, text: &str, style: Style) -> i32 {
        self.line(text, style).width
    }

    /// The text, or as much of it as fits with dots after it.
    pub fn elide(&self, text: &str, style: Style, width: i32) -> Rc<Line> {
        let whole = self.line(text, style);
        if whole.width <= width {
            return whole;
        }
        // Only a few are shaped, not each one that is shorter than the whole.
        let room = width - self.width("…", style);
        let mut most = letters_within(&whole, text, room);
        most += text[most..].chars().take(SPARE).map(char::len_utf8).sum::<usize>();
        let ends = text[..most].char_indices().map(|(i, _)| i).rev();
        let short = ends.map(|end| self.line(&format!("{}…", text[..end].trim_end()), style));
        let mut last = whole;
        for line in short {
            last = line;
            if last.width <= width {
                break;
            }
        }
        last
    }

    /// Lines no wider than `width`, broken between words where possible.
    pub fn wrap(&self, text: &str, style: Style, width: i32) -> Vec<Rc<Line>> {
        text.split('\n').flat_map(|part| self.wrap_part(part, style, width)).collect()
    }

    fn wrap_part(&self, text: &str, style: Style, width: i32) -> Vec<Rc<Line>> {
        let whole = self.line(text, style);
        if whole.width <= width {
            return vec![whole];
        }
        let mut lines = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let end = self.fitting(rest, style, width);
            lines.push(self.line(rest[..end].trim_end(), style));
            rest = rest[end..].trim_start_matches(' ');
        }
        lines
    }

    /// How many bytes of the text the first line takes.
    fn fitting(&self, text: &str, style: Style, width: i32) -> usize {
        let whole = self.line(text, style);
        if whole.width <= width {
            return text.len();
        }
        let letters = letters_within(&whole, text, width);
        let fits = |end: usize| self.width(text[..end].trim_end(), style) <= width;
        let words = breaks(text, letters).into_iter().rev();
        // A word that is too wide is broken anywhere, but seldom before its
        // full stop.
        let anywhere = |allowed: fn(char) -> bool| {
            let ends = text[..letters].char_indices().rev().map(|(i, _)| i);
            let ends = std::iter::once(letters).chain(ends).filter(|end| *end > 0);
            ends.filter(move |end| text[*end..].chars().next().is_none_or(allowed))
        };
        let anywhere = anywhere(|c| !starts_no_line(c)).chain(anywhere(|_| true));
        let first = text.chars().next().map_or(1, char::len_utf8);
        words.chain(anywhere).find(|end| fits(*end)).unwrap_or(first)
    }

    /// The pixels of a line, which are worked out once; none if it is blank.
    pub fn ink<'a>(&self, line: &'a Line) -> Option<&'a Ink> {
        let draw = || {
            let shapes = self.outlines(line);
            let bounds = shapes.iter().map(|(path, _)| path.bounds());
            let edges = bounds.reduce(|a, b| around(&a, &b))?;
            let (x, y) = (edges.left().floor(), edges.top().floor());
            let (w, h) = ((edges.right() - x).ceil() as u32, (edges.bottom() - y).ceil() as u32);
            let mut mask = Mask::new(w, h)?;
            let place = Transform::from_translate(-x, -y);
            for (path, rule) in &shapes {
                mask.fill_path(path, *rule, true, place);
            }
            Some(Ink { x: x as i32, y: y as i32, width: w as usize, coverage: mask.take() })
        };
        line.ink.get_or_init(draw).as_ref()
    }

    /// The outlines of a line that starts at 0, 0 on its baseline.
    fn outlines(&self, line: &Line) -> Vec<(tiny_skia::Path, FillRule)> {
        let (mut letters, mut shapes) = (PathBuilder::new(), Vec::new());
        let size = self.size(line.step, line.style);
        for run in line.glyphs.chunk_by(|a, b| a.source == b.source) {
            let Some(first) = run.first() else { continue };
            if first.source == Source::Icon {
                let icons = run
                    .iter()
                    .filter_map(|g| Some((g, self.icon(g.id.to_u32().try_into().ok()?)?.1)));
                shapes.extend(icons.flat_map(|(glyph, icon)| on_grid(&icon, size.px, glyph.x)));
                continue;
            }
            let Some(font) = self.font(first.source, &size.font) else { continue };
            let scaler = ScalerFont::unhinted(font, Some(size.px));
            for glyph in run {
                let mut pen = Pen { path: &mut letters, x: glyph.x, y: -glyph.y };
                if let Some(outline) = scaler.outline(glyph.id) {
                    // A letter that cannot be read stays empty.
                    let _ = outline.draw(DrawMemory::Scratch, &mut pen);
                }
            }
        }
        shapes.extend(letters.finish().map(|path| (path, FillRule::Winding)));
        shapes
    }

    /// Text is done for now: gives the memory of a large font back.
    pub fn rest(&self) {
        for fallback in self.fallbacks.borrow().iter() {
            fallback.loaded.borrow_mut().take();
        }
    }
}

fn around(a: &Rect, b: &Rect) -> Rect {
    let (left, top) = (a.left().min(b.left()), a.top().min(b.top()));
    Rect::from_ltrb(left, top, a.right().max(b.right()), a.bottom().max(b.bottom())).unwrap_or(*a)
}

/// The shapes of an icon at `x` on the baseline. They are moved by less than a
/// pixel, so that the straight left and lower edges are sharp.
fn on_grid(icon: &Icon, px: f32, x: f32) -> Vec<(tiny_skia::Path, FillRule)> {
    let place = |to: Transform| {
        let parts = icon.parts.iter();
        parts.filter_map(move |(path, rule)| Some((path.clone().transform(to)?, *rule)))
    };
    let to = Transform::from_scale(px, px).post_translate(x, 0.0);
    let Some(edges) = place(to).map(|(path, _)| path.bounds()).reduce(|a, b| around(&a, &b)) else {
        return Vec::new();
    };
    let shift = |edge: f32| edge.round() - edge;
    place(to.post_translate(shift(edges.left()), shift(edges.bottom()))).collect()
}

/// Adds the glyphs of text that is all in one font, and moves the pen.
fn shape(
    font: &Font,
    source: Source,
    px: f32,
    text: &str,
    at: usize,
    (x, glyphs): (&mut f32, &mut Vec<Glyph>),
    even_digits: bool,
) {
    let mut buffer = Buffer::new();
    buffer.push_str(text);
    buffer.guess_segment_properties();
    if !matches!(buffer.direction(), Direction::RightToLeft) {
        buffer.set_direction(Direction::LeftToRight);
    }
    let shaper = ShaperFont::new(font).with_scale((px * UNITS) as i32);
    // Fonts without digits of one width keep their own.
    let even: Vec<Feature> = "tnum".parse().into_iter().filter(|_| even_digits).collect();
    if harfrust::shape(&shaper, &mut buffer, ShapeOptions::new().features(&even)).is_err() {
        return;
    }
    for (info, place) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
        let pixels = |units: i32| units as f32 / UNITS;
        let advance = pixels(place.x_advance);
        glyphs.push(Glyph {
            source,
            id: GlyphId::new(info.glyph_id),
            x: *x + pixels(place.x_offset),
            y: pixels(place.y_offset),
            at: at + info.cluster as usize,
            advance,
        });
        *x += advance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::tests::icons;
    use std::path::Path;

    fn load(fallback: &str) -> io::Result<Fonts> {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        let mut config = Config::default();
        config.load(&data.join("default.ini")).unwrap();
        config.set("ui", "font_fallback", fallback);
        let dirs = Dirs::new([data]);
        let main = main_fonts(&mut config, &dirs)?;
        let fonts = Fonts::load(&config, &dirs, Arc::new(icons()), Some("ja"), main);
        fonts.set_sizes(&[Sizes { small: 15, body: 18, big: 40, title: 19 }], 0);
        Ok(fonts)
    }

    fn fonts() -> Fonts {
        load("").unwrap()
    }

    #[test]
    fn kerns() {
        let f = fonts();
        let apart = f.width("A", Style::Big) + f.width("V", Style::Big);
        assert!(f.width("AV", Style::Big) < apart - 1);
    }

    #[test]
    fn wraps() {
        let f = fonts();
        let text = "one two three-four 2001:db8:1234:5678:9abc:def0:1234:5678 \
                    averyveryverylongwordwithoutanyplacetobreakit 日本語の文章 end";
        for width in [1, 20, 60, 100, 500] {
            let lines = f.wrap(text, Style::Body, width);
            assert!(lines.iter().all(|l| l.width <= width || l.glyphs.len() == 1), "{width}");
            assert_eq!(lines.len() == 1, f.width(text, Style::Body) <= width);
        }
        assert_eq!(f.wrap("one two", Style::Body, f.width("one", Style::Body)).len(), 2);
        assert_eq!(f.wrap("", Style::Body, 10).len(), 1);
    }

    #[test]
    fn breaks_where_languages_allow() {
        let parts = |text: &str| {
            let mut start = 0;
            let mut part = |end| text[std::mem::replace(&mut start, end)..end].to_owned();
            breaks(text, text.len()).into_iter().map(&mut part).collect::<Vec<_>>().join("|")
        };
        assert_eq!(parts("日本「テ」です。次、ショ"), "日|本|「テ」|で|す。|次、|ショ");
        assert_eq!(parts("한국 wide-screen N/A 5 MB/s"), "한|국 |wide-|screen |N/A |5 |MB/s");
        assert_eq!(parts("2001:db8::1 at: x"), "2001:|db8::|1 |at: |x");
        assert_eq!(parts("2026-12-27 node-01 is -5"), "2026-|12-|27 |node-|01 |is |-5");
        assert_eq!(parts("at:/dev/sda état:éteint"), "at:|/dev/sda |état:|éteint");
    }

    /// Not at the edge of any width that has room for two letters.
    #[test]
    fn no_line_starts_with_a_full_stop() {
        let f = fonts();
        let text = "日本。語の、文章。です。";
        let number = "192.168.100.200。";
        let end = f.fitting(number, Style::Body, f.width("192.168.100.200", Style::Body));
        assert_eq!(&number[end..], "0。");
        let letter = f.width("日", Style::Body).max(f.width("。", Style::Body));
        for width in 2 * letter..12 * letter {
            let mut rest = text;
            while !rest.is_empty() {
                assert!(!rest.starts_with(['。', '、']), "{width}: {rest}");
                rest = &rest[f.fitting(rest, Style::Body, width)..];
            }
        }
    }

    #[test]
    fn elides() {
        let f = fonts();
        let whole = f.width("A long title", Style::Title);
        assert_eq!(f.elide("A long title", Style::Title, whole).width, whole);
        let short = f.elide("A long title", Style::Title, whole - 5);
        assert!(short.width <= whole - 5 && short.width > whole / 2);
        f.elide("A long title", Style::Title, 0);
    }

    /// The most letters that fit are found, without trying all.
    #[test]
    fn elides_as_little_as_it_can() {
        let f = fonts();
        for text in ["AVAVAV To. Ty, W. fi ffl", "a  b   c    d", "été à Zürich", "iiiiiWWWWW"]
        {
            let whole = f.width(text, Style::Title);
            let ends: Vec<_> = text.char_indices().map(|(i, _)| i).rev().collect();
            let shortened = |end: &usize| format!("{}…", text[..*end].trim_end());
            for width in 0..whole {
                let fits = |end: &&usize| f.width(&shortened(end), Style::Title) <= width;
                let end = ends.iter().find(fits).unwrap_or(&0);
                let wanted = f.width(&shortened(end), Style::Title);
                let got = f.elide(text, Style::Title, width).width;
                assert_eq!(got, wanted, "{text} in {width} pixels");
            }
        }
    }

    #[test]
    fn uses_the_fallback_only_for_what_is_missing() {
        let sources = |f: &Fonts, text| {
            let line = f.line(text, Style::Body);
            assert!(f.ink(&line).unwrap().width > 20);
            line.glyphs.iter().map(|g| g.source).collect::<Vec<_>>()
        };
        let f = load("gone.ttf, icons.ttf:0").unwrap();
        let (main, other) = (Source::Main, Source::Fallback(0));
        assert_eq!(sources(&f, "a\u{f1eb}b"), [main, other, main]);
        f.rest();
        assert_eq!(sources(&f, "\u{f1eb}ab"), [other, main, main]);
        // Without it, the icon font has the character too.
        let f = fonts();
        let icon = f.icons.find("wifi").unwrap();
        assert_eq!(sources(&f, "a\u{f1eb}b"), [main, Source::Icon, main]);
        assert_eq!(sources(&f, &format!("a{icon}b")), [main, Source::Icon, main]);
        assert_eq!(f.missing(&format!("a {icon}\u{fe0f}\u{65e5}")), "\u{65e5}");
    }

    /// A font is looked for once per character, and not without end.
    #[test]
    fn searches_for_fonts() {
        let search = |ask| {
            let mut f = load("").unwrap();
            f.search = Some(RefCell::new(Search { ask, ..Search::new(Some("zh_TW")) }));
            f
        };
        let left = |f: &Fonts| f.search.as_ref().unwrap().borrow().left;
        let wifi = char::from_u32(0xF1EB).unwrap();

        let f = search(|pattern| {
            assert!(pattern.contains("charset=") && pattern.ends_with(":lang=zh-tw"), "{pattern}");
            let font = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/fonts/icons.ttf");
            Some(format!("65536 {}", font.display()))
        });
        assert!(f.search(&[wifi, 'x']));
        assert_eq!(f.known(&f.regular, wifi), Some(Source::Fallback(0)));
        assert!(!f.search(&[wifi]) && left(&f) == SEARCHES - 1);
        assert_eq!(f.missing("a\u{65e5}"), "\u{65e5}");
        for i in 0..100 {
            f.line(&char::from_u32(0x4E00 + i).unwrap().to_string(), Style::Body);
        }
        assert_eq!((left(&f), f.fallbacks.borrow().len()), (0, 1));

        // One font has the first, another the second, and none the third.
        let f = search(|pattern| {
            let name = if pattern.contains("=41") { "BarlowSemiCondensed-Bold" } else { "icons" };
            let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/fonts");
            Some(format!("0 {}", fonts.join(name).with_extension("ttf").display()))
        });
        assert!(f.search(&['A', wifi, '\u{65e5}']) && f.search(&[wifi, '\u{65e5}']));
        assert!(!f.search(&['\u{65e5}']) && !f.search(&['\u{65e5}']));
        assert_eq!((f.fallbacks.borrow().len(), left(&f)), (2, SEARCHES - 3));

        let f = search(|_| None);
        assert!(!f.search(&['\u{65e5}']) && left(&f) == 0);
        assert!(!search(|_| Some("0 /nonexistent".into())).search(&[wifi]));
    }

    #[test]
    fn missing_fonts_are_an_error() {
        let mut config = Config::default();
        let load =
            |config: &mut Config| main_fonts(config, &Dirs::default()).err().unwrap().to_string();
        assert!(load(&mut config).contains("font is not set"));
        config.set("ui", "font", "/dev/null");
        assert!(load(&mut config).contains("/dev/null"));
    }

    /// The one before a font that cannot be used counts.
    #[test]
    fn goes_on_with_the_font_before() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        let mut config = Config::default();
        config.load(&data.join("default.ini")).unwrap();
        for (key, wrong) in [("font", "nope.ttf"), ("font", "OFL.txt"), ("font_bold", "..")] {
            config.set("ui", key, wrong);
        }
        assert!(main_fonts(&mut config, &Dirs::new([data])).is_ok());
        assert_eq!(config.errors(), 3);
        assert_eq!(config.required("ui", "font"), Some("BarlowSemiCondensed-Medium.ttf"));
        assert_eq!(config.required("ui", "font_bold"), Some("BarlowSemiCondensed-Bold.ttf"));
    }

    /// Without any regular font, a wrong bold one is still told and dropped.
    #[test]
    fn looks_at_both_fonts() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
        let mut config = Config::silent();
        config.parse("a", "[ui]\nfont = gone.ttf\nfont_bold = gone.ttf\n");
        assert!(main_fonts(&mut config, &Dirs::new([data])).is_err());
        assert_eq!((config.errors(), config.required("ui", "font_bold")), (2, None));
    }
}
