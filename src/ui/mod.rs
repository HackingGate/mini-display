//! What is on the screen: the header, the strip and the pages.
mod code;
mod draw;
mod layout;
mod limits;
mod page;
pub mod template;
pub mod text;
mod theme;

pub use draw::Area;
pub use layout::SafeArea;
pub use page::texts;
pub use theme::{basic as colors, sizes};

use crate::config::{Config, LONGEST_SLIDE};
use crate::display::Output;
use crate::files::Dirs;
use crate::live::Chart;
use crate::look::Look;
use crate::metrics::Metrics;
use draw::{Element, Layer, Painter};
use layout::{Fit, Geometry, Layout, SETTLE, Screen, Top};
use limits::Limits;
use page::{Item, Page};
use std::collections::BTreeSet;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
use template::View;
use text::{Fonts, Style};
use theme::{Measures, Palette};

/// What the configuration says about pages, before anything is drawn.
pub struct Setup {
    pages: Vec<Page>,
    status_left: String,
    status_right: String,
    colors: Palette,
    top: Top,
    limits: Limits,
    measures: Measures,
    /// How long a page takes to slide in.
    slide: Duration,
}

/// Tells which values that depend on others are wrong and drops them, so that the one
/// before each counts.
pub fn drop_wrong(config: &mut Config) {
    limits::drop_wrong(config);
    template::drop_wrong(config);
}

impl Setup {
    pub fn page_names(&self) -> Vec<&str> {
        self.pages.iter().map(|page| page.name.as_str()).collect()
    }

    /// All metrics that can be on the screen, or change a color on it.
    pub fn metrics(&self) -> BTreeSet<String> {
        let status = [&self.status_left, &self.status_right].into_iter();
        let templates = status.chain(self.pages.iter().map(|page| &page.title));
        let items = self.pages.iter().flat_map(|page| &page.items);
        let shown = templates.flat_map(|text| template::keys(text));
        let mut open: Vec<_> = shown.chain(items.flat_map(page::Item::metrics)).collect();
        let mut found = BTreeSet::new();
        while let Some(key) = open.pop() {
            if found.insert(key.to_owned()) {
                open.extend(self.limits.needs(key));
            }
        }
        found
    }

    pub fn parse(config: &Config, look: &Look) -> Setup {
        let colors = Palette::new(config);
        let status = |key| {
            let text = config.get("ui", key).unwrap_or_default();
            if let Err(wrong) = template::check(text, &look.icons) {
                config.wrong_value("ui", key, text, wrong);
                return String::new();
            }
            text.to_owned()
        };
        let (status_left, status_right) = (status("status_left"), status("status_right"));
        let pages = page::parse(config, &look.words, &look.icons, &colors);
        let limits = Limits::new(config, &colors);
        let measures = Measures::new(config);
        let slide = config.within("ui", "slide_ms", 0, LONGEST_SLIDE).unwrap_or(240);
        let slide = Duration::from_millis(slide as u64);
        let shown = |key| config.flag("ui", key, true);
        let top = Top { header: shown("header"), strip: shown("strip") };
        Setup { pages, status_left, status_right, colors, top, limits, measures, slide }
    }
}

struct Slide {
    from: Vec<Element>,
    /// 1 when the new page comes from the right, -1 from the left.
    direction: i32,
    start: Instant,
}

pub struct Ui {
    setup: Setup,
    fonts: Fonts,
    view: View,
    geometry: Geometry,
    /// The sizes that the text of the pages can have, the number of the usual one,
    /// and the one in use.
    steps: Vec<Geometry>,
    usual: usize,
    fit: Option<Fit>,
    width: i32,
    height: i32,
    /// How little room the header has, and when it last had so little: so many
    /// sizes below the usual one, or one more than there are for two lines.
    tight: (usize, Instant),
    screens: Vec<Screen>,
    current: usize,
    /// The page to show as soon as it has something to show.
    awaited: Option<String>,
    header: Vec<Element>,
    body_top: i32,
    problems: Vec<String>,
    slide: Option<Slide>,
    /// When the page that is shown came.
    since: Instant,
    painter: Painter,
}

impl Ui {
    pub fn new(
        setup: Setup,
        config: &Config,
        look: Look,
        (width, height): (i32, i32),
        safe: SafeArea,
    ) -> io::Result<Ui> {
        let percent = config.int("ui", "scale", 100);
        let Some(geometry) =
            Geometry::new((width, height), safe, percent, setup.top, setup.measures)
        else {
            return Err(io::Error::other("[display] safe_area leaves no room"));
        };
        let fonts = look.fonts;
        let columns = setup.pages.iter().filter_map(Page::columns_of_big).max().unwrap_or(1);
        let narrowest = geometry.narrowest(columns);
        let (steps, usual) = geometry.steps();
        let sizes: Vec<_> = steps.iter().map(|g| g.sizes(&fonts, &look.words, narrowest)).collect();
        fonts.set_sizes(&sizes, usual);
        Ok(Ui {
            painter: Painter::new(setup.colors.background),
            setup,
            fonts,
            view: look.view,
            geometry,
            steps,
            usual,
            fit: None,
            width,
            height,
            tight: (0, Instant::now()),
            screens: Vec::new(),
            current: 0,
            awaited: None,
            header: Vec::new(),
            body_top: 0,
            problems: Vec::new(),
            slide: None,
            since: Instant::now(),
        })
    }

    /// Adds the current values to the charts that are due, or to all `now`.
    pub fn sample(&mut self, m: &Metrics, now: bool) {
        for item in self.setup.pages.iter_mut().flat_map(|p| &mut p.items) {
            item.sample(m, now);
        }
    }

    pub fn charts(&self) -> Vec<Chart> {
        self.setup.pages.iter().flat_map(|p| &p.items).filter_map(Item::chart).collect()
    }

    pub fn set_charts(&mut self, charts: &[Chart]) {
        self.setup.pages.iter_mut().flat_map(|p| &mut p.items).for_each(|i| i.set_chart(charts));
    }

    /// The left side of the header for a page of the configuration. That page's
    /// title is what `{page.title}` stands for from then on.
    fn left_text(&self, page: usize, m: &Metrics) -> String {
        let Some(page) = self.setup.pages.get(page) else { return String::new() };
        let title = self.view.expand(m, &page.title).0;
        let empty = title.trim().is_empty();
        m.text("page.title", if empty { &page.name } else { &title });
        self.view.expand(m, &self.setup.status_left).0
    }

    /// Lays everything out again with the values of this moment.
    pub fn refresh(&mut self, m: &Metrics) {
        let titles: Vec<_> = (0..self.setup.pages.len()).map(|i| self.left_text(i, m)).collect();
        self.left_text(self.screens.get(self.current).map_or(0, |s| s.page), m);
        let top = self.geometry.top;
        let right = if top.header { self.setup.status_right.as_str() } else { "" };
        let mut layout = Layout {
            fonts: &self.fonts,
            geometry: &self.geometry,
            colors: &self.setup.colors,
            limits: &self.setup.limits,
            metrics: m,
            view: &self.view,
            status_stacked: false,
            header_step: self.usual,
            steps: &self.steps,
            step: self.usual,
        };
        // The title of every page has room beside the right side, or none has.
        // Smaller letters come before a second line.
        let gap = layout.title_gap();
        let area = self.geometry.area.w;
        let status = self.view.expand(m, right).0;
        let widths = |step: usize| -> Vec<i32> {
            self.fonts.use_step(step);
            titles.iter().map(|t| self.fonts.width(t, Style::Title)).collect()
        };
        let fits = |step: usize| {
            let widest = widths(step).into_iter().max().unwrap_or(0);
            let right = self.fonts.width(&status, Style::Title);
            right == 0 || widest + gap + right <= area
        };
        let two_lines = self.usual + 1;
        let wanted = (0..two_lines).find(|tight| fits(self.usual - tight)).unwrap_or(two_lines);
        // Less room counts at once, and more when it has been there for a while.
        if wanted >= self.tight.0 {
            self.tight = (wanted, Instant::now());
        } else if self.tight.1.elapsed() >= SETTLE {
            self.tight.0 = wanted;
        }
        layout.status_stacked = self.tight.0 == two_lines;
        // On two lines it has the usual size.
        layout.header_step =
            if layout.status_stacked { self.usual } else { self.usual - self.tight.0 };
        let widths = widths(layout.header_step);
        self.fonts.use_step(self.usual);
        let body_top = self.geometry.area.y + layout.body_top();
        if body_top != self.body_top {
            self.fit = None;
            self.body_top = body_top;
        }

        let kept = self.screens.get(self.current).map_or((0, 0), |s| (s.page, s.part));
        self.screens = layout.screens(&mut self.setup.pages, &mut self.fit);
        let before = self.screens.iter().rposition(|s| (s.page, s.part) <= kept);
        self.current = before.unwrap_or(0);
        let pages = &self.setup.pages;
        let is_awaited = |s: &Screen| self.awaited.as_ref() == pages.get(s.page).map(|p| &p.name);
        if let Some(found) = self.screens.iter().position(is_awaited) {
            self.current = found;
            self.awaited = None;
        }

        self.fonts.use_step(layout.header_step);
        let status = layout.status(right);
        let room = area - if layout.status_stacked { 0 } else { status.width + gap };
        let page = self.screens.get(self.current).map_or(0, |s| s.page);
        let title = titles.get(page).map_or("", String::as_str);
        self.header.clear();
        if top.header {
            self.header.push(layout.title(title, room.max(1)));
            self.header.extend(status.elements);
        }
        self.fonts.use_step(self.usual);
        if top.strip {
            self.header.extend(layout.strip(&self.screens, self.current));
        }

        self.problems.clear();
        if !top.header {
            return;
        }
        if status.width > area {
            self.problems.push("status_right is too long".to_owned());
        }
        for (i, _) in widths.iter().enumerate().filter(|(_, w)| **w > room) {
            let name = &self.setup.pages[i].name;
            self.problems.push(format!("page {name}: the title \"{}\" is cut off", titles[i]));
        }
    }

    /// Takes over the charts and the page that `old` shows.
    pub fn go_on_from(&mut self, mut old: Ui, m: &Metrics) {
        for item in self.setup.pages.iter_mut().flat_map(|p| &mut p.items) {
            item.keep_history(old.setup.pages.iter_mut().flat_map(|p| &mut p.items));
        }
        self.refresh(m);
        let part = old.screens.get(old.current).map_or(0, |s| s.part);
        let name = old.awaited.take().unwrap_or_else(|| old.page_name().to_owned());
        if let Some(first) = self.steps_to(&name) {
            let further = part.min(self.parts(&name).saturating_sub(1));
            self.turn_page(first + further as i32, m, false);
        } else if self.page_names().contains(&name.as_str()) {
            self.awaited = Some(name);
        }
    }

    /// How many screens the page of this name takes now.
    pub fn parts(&self, name: &str) -> usize {
        self.screens.iter().filter(|s| self.is_page(s, name)).count()
    }

    fn is_page(&self, screen: &Screen, name: &str) -> bool {
        self.setup.pages.get(screen.page).is_some_and(|page| page.name == name)
    }

    /// Brings the display up to date.
    pub fn draw(&mut self, out: &mut dyn Output) -> io::Result<()> {
        let page = self.screens.get(self.current).map_or(&[][..], |s| &s.elements);
        let shown = self.since.elapsed();
        let page: Vec<_> = page.iter().map(|e| e.clone().after(shown)).collect();
        let progress = self
            .slide
            .as_ref()
            .map_or(1.0, |s| s.start.elapsed().as_secs_f32() / self.setup.slide.as_secs_f32());
        if progress >= 1.0 {
            self.slide = None;
        }
        let body = match &self.slide {
            None => page,
            Some(slide) => {
                // Fast at first, then slower.
                let done = 1.0 - (1.0 - progress).powi(3);
                let ahead = slide.direction * (self.width as f32 * (1.0 - done)).round() as i32;
                let behind = ahead - slide.direction * self.width;
                let old = slide.from.iter().map(|e| e.clone().moved(behind, 0));
                old.chain(page.into_iter().map(|e| e.moved(ahead, 0))).collect()
            }
        };
        let top = self.body_top.clamp(0, self.height);
        let layers = vec![
            Layer { clip: Area::new(0, 0, self.width, top), elements: self.header.clone() },
            Layer { clip: Area::new(0, top, self.width, self.height - top), elements: body },
        ];
        let result = self.painter.show(&self.fonts, out, layers);
        if self.slide.is_none() {
            self.fonts.rest();
        }
        result
    }

    /// Whether `draw` has to be called again soon.
    pub fn is_moving(&self) -> bool {
        let page = self.screens.get(self.current);
        self.slide.is_some() || page.is_some_and(|s| s.elements.iter().any(Element::scrolls))
    }

    /// How far away the page of this name is; None while it has nothing to show.
    pub fn steps_to(&self, name: &str) -> Option<i32> {
        let found = self.screens.iter().position(|s| self.is_page(s, name))?;
        Some(found as i32 - self.current as i32)
    }

    /// Turns so many pages, back if negative: 1 is the next one.
    pub fn turn_page(&mut self, step: i32, m: &Metrics, animate: bool) {
        self.awaited = None;
        let n = self.screens.len();
        if n < 2 {
            return;
        }
        // A second press during a slide skips its rest.
        let shown = self.since.elapsed();
        let from = std::mem::take(&mut self.screens[self.current].elements);
        let from = from.into_iter().map(|e| e.after(shown)).collect();
        let animate = animate && !self.setup.slide.is_zero();
        self.slide =
            animate.then(|| Slide { from, direction: step.signum(), start: Instant::now() });
        self.current = (self.current as i32 + step).rem_euclid(n as i32) as usize;
        self.since = Instant::now();
        self.refresh(m);
    }

    pub fn stop_slide(&mut self) {
        self.slide = None;
    }

    /// Shows nothing but black, for displays without a light to turn off.
    pub fn set_dark(&mut self, dark: bool) {
        self.painter.set_dark(dark);
    }

    /// Text that does not fit on its page.
    pub fn problems(&self) -> impl Iterator<Item = &str> {
        let of_screens = self.screens.iter().flat_map(|s| &s.problems);
        self.problems.iter().chain(of_screens).map(String::as_str)
    }

    pub fn page_count(&self) -> usize {
        self.screens.len()
    }

    pub fn page_names(&self) -> Vec<&str> {
        self.setup.page_names()
    }

    pub fn page_name(&self) -> &str {
        let page = self.screens.get(self.current).map_or(0, |s| s.page);
        self.setup.pages.get(page).map_or("", |p| &p.name)
    }
}

/// Shows pages of a configuration made of any text, at any size.
pub fn read_anything(text: &str, data: &Path, size: (i32, i32)) -> io::Result<()> {
    let mut config = Config::default();
    let palette = "[ui]\npages = *\nstatus_left = {page.title}\nstatus_right = {x}\n";
    config.parse("defaults", palette);
    config.parse("anything", text);
    let mut defaults = Config::default();
    defaults.load(&data.join("default.ini"))?;
    for section in ["colors", "layout"] {
        let mut part = Config::default();
        for (key, value) in defaults.pairs(section) {
            part.set(section, key, value);
        }
        config.add_beneath(part);
    }
    config.validate();
    // Other fonts and icons would only be looked for.
    let mut own = Config::default();
    own.load(&data.join("default.ini"))?;
    own.set("ui", "font_fallback", "");
    own.set("ui", "language", "en");
    own.set("ui", "scale", config.get("ui", "scale").unwrap_or_default());
    for (text, translation) in config.pairs("text") {
        own.set("text", text, translation);
    }
    let look = Look::load(&mut own, &Dirs::new([data.to_owned()]))?;
    let m = Metrics::default();
    let mut ui = Ui::new(Setup::parse(&config, &look), &own, look, size, SafeArea::default())?;
    m.text("x", text);
    let mut out = crate::display::memory::Memory::new(size);
    ui.sample(&m, true);
    ui.refresh(&m);
    ui.draw(&mut out)?;
    ui.turn_page(-1, &m, false);
    ui.draw(&mut out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::{Supply, demo};
    use crate::display::memory::Memory;

    fn data() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("data")
    }

    fn defaults() -> Config {
        let mut config = Config::default();
        config.load(&data().join("default.ini")).unwrap();
        config
    }

    /// The defaults, changed by `text`, and a place for values.
    fn changed(text: &str, size: (i32, i32)) -> (Ui, Metrics) {
        let mut config = defaults();
        config.set("ui", "language", "en");
        config.set("ui", "font_fallback", "");
        config.parse("test", text);
        let look = Look::load(&mut config, &Dirs::new([data()])).unwrap();
        let (setup, m) = (Setup::parse(&config, &look), Metrics::default());
        (Ui::new(setup, &config, look, size, SafeArea::default()).unwrap(), m)
    }

    fn ui(size: (i32, i32)) -> (Ui, Metrics) {
        changed("[page.big]\nitem = big | {icon:down} | net.rx_rate\nitem = text | {net.ip}", size)
    }

    /// A short round bar leaves nothing behind when it is gone.
    #[test]
    fn paints_no_leftovers_of_a_short_bar() {
        let page = "[ui]\npages = one\n[page.one]\nitem = bar | CPU | cpu.percent";
        let size = (172, 320);
        let (mut ui, m) = changed(page, size);
        let mut out = Memory::new(size);
        for percent in [2., 0., 1., 50., 1., 0.] {
            m.number("cpu.percent", percent, 0, "%");
            ui.refresh(&m);
            ui.draw(&mut out).unwrap();
            let mut fresh = Memory::new(size);
            let painter = Painter::new(ui.setup.colors.background);
            let used = std::mem::replace(&mut ui.painter, painter);
            ui.draw(&mut fresh).unwrap();
            ui.painter = used;
            assert!(out.pixels == fresh.pixels, "{percent} %");
        }
    }

    /// What is painted piece by piece is what painting it all at once gives.
    #[test]
    fn paints_no_leftovers() {
        for size in [(172, 320), (320, 172), (128, 64), (480, 320)] {
            let (mut ui, m) = ui(size);
            let mut out = Memory::new(size);
            for step in 0..24 {
                demo(&m, step, if step % 3 == 0 { Supply::Plugged } else { Supply::Battery });
                m.duration("uptime", u64::from(step) * 5000);
                if step % 5 == 0 {
                    m.clear("net.ip");
                    m.clear("wifi.ssid");
                }
                ui.sample(&m, true);
                ui.refresh(&m);
                if step % 4 == 3 {
                    ui.turn_page(if step % 8 == 3 { 1 } else { -1 }, &m, step % 3 == 0);
                }
                ui.draw(&mut out).unwrap();
                if ui.slide.is_some() {
                    continue; // the time it takes would make a difference
                }
                let mut fresh = Memory::new(size);
                let painter = Painter::new(ui.setup.colors.background);
                let used = std::mem::replace(&mut ui.painter, painter);
                ui.draw(&mut fresh).unwrap();
                ui.painter = used;
                // A curve that the edge of a painted area cuts can differ by the
                // least that a color can. A leftover differs far more.
                let near = |(a, b): (&u16, &u16)| {
                    let part = |v: &u16, shift: i32, bits: i32| {
                        (i32::from(*v) >> shift & bits) * 32 / (bits + 1)
                    };
                    [(11, 31), (5, 63), (0, 31)].into_iter().all(|(shift, bits)| {
                        (part(a, shift, bits) - part(b, shift, bits)).abs() <= 6
                    })
                };
                let same = out.pixels.iter().zip(&fresh.pixels).all(near);
                assert!(same, "{size:?}, step {step}");
            }
        }
    }

    /// A value beyond its limit is marked, also in the strip on other pages.
    #[test]
    fn marks_alerts() {
        let pages = "[ui]\npages = one, two\n[colors]\nalert = FF0000\n[alert]\nx = > 5\n\
            [page.one]\nitem = bar | Bar | x\nitem = big | | x\nitem = row | Row | {x}\n\
            item = chart | | x\n[page.two]\nitem = text | b";
        let (mut ui, m) = changed(pages, (320, 240));
        for (x, in_page, in_strip) in [(5.0, 0, 0), (6.0, 5, 1), (4.0, 0, 0)] {
            m.number("x", x, 0, "");
            ui.refresh(&m);
            let red = |all: &[Element]| all.iter().filter(|e| e.color == 0xFF0000).count();
            assert_eq!(red(&ui.screens[0].elements), in_page);
            assert_eq!((red(&ui.header), red(&ui.screens[1].elements)), (in_strip, 0));
        }
    }

    #[test]
    fn finds_pages() {
        let pages = "[ui]\npages = one, gone, two\n[page.one]\nitem = text | a\n\
            [page.gone]\nitem = text? | {x}\n[page.two]\nitem = text | b";
        let (mut ui, m) = changed(pages, (320, 240));
        ui.refresh(&m);
        assert_eq!(["one", "gone", "two"].map(|p| ui.steps_to(p)), [Some(0), None, Some(1)]);
        ui.turn_page(1, &m, false);
        assert_eq!((ui.page_name(), ui.steps_to("one")), ("two", Some(-1)));
        ui.turn_page(-3, &m, false);
        assert_eq!(ui.page_name(), "one");
    }

    /// Beyond its limit a value is red, also where [tint] has another color.
    #[test]
    fn alerts_go_before_tints() {
        let pages = "[ui]\npages = one\nstatus_right = {x}\n[colors]\nalert = FF0000\n[alert]\nx = > 5\n\
            [tint]\nx = > 1: 00FF00\n[page.one]\nitem = big | Lead | x";
        let (mut ui, m) = changed(pages, (320, 240));
        for (x, value) in [(2.0, 0x00FF00), (6.0, 0xFF0000)] {
            m.number("x", x, 0, "");
            ui.refresh(&m);
            // After the lead, and after the title.
            let page = &ui.screens[0].elements;
            assert_eq!((page[1].color, ui.header[1].color), (value, value));
        }
    }

    /// A caption stays above what it belongs to, but a break ends the column.
    #[test]
    fn breaks_columns() {
        let pages = "[ui]\npages = one\n[page.one]\ncolumns = 2\nitem = text | A\n\
            item = caption | B\nitem = break\nitem = text | C";
        let (mut ui, m) = changed(pages, (320, 240));
        ui.refresh(&m);
        let left: Vec<_> = ui.screens[0].elements.iter().map(|e| e.area.x).collect();
        assert!(left[0] == left[1] && left[1] < left[2], "{left:?}");
        assert_eq!(ui.page_count(), 1);
    }

    /// A page with more columns than suit the panel has smaller large numbers.
    #[test]
    fn large_numbers_fit_their_column() {
        let height = |columns: &str| {
            let page = format!(
                "[ui]\npages = one\n[layout]\nshrink = 100\n[page.one]\n{columns}\nitem = big | | x"
            );
            changed(&page, (172, 320)).0.fonts.height(Style::Big)
        };
        assert!(height("columns = 3") < height("columns = 1"));
        assert_eq!(height("columns = 1"), height(""));
    }

    /// Without the header and the strip, their room belongs to the pages.
    #[test]
    fn hides_what_is_above_the_pages() {
        let size = (128, 64);
        let show = |keys: &str| {
            let (mut ui, m) = changed(&format!("[ui]\n{keys}"), size);
            demo(&m, 1, Supply::Battery);
            ui.refresh(&m);
            let mut out = Memory::new(size);
            ui.draw(&mut out).unwrap();
            assert_eq!(ui.problems().count(), 0, "{keys}");
            (ui.page_count(), ui.header.len(), ui.body_top)
        };
        let (all, _, top) = show("");
        let (no_header, strip, strip_top) = show("header = no");
        let (no_strip, header, header_top) = show("strip = no");
        let (none, nothing, page_top) = show("header = no\nstrip = no");
        assert_eq!((strip, nothing), (no_header, 0));
        assert!((2..=3).contains(&header));
        assert!(none < all && none <= no_header && no_header <= all && no_strip <= all);
        assert!(page_top < strip_top && strip_top < header_top && header_top < top);
    }

    /// A number that gets longer is not cut off where smaller text would do.
    #[test]
    fn longer_numbers_get_smaller() {
        for size in [(172, 320), (240, 240), (160, 128)] {
            let heights = |values: &[&str]| {
                let page = "[ui]\npages = one\n[page.one]\nitem = big | Name | x";
                let (mut ui, m) = changed(page, size);
                for value in values {
                    m.text("x", value);
                    ui.refresh(&m);
                }
                Vec::from_iter(ui.screens[0].elements.iter().map(|e| e.area))
            };
            assert_eq!(heights(&["1", "1234567890"]), heights(&["1234567890"]), "{size:?}");
        }
    }

    /// Only text that is too wide moves, and it stays inside its item.
    #[test]
    fn scrolls() {
        let size = (172, 320);
        let page = "[ui]\npages = one\nstatus_right =\n\
            [page.one]\nitem = row | Name | {x} | scroll = yes\nitem = text | {x} | scroll = yes";
        let (mut ui, m) = changed(page, size);
        m.text("x", "short");
        ui.refresh(&m);
        assert!(!ui.is_moving());
        m.text("x", &"A long name of a network ".repeat(3));
        ui.refresh(&m);
        assert!(ui.is_moving());
        assert_eq!(ui.problems().count(), 0);
        let picture = |ui: &mut Ui, ago: u64| {
            ui.since = Instant::now() - Duration::from_millis(ago);
            let mut out = Memory::new(size);
            ui.painter = Painter::new(ui.setup.colors.background);
            ui.draw(&mut out).unwrap();
            out
        };
        let (first, later) = (picture(&mut ui, 0), picture(&mut ui, 3000));
        assert!(first.png() != later.png() && first.png() == picture(&mut ui, 200).png());
        // On the way out, it stays where it was.
        let both =
            page.replace("pages = one", "pages = one, two") + "\n[page.two]\nitem = text | y";
        let (mut two, m) = changed(&both, size);
        m.text("x", &"A long name of a network ".repeat(3));
        two.refresh(&m);
        two.since = Instant::now() - Duration::from_millis(3000);
        two.turn_page(1, &m, true);
        let left = &two.slide.as_ref().unwrap().from;
        let moved = |e: &Element| matches!(e.shape, draw::Shape::Scroll { moved, .. } if moved > 0);
        assert!(left.iter().filter(|e| e.scrolls()).all(moved));
        // The margins stay empty.
        let area = ui.geometry.area;
        for y in ui.body_top..size.1 {
            for x in (0..area.x).chain(area.right()..size.0) {
                let at = (y * size.0 + x) as usize;
                assert_eq!(later.pixels[at], later.pixels[0], "{x}, {y}");
            }
        }
    }

    /// Text that is longer than a page goes on on the next one, and none is lost.
    #[test]
    fn long_text_goes_on() {
        let (mut ui, m) = changed(
            "[ui]\npages = one\n[layout]\nshrink = 100\n[page.one]\nitem = text | {x}",
            (128, 64),
        );
        m.text("x", &"word ".repeat(100));
        ui.refresh(&m);
        assert_eq!((ui.page_count() > 3, ui.problems().count()), (true, 0));
        let lines = ui.screens.iter().map(|s| s.elements.len()).sum::<usize>();
        let whole = ui.fonts.wrap(&m.get("x").unwrap().value, Style::Body, ui.geometry.area.w);
        assert_eq!(lines, whole.len());
    }

    /// Pages that are a little too long get smaller text instead of a second
    /// screen, and short ones larger text, but no text wraps for it.
    #[test]
    fn suits_the_text_to_the_page() {
        let show = |rows: usize, limits: &str| {
            let rows = "item = row | Name | {x}\n".repeat(rows);
            let page = format!("[ui]\npages = one\n[layout]\n{limits}\n[page.one]\n{rows}");
            let (mut ui, m) = changed(&page, (172, 320));
            m.text("x", "value");
            ui.refresh(&m);
            assert_eq!(ui.problems().count(), 0);
            let last = ui.screens[0].elements.last().unwrap();
            (ui.page_count(), last.area.h, ui.header[0].area.h)
        };
        let same = "shrink = 100\ngrow = 100";
        let (_, usual, header) = show(5, same);
        let fits = (1..30).take_while(|rows| show(*rows, same).0 == 1).count();
        assert_eq!(show(fits + 1, same).0, 2);
        let (screens, smaller, above) = show(fits + 1, "");
        assert!(screens == 1 && smaller < usual && above == header);
        let (screens, larger, above) = show(3, "");
        assert!(screens == 1 && larger > usual && above == header);
        // What needs a second screen anyway is not small for nothing.
        assert!(show(fits * 3 / 2, "").1 >= usual);
    }

    /// The page with the most on it decides for all.
    #[test]
    fn text_has_one_size_on_all_pages() {
        let rows = "item = row | Name | value\n";
        let pages = format!("[ui]\npages = a, b\n[page.a]\n{rows}[page.b]\n{}", rows.repeat(9));
        let (mut ui, m) = changed(&pages, (172, 320));
        ui.refresh(&m);
        assert_eq!(ui.page_count(), 2);
        let height = |page: usize| ui.screens[page].elements.last().unwrap().area.h;
        assert_eq!(height(0), height(1));
    }

    /// The header is the same at any time of the day: a clock with wide digits
    /// does not move it, and it gets a little smaller before it takes two lines.
    #[test]
    fn keeps_the_header_on_one_line() {
        let mut config = defaults();
        config.parse(
            "test",
            "[ui]\nlanguage = en\nfont_fallback =\n\
             status_right = [{internet.icon} ][{battery.number} ]{t}",
        );
        let look = Look::load(&mut config, &Dirs::new([data()])).unwrap();
        let safe = SafeArea { top: 10, right: 8, bottom: 8, left: 8 };
        let mut ui =
            Ui::new(Setup::parse(&config, &look), &config, look, (172, 320), safe).unwrap();
        let m = Metrics::default();
        demo(&m, 1, Supply::Plugged);
        m.icon("internet.icon", "net-cable");
        m.icon("battery.number", &crate::icons::numbered(100., false));
        let show = |ui: &mut Ui, time: &str| {
            m.text("t", time);
            ui.refresh(&m);
            assert_eq!(ui.problems().count(), 0, "{time}");
            (ui.tight.0, ui.body_top)
        };
        let first = show(&mut ui, "11:11");
        assert!(first.0 <= ui.usual, "on two lines");
        for time in ["04:44", "20:21", "00:00", "11:11"] {
            assert_eq!(show(&mut ui, time), first, "{time}");
        }
    }

    #[test]
    fn keeps_the_header_while_charging_and_restores_it() {
        let mut config = defaults();
        config.parse(
            "test",
            "[ui]\nlanguage = en\nfont_fallback =\n\
             status_right = [{internet.icon} ][{battery.number} ]{t}",
        );
        let look = Look::load(&mut config, &Dirs::new([data()])).unwrap();
        let safe = SafeArea { top: 10, right: 8, bottom: 8, left: 8 };
        let mut ui =
            Ui::new(Setup::parse(&config, &look), &config, look, (172, 320), safe).unwrap();
        let m = Metrics::default();
        demo(&m, 1, Supply::Plugged);
        m.icon("internet.icon", "net-cable");
        let show = |ui: &mut Ui, percent, charging, time: &str| {
            m.text("t", time);
            m.icon("battery.number", &crate::icons::numbered(percent, charging));
            ui.refresh(&m);
            assert_eq!(ui.problems().count(), 0);
            let text = ui.screens[0].elements.last().unwrap().area.h;
            (ui.tight.0, ui.body_top, text, ui.page_count())
        };
        let usual = show(&mut ui, 50., false, "18:50");
        for (percent, charging) in [(9., true), (99., true), (100., true), (100., false)] {
            assert_eq!(show(&mut ui, percent, charging, "18:50"), usual, "{percent} {charging}");
        }
        // With something wider the header has less room.
        let wide = show(&mut ui, 50., false, "18:50:00");
        assert!(wide.0 > usual.0);
        // The header does not jump back at once, and the page follows it.
        assert_eq!(show(&mut ui, 50., false, "18:50"), wide);
        ui.tight.1 -= Duration::from_secs(10);
        assert_eq!(show(&mut ui, 50., false, "18:50"), usual);
    }

    #[test]
    fn restores_a_row_when_the_value_fits_again() {
        let page = "[ui]\npages = one\n[layout]\nshrink = 100\ngrow = 100\n\
                    [page.one]\nitem = row | Network | {x}";
        let (mut ui, m) = changed(page, (172, 320));
        let mut position = |name| {
            m.text("x", name);
            ui.refresh(&m);
            ui.screens[0].elements.last().unwrap().area.y
        };
        let above = position("Local");
        assert!(position("Conference Room Guest Network") > above);
        assert_eq!(position("Local"), above);
    }

    #[test]
    fn restores_text_across_pages_after_a_long_network_name() {
        let (mut ui, m) = changed("[ui]\nstatus_right = 18:50", (172, 320));
        demo(&m, 1, Supply::Plugged);
        let height = |ui: &mut Ui| {
            ui.refresh(&m);
            ui.screens[0].elements.last().unwrap().area.h
        };
        let initial = height(&mut ui);
        m.text("wifi.ssid", "Conference Room Guest Network");
        let small = height(&mut ui);
        assert!(small < initial);
        m.text("wifi.ssid", "Example Net");
        assert_eq!(height(&mut ui), small);
        ui.fit.as_mut().unwrap().grow.as_mut().unwrap().1 -= Duration::from_secs(10);
        assert_eq!(height(&mut ui), initial);
    }

    /// The text of a page does not change its size with every value.
    #[test]
    fn keeps_the_size_of_text() {
        let page = "[ui]\npages = one\n[page.one]\nitem = row | Speed | {x}\nitem = row? | B | {y}";
        let (mut ui, m) = changed(page, (172, 320));
        let mut height = |x: &str| {
            m.text("x", x);
            ui.refresh(&m);
            ui.screens[0].elements.last().unwrap().area.h
        };
        let short = height("0 bps");
        let long = height("123.45 Mbps now");
        assert!(long < short);
        for x in ["0 bps", "123.45 Mbps now", "1 bps"] {
            assert_eq!(height(x), long, "{x}");
        }
        // A sustained improvement allows the text to grow again.
        ui.fit.as_mut().unwrap().grow.as_mut().unwrap().1 -= Duration::from_secs(10);
        ui.refresh(&m);
        assert_eq!(ui.screens[0].elements.last().unwrap().area.h, short);
    }

    /// Text grows to the size that had room during all of the wait, not to one
    /// that only the value of that moment allows.
    #[test]
    fn grows_to_the_size_that_fitted_all_the_time() {
        let page = "[ui]\npages = one\n[page.one]\nitem = row | Speed | {x}";
        let (long, medium, short) = ("8".repeat(13), "8".repeat(11), "8".repeat(5));
        let show = |ui: &mut Ui, m: &Metrics, x: &str| {
            m.text("x", x);
            ui.refresh(m);
            ui.screens[0].elements.last().unwrap().area.h
        };
        let alone = |x: &str| {
            let (mut ui, m) = changed(page, (172, 320));
            show(&mut ui, &m, x)
        };
        let sizes = [alone(&long), alone(&medium), alone(&short)];
        assert!(sizes[0] < sizes[1] && sizes[1] < sizes[2], "{sizes:?}");
        let (mut ui, m) = changed(page, (172, 320));
        let wait = |ui: &mut Ui| {
            ui.fit.as_mut().unwrap().grow.as_mut().unwrap().1 -= Duration::from_secs(10);
        };
        assert_eq!(show(&mut ui, &m, &long), sizes[0]);
        assert_eq!(show(&mut ui, &m, &short), sizes[0]);
        assert_eq!(show(&mut ui, &m, &medium), sizes[0]);
        wait(&mut ui);
        assert_eq!(show(&mut ui, &m, &short), sizes[1]);
        // More than that takes a wait of its own.
        assert_eq!(show(&mut ui, &m, &short), sizes[1]);
        wait(&mut ui);
        assert_eq!(show(&mut ui, &m, &short), sizes[2]);
        assert!(ui.fit.as_ref().unwrap().grow.is_none());
    }

    /// In each language, on panels of many shapes: no page needs more screens
    /// than without the sizes to choose from, and nothing more is cut off.
    #[test]
    fn suits_all_languages() {
        let mut languages: Vec<_> = std::fs::read_dir(data().join("lang")).unwrap().collect();
        languages.sort_by_key(|file| file.as_ref().unwrap().file_name());
        assert!(languages.len() > 5);
        let (mut saved, mut all) = (0, 0);
        for file in languages {
            let file = file.unwrap().path();
            let language = file.file_stem().unwrap().to_str().unwrap();
            for size in [(172, 320), (320, 172), (240, 240), (128, 64), (480, 320)] {
                let show = |limits: &str| {
                    let mut config = defaults();
                    config.parse("test", &format!("[layout]\ntext = 21\ncaption = 17\n{limits}"));
                    config.set("ui", "language", language);
                    config.set("ui", "font_fallback", "");
                    let look = Look::load(&mut config, &Dirs::new([data()])).unwrap();
                    let (setup, m) = (Setup::parse(&config, &look), Metrics::default());
                    let safe = SafeArea::default();
                    let mut ui = Ui::new(setup, &config, look, size, safe).unwrap();
                    demo(&m, 1, Supply::Battery);
                    ui.sample(&m, true);
                    ui.refresh(&m);
                    (ui.page_count(), ui.problems().count())
                };
                let (usual, suited) = (show("shrink = 100\ngrow = 100"), show(""));
                assert!(
                    suited.0 <= usual.0 && suited.1 <= usual.1,
                    "{language} {size:?}: {usual:?} {suited:?}"
                );
                (saved, all) = (saved + usual.0 - suited.0, all + usual.0);
            }
        }
        assert!(saved * 10 > all, "{saved} of {all}");
    }

    /// Free room goes to the gaps, down to the end of the page, and takes no size from the text.
    #[test]
    fn spreads_what_is_on_a_page() {
        let places = |spread: i32| {
            let page = format!(
                "[ui]\npages = one\n[layout]\nitem_spread = {spread}\n[page.one]\nitem = row | A | 1\n\
                 item = row | B | 2\nitem = row | C | 3\nitem = row | D | 4\nitem = row | E | 5"
            );
            let (mut ui, m) = changed(&page, (172, 320));
            ui.refresh(&m);
            let areas: Vec<_> = ui.screens[0].elements.iter().map(|e| e.area).collect();
            let end = areas.iter().map(Area::bottom).max().unwrap();
            (areas.iter().map(|a| a.h).collect::<Vec<_>>(), ui.geometry.area.bottom() - end)
        };
        let ((few, far), (many, near)) = (places(4), places(100));
        assert_eq!(few, many);
        assert!(far > 60 && (0..10).contains(&near), "{far} {near}");
    }

    #[test]
    fn shows_codes_and_bars() {
        let page = "[ui]\npages = one\n[colors]\nalert = FF0000\n[alert]\ncpu.2.percent = > 90\n[page.one]\n\
            item = qr? | {x}\nitem = bars? | Cores | cpu.*.percent";
        let (mut ui, m) = changed(page, (172, 320));
        ui.refresh(&m);
        assert_eq!(ui.page_count(), 0);
        for (core, usage) in [50.0, 0.0, 95.0, 100.0].into_iter().enumerate() {
            m.number(&format!("cpu.{core}.percent"), usage, 0, "%");
        }
        m.text("x", "WIFI:T:WPA;S:Example;P:secret;;");
        ui.refresh(&m);
        let page = &ui.screens[0];
        let is_code = |e: &&Element| matches!(e.shape, draw::Shape::Code { .. });
        let code = page.elements.iter().find(is_code).unwrap().area;
        assert!(code.w == code.h && code.w > 100 && code.right() <= ui.geometry.area.right());
        let bars: Vec<_> = page.elements.iter().filter(|e| e.shape == draw::Shape::Rect).collect();
        // Four empty ones, and three with something in them.
        assert_eq!((bars.len(), page.alert), (7, true));
        assert_eq!(bars.iter().filter(|e| e.color == 0xFF0000).count(), 1);
        assert_eq!(bars.last().unwrap().area.right(), ui.geometry.area.right());
        // Many bars stay inside as well, however large the gaps would be.
        let page = "[ui]\npages = one\nscale = 500\n[layout]\nshrink = 100\n[page.one]\n\
            item = bars | | cpu.*.percent | height = 1";
        let (mut ui, m) = changed(page, (172, 320));
        for core in 0..20 {
            m.number(&format!("cpu.{core}.percent"), 0.0, 0, "%");
        }
        ui.refresh(&m);
        let bars = ui.screens[0].elements.iter().filter(|e| e.shape == draw::Shape::Rect);
        assert!(bars.clone().count() == 20);
        assert!(bars.clone().all(|e| e.area.right() <= ui.geometry.area.right()));
        // A code takes the room that the others leave, and what it cannot use is above,
        // between and below, and not all at the end.
        let places = |length: usize, more: &str, size| {
            let page = format!(
                "[ui]\npages = one\n[layout]\nshrink = 100\n[page.one]\nitem = qr | {{x}}\n{more}"
            );
            let (mut ui, m) = changed(&page, size);
            m.text("x", &"x".repeat(length));
            ui.refresh(&m);
            let items: Vec<_> = ui.screens[0].elements.iter().map(|e| e.area).collect();
            let top = ui.body_top;
            (items, Area { y: top, h: ui.geometry.area.bottom() - top, ..ui.geometry.area })
        };
        let made = |length: usize| super::code::Code::new(&"x".repeat(length)).unwrap();
        for size in [(172, 320), (240, 240), (240, 320), (135, 240)] {
            for length in [30, 60, 130] {
                let (items, page) = places(length, "item = text | A", size);
                let (code, name) = (items[0], items[1]);
                let spaces =
                    [code.y - page.y, name.y - code.bottom(), page.bottom() - name.bottom()];
                let even = spaces.iter().all(|s| *s >= 0 && (s - spaces[0]).abs() < 8);
                assert!(even, "{size:?} {length}: {spaces:?}");
                // Modules of one size leave less than a pixel for each of them.
                let most = made(length).side(page.w);
                let fills = code.w == most || spaces[0] < 8 + code.w / 9;
                assert!(fills && code.w == code.h, "{size:?} {length}: {code:?} {page:?}");
            }
        }
        // The text beside it is centered as well.
        let (items, page) = places(30, "item = text | A", (480, 320));
        let middle = |area: Area| area.y + area.h / 2;
        assert!(items[1].x >= items[0].right());
        assert!(items.iter().all(|i| (middle(*i) - middle(page)).abs() < 3), "{items:?} {page:?}");
        // So are two of them, with as much above as below.
        let two = "columns = 2\nitem = break\nitem = text | A\nitem = text | B\n\
                   [layout]\nitem_spread = 8";
        let (items, page) = places(30, two, (480, 320));
        let (above, below) = (items[1].y - page.y, page.bottom() - items[2].bottom());
        assert!(above > 20 && (above - below).abs() <= 1, "{items:?} {page:?}");
        // A dense one has the page for itself rather than modules that no phone reads.
        let (items, _) = places(130, "item = text | A\nitem = text | B", (128, 160));
        assert!(items.len() == 1 && items[0].w > 100, "{items:?}");
        // What does not fit is told without its text.
        m.text("x", &"secret".repeat(90));
        let (mut small, _) = changed("[ui]\npages = one\n[page.one]\nitem = qr | {x}", (64, 48));
        small.refresh(&m);
        let problems: Vec<_> = small.problems().collect();
        assert!(!problems.is_empty() && !problems.join(" ").contains("secret"), "{problems:?}");
    }

    /// What is in the code can be read from a picture of the whole screen, at the size of any
    /// panel that has room for it.
    #[test]
    fn codes_can_be_read_from_the_screen() {
        let sizes = [(172, 320), (320, 172), (240, 240), (135, 240), (480, 320), (800, 480)];
        for size in sizes {
            for length in [1, 30, 60, 100] {
                let (mut ui, m) = changed(
                    "[ui]\npages = one\n[page.one]\nitem = qr | {x}\nitem = text | Name",
                    size,
                );
                let text: String = ('!'..='z').cycle().take(length).collect();
                m.text("x", &text);
                ui.refresh(&m);
                let mut out = Memory::new(size);
                ui.draw(&mut out).unwrap();
                // The five bits of blue.
                let light: Vec<u8> = out.pixels.iter().map(|v| (*v as u8 & 31) << 3).collect();
                let mut reader = quircs::Quirc::new();
                let read = reader.identify(size.0 as usize, size.1 as usize, &light);
                let read: Vec<_> =
                    read.map(|code| code.unwrap().decode().map(|read| read.payload)).collect();
                let is_read = matches!(&read[..], [Ok(one)] if one == text.as_bytes());
                assert!(is_read, "{size:?} {length}: {read:?}");
            }
        }
    }

    /// What the header and the battery show changes all the time, and nothing may move for it.
    #[test]
    fn values_move_nothing_in_the_header() {
        for size in [(172, 320), (240, 240), (320, 240), (480, 320), (128, 64)] {
            for battery in ["battery.icon", "battery.number"] {
                let (mut ui, m) =
                    changed(&format!("[ui]\nstatus_right = {{net}} {{{battery}}} {{t}}\n"), size);
                let mut usual = None;
                let mut look = |net: &str, percent: u8, charging: bool, time: &str| {
                    demo(&m, 1, Supply::Battery);
                    let percent = f64::from(percent);
                    m.icon("battery.icon", crate::icons::battery_level(percent, charging));
                    m.icon("battery.number", &crate::icons::numbered(percent, charging));
                    m.icon("net", net);
                    m.text("t", time);
                    ui.refresh(&m);
                    let left = ui.header.iter().map(|e| e.area.x).min();
                    let right = ui.header.iter().map(|e| e.area.right()).max();
                    // Where the status starts, which is after the title.
                    let status = ui.header[1].area.x;
                    let now = (left, right, status, ui.body_top, ui.tight.0);
                    let at = format!("{size:?} {net} {battery} {percent} {charging} {time}");
                    assert_eq!(*usual.get_or_insert(now), now, "{at}");
                };
                for percent in 0..=100 {
                    look("net-cable", percent, false, "11:11");
                    look("net-cable", percent, true, "11:11");
                }
                for digit in '0'..='9' {
                    look("net-cable", 50, false, &"dd:dd".replace('d', &digit.to_string()));
                }
                let levels = ["", "-1", "-2", "-3", "-4"];
                for net in ["net-wifi", "net-mobile"] {
                    levels.iter().for_each(|l| look(&format!("{net}{l}"), 50, false, "11:11"));
                }
                look("net-none", 50, false, "11:11");
            }
        }
    }

    /// Whatever the size of the panel, pixels that cannot be shared evenly are nowhere at the
    /// end: the last column ends where the header does, and the last item where the page does.
    #[test]
    fn leftover_pixels_are_shared() {
        for (width, height) in (100..1100).step_by(37).zip((90..700).step_by(23)) {
            for columns in 1..=8 {
                let bars = "item = bars | | x\nitem = break\n".repeat(columns);
                let page = format!(
                    "[ui]\npages = one, two\n[layout]\nitem_spread = 1000\n\
                     [page.one]\ncolumns = {columns}\n{bars}\
                     [page.two]\ncolumns = 1\n{}",
                    "item = bar | | x\n".repeat(columns + 1)
                );
                let (mut ui, m) = changed(&page, (width, height));
                m.number("x", 1.0, 0, "");
                ui.refresh(&m);
                let (area, at) = (ui.geometry.area, format!("{width}x{height}, {columns}"));
                let ends = |page: usize| {
                    let shown = ui.screens.iter().find(|s| s.page == page).unwrap();
                    let areas = shown.elements.iter().map(|e| e.area);
                    areas.reduce(|all, one| all.around(&one)).unwrap()
                };
                assert_eq!((ends(0).x, ends(0).right()), (area.x, area.right()), "{at}");
                if ui.screens.iter().filter(|s| s.page == 1).count() == 1 {
                    assert_eq!(ends(1).bottom(), area.bottom(), "{at}");
                }
            }
        }
    }

    /// A code holds exactly what the metrics are, or it is not shown.
    #[test]
    fn codes_are_exact() {
        let code = |page: &str, metrics: &dyn Fn(&Metrics)| {
            let (mut ui, m) = changed(&format!("[ui]\npages = one\n{page}"), (320, 240));
            metrics(&m);
            ui.refresh(&m);
            let shapes = ui.screens.iter().flat_map(|s| s.elements.iter()).map(|e| e.shape.clone());
            let codes = shapes.filter_map(|shape| match shape {
                draw::Shape::Code { code, .. } => Some(code),
                _ => None,
            });
            let codes: Vec<_> = codes.collect();
            (codes, ui.problems().count())
        };
        let made = |text: &str| vec![std::rc::Rc::new(super::code::Code::new(text).unwrap())];
        // Neither the language nor the units of the user are for the phone.
        let page = "language = de\n[units]\n°C = °F, 1.8, 32\n[text]\nFull = Voll\n\
            [page.one]\nitem = qr | geo:{lat},{t:value},{word}";
        let (codes, _) = code(page, &|m| {
            m.number("lat", 52.51631, 5, "");
            m.number("t", 48.0, 0, "°C");
            m.word("word", "Full");
        });
        assert_eq!(codes, made("geo:52.51631,48,Full"));
        // Line breaks stay.
        let page = "[page.one]\nitem = qr | {x}";
        let card = "BEGIN:VCARD\nFN:A\tB\nEND:VCARD";
        assert_eq!(code(page, &|m| m.text("x", card)), (made(card), 0));
        // What is missing or cut off makes no code.
        let page = "[page.one]\nitem = qr | P:{x};[ {y}]";
        assert_eq!(code(page, &|_| ()), (vec![], 0));
        assert_eq!(code(page, &|m| m.text("x", "1")).0, made("P:1;"));
        assert_eq!(code(page, &|m| m.text("x", &"1".repeat(700))), (vec![], 1));
        // Only what is in the code counts: not what a group leaves out, or a brace that is text.
        let page = "[page.one]\nitem = qr | P:{x};[ {long}{y}]\\{long}";
        let (codes, problems) = code(page, &|m| {
            m.text("x", "1");
            m.text("long", &"1".repeat(700));
        });
        assert_eq!((codes, problems), (made("P:1;{long}"), 0));
        // Sizes, rates and durations are numbers that a program can read.
        let page = "[page.one]\nitem = qr | {b},{r:value},{d:value}";
        let (codes, _) = code(page, &|m| {
            m.bytes("b", 1536.0);
            m.bitrate("r", 1.5e6);
            m.duration("d", 90);
        });
        assert_eq!(codes, made("1536 B,1500000,90"));
    }

    /// A limit of a metric that nobody shows needs no value.
    #[test]
    fn knows_its_metrics() {
        let metrics = |text: &str| {
            let mut config = defaults();
            config.parse("a", &format!("[ui]\npages = one\nstatus_right = {{time:%H}}\n{text}"));
            config.set("ui", "font_fallback", "");
            let look = Look::load(&mut config, &Dirs::new([data()])).unwrap();
            Vec::from_iter(Setup::parse(&config, &look).metrics()).join(" ")
        };
        assert_eq!(metrics("[page.one]\nitem = text | {icon:up}"), "page.title");
        let page = "[page.one]\ntitle = {a}\nitem = bar | {b} | c\nitem = row | {d} | [{e:value}]\n\
            [tint]\nc = {f} alert: alert\n[alert]\nf = > 1 & {g} = 0\nh = > 1\n";
        assert_eq!(metrics(page), "a b c d e f g page.title");
        let bars = "[page.one]\nitem = bars | | a.*.b\n[alert]\na.1.b = > 1 & {f} = 0\n";
        assert_eq!(metrics(bars), "a.*.b f page.title");
        let battery = "battery.icon battery.percent battery.status page.title power.external";
        assert_eq!(metrics("status_right = {battery.icon}\n[page.one]\nitem = line"), battery);
    }

    #[test]
    fn colors_the_battery() {
        let (mut ui, m) = ui((320, 240));
        let alert = ui.setup.colors.alert.rgb;
        let charging = Palette::new(&defaults()).find("charging").unwrap().rgb;
        let normal = ui.setup.colors.foreground.rgb;
        m.icon("battery.icon", crate::icons::BATTERY[1]);
        for (percent, status, external, color) in [
            (16.0, "Discharging", 0.0, normal),
            (15.0, "Discharging", 0.0, alert),
            (15.0, "Discharging", 1.0, alert),
            // The cable supplies less than the machine needs.
            (90.0, "Discharging", 1.0, normal),
            (90.0, "Charging", 1.0, charging),
            (90.0, "Not charging", 1.0, charging),
            (15.0, "Charging", 1.0, charging),
            (15.0, "Not charging", 1.0, charging),
            (15.0, "Not charging", 0.0, alert),
            (90.0, "Full", 1.0, charging),
        ] {
            m.number("battery.percent", percent, 0, "%");
            m.text("battery.status", status);
            m.number("power.external", external, 0, "");
            ui.refresh(&m);
            // After the title.
            assert_eq!(ui.header[1].color, color, "{percent} {status}");
        }
    }

    /// Everywhere, the title is that of the page that is shown.
    #[test]
    fn names_the_page() {
        let pages = "[ui]\npages = one, two\nstatus_right = {page.title}\n\
            [page.one]\nitem = row | Page | {page.title}\n[page.two]\nitem = text | b";
        let (mut ui, m) = changed(pages, (320, 240));
        for name in ["one", "two", "one"] {
            ui.refresh(&m);
            assert_eq!(ui.page_name(), name);
            assert_eq!(ui.view.expand(&m, "{page.title}").0.to_lowercase(), name);
            ui.turn_page(1, &m, false);
        }
    }

    #[test]
    fn slides_and_goes_dark() {
        let size = (172, 320);
        // Without the clock, which can go on during the test.
        let (mut ui, m) = changed("[ui]\nstatus_right =\n", size);
        demo(&m, 1, Supply::Battery);
        ui.refresh(&m);
        let mut out = Memory::new(size);
        ui.draw(&mut out).unwrap();
        let first = out.png();
        ui.turn_page(1, &m, true);
        std::thread::sleep(ui.setup.slide / 8);
        ui.draw(&mut out).unwrap();
        assert!(ui.is_moving() && out.png() != first);
        std::thread::sleep(ui.setup.slide);
        ui.draw(&mut out).unwrap();
        assert!(!ui.is_moving());
        ui.turn_page(-1, &m, false);
        ui.draw(&mut out).unwrap();
        assert!(out.png() == first);
        ui.set_dark(true);
        ui.draw(&mut out).unwrap();
        assert!(out.png() == Memory::new(size).png());
        ui.set_dark(false);
        ui.draw(&mut out).unwrap();
        assert!(out.png() == first);
    }

    /// With other settings, charts and the page stay as they are.
    #[test]
    fn goes_on() {
        let pages = "[ui]\npages = one, two\n[page.one]\nitem = chart | A | a\n\
            [page.two]\nitem = chart | B | b\nitem = chart | Long | b | 30\n";
        let (mut old, m) = changed(pages, (320, 240));
        for step in 0..5 {
            m.number("a", 1.0, 0, "");
            m.number("b", f64::from(step), 0, "");
            old.sample(&m, true);
        }
        old.refresh(&m);
        old.turn_page(1, &m, false);
        let pages = "[ui]\npages = zero, one, two\n[page.zero]\nitem = text | x\n\
            [page.one]\nitem = chart | Other | b\n[page.two]\nitem = chart | B | b | 9\n\
            item = chart | Long | b | 30";
        let (mut new, m) = changed(pages, (320, 240));
        new.go_on_from(old, &m);
        assert_eq!(new.page_name(), "two");
        let samples = |page: usize, item: usize| {
            let item: &page::Item = &new.setup.pages[page].items[item];
            item.history.as_ref().unwrap().samples.iter().flatten().sum::<f64>()
        };
        assert_eq!([samples(1, 0), samples(2, 0), samples(2, 1)], [10.0, 0.0, 10.0]);
        // The page is gone.
        let (mut last, m) = changed("[ui]\npages = one\n[page.one]\nitem = text | x", (320, 240));
        last.go_on_from(new, &m);
        assert_eq!(last.page_name(), "one");
    }

    /// The part that is shown stays when pages come or go.
    #[test]
    fn keeps_the_page() {
        let (mut ui, m) = ui((320, 240));
        demo(&m, 1, Supply::Battery);
        ui.refresh(&m);
        while ui.page_name() != "system" {
            ui.turn_page(1, &m, false);
        }
        let before = ui.page_count();
        for key in ["battery.percent", "battery.status", "battery.power", "battery.voltage"] {
            m.clear(key);
        }
        ui.refresh(&m);
        assert!(ui.page_count() < before);
        assert_eq!(ui.page_name(), "system");
    }
}
