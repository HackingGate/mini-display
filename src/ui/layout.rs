//! Places the items of the pages for whatever size the panel has: text grows
//! with it, wide panels get several columns, and items that do not fit move on
//! to a continuation page.
use super::draw::{Area, Element, Shape};
use super::limits::Limits;
use super::page::{Align, Item, Kind, Page};
use super::template::{Inexact, MISSING, View};
use super::text::{Fonts, Line, Sizes, Style};
use super::theme::{Measures, Palette, Tint};
use crate::metrics::Metrics;
use crate::words::{BIT_RATES, Words};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long there has to be room before text gets larger or the header returns to
/// its size and to one line. Less room counts at once.
pub(super) const SETTLE: Duration = Duration::from_secs(5);

/// The header is a line of the title and room around it, and so is the strip.
const HEADER_ROOM: f64 = 5.0;
const STRIP_ROOM: f64 = 7.0;
/// Columns never split a page quite evenly.
const UNEVEN: f64 = 1.15;
/// How much of its width a column keeps where the gaps need room.
const NARROWED: f64 = 0.9;
/// Percent between two sizes that the text can have.
const STEP: i32 = 5;

/// Pixels that the case hides on each side.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct SafeArea {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

/// What is above the pages.
#[derive(Clone, Copy)]
pub struct Top {
    pub header: bool,
    pub strip: bool,
}

#[derive(Clone)]
pub struct Geometry {
    pub top: Top,
    pub area: Area,
    pub columns: i32,
    pub measures: Measures,
    scale: f64,
}

impl Geometry {
    /// None when the safe area leaves no room. `percent` enlarges the text.
    pub fn new(
        (width, height): (i32, i32),
        safe: SafeArea,
        percent: i64,
        top_parts: Top,
        measures: Measures,
    ) -> Option<Geometry> {
        // Text never touches the edge, even where the case hides nothing.
        let margin = (f64::from(width.min(height)) * measures.margin / 100.0) as i32;
        let (left, top) = (safe.left.max(margin), safe.top.max(margin));
        let w = width.saturating_sub(left).saturating_sub(safe.right.max(margin));
        let h = height.saturating_sub(top).saturating_sub(safe.bottom.max(margin));
        if w < 16 || h < 16 {
            return None;
        }
        let part = |shown, height| if shown { height } else { 0.0 };
        let above = part(top_parts.header, measures.title + HEADER_ROOM)
            + part(top_parts.strip, measures.strip + STRIP_ROOM);
        let (column, page) = (measures.column_width, measures.page_height);
        let needed = |c: i32| {
            let (c, gaps) = (f64::from(c), f64::from(c - 1));
            (column * c).max(column * NARROWED * c + measures.column_gap * gaps)
        };
        // As many columns as allow the largest text.
        let (mut scale, mut columns) = (0.0, 1);
        for c in 1..=measures.max_columns {
            let body = if c == 1 { page } else { page * UNEVEN / f64::from(c) };
            let fit = (f64::from(w) / needed(c)).min(f64::from(h) / (above + body));
            if fit > scale {
                (scale, columns) = (fit, c);
            }
        }
        // Text has a smallest size, and what is around it does not get much smaller.
        let least = f64::from(measures.min_text) / 20.0;
        scale = (scale.max(least) * percent as f64 / 100.0).clamp(least / 1.5, 12.0);
        // Text can also be enlarged: then the columns chosen
        // above can be too narrow for it.
        while columns > 1 && f64::from(w) < needed(columns) * scale * 0.99 {
            columns -= 1;
        }
        let area = Area::new(left, top, w, h);
        Some(Geometry { top: top_parts, area, columns, measures, scale })
    }

    /// A size in pixels, and at least `min`.
    fn px(&self, design: f64, min: i32) -> i32 {
        ((design * self.scale).round() as i32).max(min)
    }

    fn gutter(&self, columns: i32) -> i32 {
        if columns > 1 { self.px(self.measures.column_gap, 3) } else { 0 }
    }

    fn column_width(&self, columns: i32) -> i32 {
        ((self.area.w - self.gutter(columns) * (columns - 1)) / columns).max(1)
    }

    /// Where a column starts. The last one ends where the page does: pixels that cannot be
    /// shared by all columns are between them.
    fn column_left(&self, column: i32, columns: i32) -> i32 {
        column * (self.area.w - self.column_width(columns)) / (columns - 1).max(1)
    }

    fn item_gap(&self) -> i32 {
        self.px(self.measures.item_gap, 1)
    }

    /// The same with each size that the text of the pages can have, and the number
    /// of the one that is as large as here.
    pub fn steps(&self) -> (Vec<Geometry>, usize) {
        let down = (100 - self.measures.shrink as i32) / STEP;
        let up = (self.measures.grow as i32 - 100) / STEP;
        let sized = |step| {
            let scale = self.scale * f64::from(100 + step * STEP) / 100.0;
            Geometry { scale, ..self.clone() }
        };
        ((-down..=up).map(sized).collect(), down as usize)
    }

    /// The narrowest column of a page with a large number.
    pub fn narrowest(&self, columns: i32) -> i32 {
        self.column_width(self.columns.max(columns))
    }

    /// Large numbers have to fit into a column of this `width`.
    pub fn sizes(&self, fonts: &Fonts, words: &Words, width: i32) -> Sizes {
        let (m, least) = (&self.measures, self.measures.min_text);
        let mut sizes = Sizes {
            small: self.px(m.caption, least - 1),
            body: self.px(m.text, least),
            big: self.px(m.big, least * 5 / 3),
            title: self.px(m.title, least),
        };
        // Enlarged, a rate and its unit can be wider than a column. The body
        // font is not set yet, and its bold is no narrower.
        let units = BIT_RATES.iter().map(|unit| fonts.bold_width(words.say(unit), sizes.body));
        let unit = units.max().unwrap_or(0) + sizes.body;
        let room = width - unit - 2 * self.px(5.0, 2);
        while sizes.big > sizes.body && fonts.bold_width("88.8", sizes.big) > room {
            sizes.big -= 1;
        }
        sizes
    }
}

/// One item, placed at 0, 0 until its column is known.
struct Cell {
    kind: Kind,
    h: i32,
    elements: Vec<Element>,
    /// Text that reaches out of the column.
    cut: Vec<String>,
    /// Whether a value is beyond its limit.
    alert: bool,
}

/// What is below the header at a time: one page of the configuration, or a part
/// of one that did not fit.
pub struct Screen {
    pub page: usize,
    pub part: usize,
    pub elements: Vec<Element>,
    /// Whether a value on it is beyond its limit.
    pub alert: bool,
    /// What does not fit, for messages.
    pub problems: Vec<String>,
}

/// The right side of the header.
pub struct Status {
    pub elements: Vec<Element>,
    pub width: i32,
}

pub struct Layout<'a> {
    pub fonts: &'a Fonts,
    pub geometry: &'a Geometry,
    pub colors: &'a Palette,
    pub limits: &'a Limits,
    pub metrics: &'a Metrics,
    pub view: &'a View,
    /// The right side of the header is below the title.
    pub status_stacked: bool,
    /// The number of the sizes that the header has.
    pub header_step: usize,
    /// The sizes that the text of the pages can have.
    pub steps: &'a [Geometry],
    /// The number of the one in `geometry`.
    pub step: usize,
}

/// The pages as they would be with some size of the text.
struct Trial {
    step: usize,
    /// The columns of each page.
    pages: Vec<Vec<Vec<Cell>>>,
    screens: usize,
    /// How many texts there are, which are more when some have to wrap.
    lines: usize,
    /// How much does not fit.
    faults: usize,
}

/// The size of the text that suited the pages last, so that it does not change
/// with every value.
pub struct Fit {
    /// Which items of each page are shown.
    shown: Vec<Vec<bool>>,
    /// The largest size that has been as good on every refresh since then.
    pub(super) grow: Option<(usize, Instant)>,
    step: usize,
    screens: usize,
    lines: usize,
    faults: usize,
}

impl Layout<'_> {
    fn expand(&self, template: &str) -> (String, bool) {
        self.view.expand(self.metrics, template)
    }

    fn text(&self, line: Rc<Line>, x: i32, y: i32, tint: Tint) -> Element {
        let h = self.fonts.height(line.style);
        let baseline = y + h - self.fonts.below(line.style);
        let area = Area::new(x, y, line.width, h);
        let shape = Shape::Text { line, x, baseline };
        Element { area, color: tint.rgb, opacity: tint.opacity, shape }
    }

    /// Adds wrapped text and returns where it ends.
    fn block(
        &self,
        to: &mut Vec<Element>,
        text: &str,
        (style, align): (Style, Align),
        y: i32,
        w: i32,
        tint: Tint,
    ) -> i32 {
        let mut y = y;
        for line in self.fonts.wrap(text, style, w) {
            let x = aligned(align, line.width, w);
            to.push(self.text(line, x, y, tint));
            y += self.fonts.height(style);
        }
        y
    }

    /// Whether all metrics of an optional item have values.
    fn available(&self, item: &Item) -> bool {
        let complete = |i| self.expand(item.arg(i)).1;
        match item.kind {
            _ if !item.optional => true,
            Kind::Big | Kind::Bar | Kind::Chart => self.metrics.get(item.arg(1)).is_some(),
            Kind::Bars => !self.metrics.matching(item.arg(1)).is_empty(),
            Kind::Row => complete(0) && complete(1),
            Kind::Text | Kind::Caption | Kind::Code => complete(0),
            Kind::Line | Kind::Break => true,
        }
    }

    /// Whether the item shows a value that is beyond its limit.
    fn is_alert(&self, item: &Item) -> bool {
        let (limits, m) = (self.limits, self.metrics);
        match item.kind {
            Kind::Big | Kind::Bar | Kind::Chart => limits.exceeded(m, item.arg(1)),
            Kind::Bars => m.matching(item.arg(1)).iter().any(|key| limits.exceeded(m, key)),
            Kind::Row => limits.exceeded_in(m, item.arg(1)),
            Kind::Text | Kind::Caption => limits.exceeded_in(m, item.arg(0)),
            Kind::Line | Kind::Break | Kind::Code => false,
        }
    }

    /// The color of its own that the item has: for its value, or for all of it
    /// if it has none.
    fn tint(&self, item: &Item, alert: bool) -> Option<Tint> {
        let (limits, m) = (self.limits, self.metrics);
        let by_value = || match item.kind {
            Kind::Big | Kind::Bar | Kind::Chart => limits.tint(m, item.arg(1)),
            Kind::Row => limits.tint_in(m, item.arg(1)),
            Kind::Text | Kind::Caption => limits.tint_in(m, item.arg(0)),
            Kind::Line | Kind::Break | Kind::Bars | Kind::Code => None,
        };
        alert.then_some(self.colors.alert).or_else(by_value).or(item.options.color)
    }

    fn cell(&self, item: &mut Item, w: i32, room: i32, left: i32, lines: &mut usize) -> Cell {
        let g = self.geometry;
        let alert = self.is_alert(item);
        let (c, own, options) = (self.colors, self.tint(item, alert), item.options);
        let value_tint = own.unwrap_or(c.foreground);
        let (kind, elements, cut) = (item.kind, Vec::new(), Vec::new());
        let mut cell = Cell { kind, h: 0, elements, cut, alert };
        let to = &mut cell.elements;
        let shape = |y, h, tint: Tint, shape| Element {
            area: Area::new(0, y, w, h),
            color: tint.rgb,
            opacity: tint.opacity,
            shape,
        };
        let text = |i| self.expand(item.arg(i)).0;
        cell.h = match item.kind {
            Kind::Big => self.big(item, w, value_tint, to, &mut cell.cut),
            Kind::Text | Kind::Caption => {
                let (style, usual) = match item.kind {
                    Kind::Text => (Style::Body, c.foreground),
                    _ => (Style::Small, c.caption),
                };
                let look = (options.size.unwrap_or(style), options.align);
                let (text, tint) = (text(0), own.unwrap_or(usual));
                match self.scroll(&text, look.0, 0, w, tint).filter(|_| options.scroll) {
                    Some(line) => {
                        to.push(line);
                        self.fonts.height(look.0)
                    }
                    None => self.block(to, &text, look, 0, w, tint),
                }
            }
            Kind::Row => {
                let value = text(1);
                self.row(item, &value, w, value_tint, to, lines)
            }
            Kind::Bar => {
                let value = self.expand(&format!("{{{}}}", item.arg(1))).0;
                let y = self.row(item, &value, w, value_tint, to, lines) + g.px(2.0, 1);
                let h = g.px(options.height.unwrap_or(g.measures.bar), 4);
                let ends = if g.measures.round_bars { Shape::Pill } else { Shape::Rect };
                to.push(shape(y, h, c.track, ends.clone()));
                let value = self.metrics.num(item.arg(1));
                let place = value.map_or(0.0, |v| item.range.place(v, &[]));
                let mut lit = shape(y, h, own.unwrap_or(c.bar), ends);
                lit.area.w = (f64::from(w) * place) as i32;
                if lit.area.w > 0 {
                    // A round one is never narrower than a circle.
                    if g.measures.round_bars {
                        lit.area.w = lit.area.w.max(h);
                    }
                    to.push(lit);
                }
                y + h
            }
            Kind::Bars => {
                let mut y = 0;
                if !item.arg(0).is_empty() {
                    y = self.row(item, "", w, value_tint, to, lines) + g.px(2.0, 1);
                }
                let h = g.px(options.height.unwrap_or(g.measures.chart), 8);
                let names = self.metrics.matching(item.arg(1));
                let n = names.len().max(1) as i32;
                let gap = match w / n {
                    each @ 8.. => g.px(3.0, 1).min(each / 2),
                    3.. => 1,
                    _ => 0,
                };
                for (i, name) in (0..).zip(&names) {
                    let (left, right) = (i * (w + gap) / n, (i + 1) * (w + gap) / n - gap);
                    let part = |y, h, tint: Tint| Element {
                        area: Area::new(left, y, (right - left).max(1), h),
                        color: tint.rgb,
                        opacity: tint.opacity,
                        shape: Shape::Rect,
                    };
                    let value = self.metrics.num(name);
                    let lit = value.map_or(0.0, |v| item.range.place(v, &[]) * f64::from(h));
                    let lit = lit.round() as i32;
                    let alert = self.limits.exceeded(self.metrics, name);
                    let tint = alert.then_some(c.alert);
                    let tint = tint.or_else(|| self.limits.tint(self.metrics, name));
                    to.push(part(y, h, c.track));
                    if lit > 0 {
                        to.push(part(y + h - lit, lit, tint.or(options.color).unwrap_or(c.bar)));
                    }
                }
                y + h
            }
            Kind::Code => {
                // A code with a wrong value would look like any other.
                let code = match self.view.exact(self.metrics, item.arg(0)) {
                    Ok(text) => item.code(&text),
                    Err(Inexact::Cut) => None,
                    Err(Inexact::Missing) => {
                        let look = (Style::Body, options.align);
                        cell.h = self.block(to, MISSING, look, 0, w, c.foreground);
                        return cell;
                    }
                };
                let side = |most: i32| code.as_ref().map(|c| c.side(most.min(room).min(w)));
                let side = match options.height {
                    Some(height) => side(g.px(height, 1)),
                    // A dense code gets the whole page rather than being unreadable.
                    None => side(left)
                        .filter(|side| code.as_ref().is_some_and(|c| c.is_readable(*side)))
                        .or(side(room)),
                };
                match side.zip(code) {
                    Some((side @ 1.., code)) => {
                        let area = Area::new(aligned(options.align, side, w), 0, side, side);
                        let shape = Shape::Code { code, side };
                        to.push(Element { area, color: 0, opacity: 1.0, shape });
                        side
                    }
                    // The text can be a secret, and has no place in a message.
                    _ => {
                        cell.cut.push("qr".to_owned());
                        0
                    }
                }
            }
            Kind::Chart => {
                let mut y = 0;
                if !item.arg(0).is_empty() {
                    let value = self.expand(&format!("{{{}}}", item.arg(1))).0;
                    y = self.row(item, &value, w, value_tint, to, lines) + g.px(2.0, 1);
                }
                let h = g.px(options.height.unwrap_or(g.measures.chart), 20);
                to.push(shape(y + h - 1, 1, c.line, Shape::Rect));
                let samples = item.history.as_ref().map_or(&[][..], |h| &h.samples);
                let height = |v| (item.range.place(v, samples) * 950.0) as i32;
                let points = samples.iter().map(|v| v.map(height)).collect();
                let stroke = g.px(g.measures.chart_line, 1);
                let curve = Shape::Chart { points, stroke };
                to.push(shape(y, h, own.unwrap_or(c.chart), curve));
                y + h
            }
            Kind::Line => {
                to.push(shape(0, 1, own.unwrap_or(c.line), Shape::Rect));
                1
            }
            Kind::Break => 0,
        };
        cell
    }

    /// Text that is too wide for one line, as a line that scrolls.
    fn scroll(&self, text: &str, style: Style, y: i32, w: i32, tint: Tint) -> Option<Element> {
        let line = Some(self.fonts.line(text, style)).filter(|line| line.width > w)?;
        let h = self.fonts.height(style);
        let baseline = y + h - self.fonts.below(style);
        let shape = Shape::Scroll { line, baseline, moved: 0, gap: 2 * h };
        let area = Area::new(0, y, w, h);
        Some(Element { area, color: tint.rgb, opacity: tint.opacity, shape })
    }

    /// An icon or caption, a large number and its unit, all on one baseline.
    fn big(
        &self,
        item: &Item,
        w: i32,
        tint: Tint,
        to: &mut Vec<Element>,
        cut: &mut Vec<String>,
    ) -> i32 {
        let (g, c, fonts) = (self.geometry, self.colors, self.fonts);
        let (value, unit) = self
            .metrics
            .get(item.arg(1))
            .map_or_else(|| (MISSING.to_owned(), String::new()), |m| self.view.shown(&m));
        let h =
            (fonts.height(Style::Big) - g.px(6.0, 2)).max(fonts.height(Style::Body) + g.px(4.0, 1));
        let baseline = h - fonts.below(Style::Big);
        let (mut x, first, mut width) = (0, to.len(), 0);
        for (text, style, raise, color) in [
            (self.expand(item.arg(0)).0, Style::Body, g.px(4.0, 1), c.lead),
            (value, Style::Big, 0, tint),
            (unit, Style::Body, 0, c.unit),
        ] {
            let line = fonts.line(&text, style);
            let end = x + line.width;
            let y = baseline - raise - (fonts.height(style) - fonts.below(style));
            to.push(self.text(line, x, y, color));
            if end > w {
                cut.push(text.clone());
            }
            x = if text.is_empty() { x } else { end + g.px(5.0, 2) };
            width = if text.is_empty() { width } else { end };
        }
        let shift = aligned(item.options.align, width, w);
        let moved: Vec<_> = to.drain(first..).map(|e| e.moved(shift, 0)).collect();
        to.extend(moved);
        h
    }

    /// A caption on the left and a value on the right, or below when both do not
    /// fit. Returns the height.
    fn row(
        &self,
        item: &Item,
        value: &str,
        w: i32,
        tint: Tint,
        to: &mut Vec<Element>,
        lines: &mut usize,
    ) -> i32 {
        let (c, fonts) = (self.colors, self.fonts);
        let caption = self.expand(item.arg(0)).0;
        let left = fonts.line(&caption, Style::Small);
        let right = fonts.line(value, Style::Body);
        if left.width + self.geometry.px(6.0, 3) + right.width > w {
            // Count the extra line only in the trial that needs it.
            *lines += 1;
            let y = self.block(to, &caption, (Style::Small, Align::Left), 0, w, c.caption);
            let line = self.scroll(value, Style::Body, y, w, tint);
            if let Some(line) = line.filter(|_| item.options.scroll) {
                to.push(line);
                return y + fonts.height(Style::Body);
            }
            return self.block(to, value, (Style::Body, Align::Left), y, w, tint);
        }
        let (small, body) = (fonts.height(Style::Small), fonts.height(Style::Body));
        let h = small.max(body);
        let x = w - right.width;
        to.push(self.text(left, 0, (h - small) / 2, c.caption));
        to.push(self.text(right, x, (h - body) / 2, tint));
        h
    }

    /// Where the page starts, below the header and the strip.
    pub fn body_top(&self) -> i32 {
        let g = self.geometry;
        let strip = if g.top.strip { g.px(2.0, 1) + g.px(g.measures.strip, 2) } else { 0 };
        let gap = if g.top.header || g.top.strip { g.px(7.0, 2) } else { 0 };
        self.header_height() + strip + gap
    }

    fn header_height(&self) -> i32 {
        if !self.geometry.top.header {
            return 0;
        }
        let lines = if self.status_stacked { 2 } else { 1 };
        self.fonts.height_at(self.header_step, Style::Title) * lines
    }

    /// Room between the title and the right side.
    pub fn title_gap(&self) -> i32 {
        self.geometry.px(6.0, 3)
    }

    /// The strip has one segment per screen; the one of the current is lit. Those
    /// with a value beyond its limit have the color of alerts.
    pub fn strip(&self, screens: &[Screen], current: usize) -> impl Iterator<Item = Element> {
        let g = self.geometry;
        let (y, h, gap) =
            (self.header_height() + g.px(2.0, 1), g.px(g.measures.strip, 2), g.px(3.0, 1));
        let (n, room) = (screens.len() as i32, g.area.w + gap);
        let c = self.colors;
        let (left, top) = (g.area.x, g.area.y + y);
        screens.iter().zip(0..n).map(move |(screen, i)| {
            let (from, to) = (room * i / n, room * (i + 1) / n - gap);
            let tint = match (screen.alert, i == current as i32) {
                (true, true) => c.alert,
                (true, false) => c.strip_alert,
                (false, true) => c.strip,
                (false, false) => c.track,
            };
            let area = Area::new(left + from, top, (to - from).max(1), h);
            Element { area, color: tint.rgb, opacity: tint.opacity, shape: Shape::Rect }
        })
    }

    pub fn title(&self, text: &str, room: i32) -> Element {
        let line = self.fonts.elide(text, Style::Title, room);
        self.text(line, self.geometry.area.x, self.geometry.area.y, self.colors.title)
    }

    /// The right side of the header, where each metric can have a color.
    pub fn status(&self, template: &str) -> Status {
        let (fonts, c) = (self.fonts, self.colors);
        // One line, so that a color does not move any letters.
        let (mut text, mut parts) = (String::new(), Vec::<(usize, Tint)>::new());
        for part in self.view.parts(self.metrics, template).0 {
            let tint = part.key.and_then(|key| self.status_tint(key)).unwrap_or(c.foreground);
            text += &part.text;
            match parts.last_mut() {
                Some((end, last)) if *last == tint => *end = text.len(),
                _ => parts.push((text.len(), tint)),
            }
        }
        let line = fonts.line(&text, Style::Title);
        let width = line.width;
        let area = self.geometry.area;
        // Beside the title, or below it.
        let y = area.y + if self.status_stacked { fonts.height(Style::Title) } else { 0 };
        let (mut elements, mut start) = (Vec::new(), 0);
        for (end, tint) in parts {
            if !text[start..end].trim().is_empty() {
                let part = Fonts::part(&line, start..end);
                elements.push(self.text(part, area.right() - width, y, tint));
            }
            start = end;
        }
        Status { elements, width }
    }

    /// The color that `[tint]` has for a metric, unless it is beyond its limit.
    fn status_tint(&self, key: &str) -> Option<Tint> {
        let tint = self.limits.tint(self.metrics, key)?;
        let alert = self.limits.exceeded(self.metrics, key);
        Some(if alert { self.colors.alert } else { tint })
    }

    /// The screens that the pages of the configuration take.
    pub fn screens(&self, pages: &mut [Page], fit: &mut Option<Fit>) -> Vec<Screen> {
        let is_content = |item: &Item| !matches!(item.kind, Kind::Line | Kind::Break);
        let shown = pages.iter().map(|page| {
            let shown: Vec<bool> = page.items.iter().map(|item| self.available(item)).collect();
            let any = page.items.iter().zip(&shown).any(|(item, shown)| *shown && is_content(item));
            if any { shown } else { Vec::new() }
        });
        let shown: Vec<Vec<bool>> = shown.collect();
        let (found, grow) = self.fitting(pages, &shown, fit.take());
        self.fonts.use_step(self.step);
        let Trial { step, screens, lines, faults, .. } = found;
        *fit = Some(Fit { shown, step, screens, lines, faults, grow });
        let all = pages.iter().zip(found.pages).enumerate();
        all.flat_map(|(i, (page, columns))| self.arrange(i, page, step, columns)).collect()
    }

    /// The pages with the text that suits them, which is the largest with which
    /// they need the fewest screens, and a larger size that is waited for. With
    /// the same items the text gets smaller at once, but larger only when that
    /// size has been as good for a while: values change all the time.
    fn fitting(
        &self,
        pages: &mut [Page],
        shown: &[Vec<bool>],
        last: Option<Fit>,
    ) -> (Trial, Option<(usize, Instant)>) {
        let mut most = self.steps.len() - 1;
        if let Some(fit) = last.filter(|fit| fit.shown == shown) {
            let same = self.attempt(pages, shown, fit.step);
            let is_fewer = same.screens < fit.screens;
            let is_same =
                same.screens == fit.screens && same.lines <= fit.lines && same.faults <= fit.faults;
            if is_fewer || is_same {
                let (to, since) = fit.grow.unwrap_or((most, Instant::now()));
                let larger = self.larger(pages, shown, &same, to, fit.grow.is_some());
                // What it is compared with stays, so that it does not get stricter
                // each time a value is short.
                let held = |same| match is_fewer {
                    true => same,
                    false => Trial { lines: fit.lines, faults: fit.faults, ..same },
                };
                return match larger {
                    Some(larger) if since.elapsed() >= SETTLE => (larger, None),
                    Some(larger) => (held(same), Some((larger.step, since))),
                    None => (held(same), None),
                };
            }
            most = fit.step;
        }
        let mut best = self.attempt(pages, shown, self.step.min(most));
        let least = self.attempt(pages, shown, 0);
        if least.screens < best.screens {
            let fewest = least.screens;
            let mut between = (1..best.step).rev().map(|step| self.attempt(pages, shown, step));
            return (between.find(|trial| trial.screens <= fewest).unwrap_or(least), None);
        }
        for step in best.step + 1..=most {
            let larger = self.attempt(pages, shown, step);
            let is_as_good = larger.screens <= best.screens
                && larger.lines <= best.lines
                && larger.faults <= best.faults;
            if step > self.step && !is_as_good {
                break;
            }
            best = larger;
        }
        (best, None)
    }

    /// The largest size above that of `same`, up to `to`, with which the pages
    /// are as good. One that was `found` before is tried first.
    fn larger(
        &self,
        pages: &mut [Page],
        shown: &[Vec<bool>],
        same: &Trial,
        to: usize,
        found: bool,
    ) -> Option<Trial> {
        // Up to the usual size, the text is only smaller to save screens.
        let fits = |trial: &Trial| {
            let is_clean = trial.lines <= same.lines && trial.faults <= same.faults;
            trial.screens <= same.screens && (trial.step <= self.step || is_clean)
        };
        let mut larger = (same.step + 1..=to).map(|step| self.attempt(pages, shown, step));
        if found { larger.rfind(fits) } else { larger.take_while(fits).last() }
    }

    /// The pages with the text of some step, not yet in their places.
    fn attempt(&self, pages: &mut [Page], shown: &[Vec<bool>], step: usize) -> Trial {
        let at = Layout { geometry: &self.steps[step], step, ..*self };
        self.fonts.use_step(step);
        let room = self.geometry.area.h - self.body_top();
        // What is enlarged leaves some of the room to the gaps.
        let g = at.geometry;
        let gap = if step > self.step { 2 * g.item_gap() } else { g.item_gap() };
        let mut trial = Trial { step, pages: Vec::new(), screens: 0, lines: 0, faults: 0 };
        for (page, shown) in pages.iter_mut().zip(shown) {
            // A page can have other columns than the text was made for.
            let count = page.columns.unwrap_or(self.geometry.columns);
            let w = self.geometry.column_width(count);
            let shown = page.items.iter_mut().zip(shown).filter(|(_, shown)| **shown);
            let mut items: Vec<_> = shown.map(|(item, _)| (item, None)).collect();
            // QR codes come last, because they get the height that the others leave.
            let codes = items.iter().filter(|(item, _)| item.kind == Kind::Code).count() as i32;
            let mut left = room;
            for (item, cell) in items.iter_mut().filter(|(item, _)| item.kind != Kind::Code) {
                let made = at.cell(item, w, room, room, &mut trial.lines);
                left -= made.h + gap_after(made.kind, gap);
                *cell = Some(made);
            }
            // With several columns, the others can be beside them.
            left = if count > 1 && left > 0 { room } else { left / codes.max(1) - gap };
            let mut cells = Vec::new();
            for (item, cell) in items {
                let cell = cell.unwrap_or_else(|| at.cell(item, w, room, left, &mut trial.lines));
                trial.lines += cell.elements.iter().map(Element::lines).sum::<usize>();
                cells.extend(pieces(cell, room));
            }
            let faults = cells.iter().map(|c| c.cut.len() + usize::from(c.h > room));
            trial.faults += faults.sum::<usize>();
            let columns = split(cells, count, room, gap);
            trial.screens += columns.len().div_ceil(count as usize);
            trial.pages.push(columns);
        }
        trial
    }

    fn arrange(
        &self,
        number: usize,
        page: &Page,
        step: usize,
        columns: Vec<Vec<Cell>>,
    ) -> Vec<Screen> {
        let count = page.columns.unwrap_or(self.geometry.columns);
        let mut screens: Vec<Screen> = Vec::new();
        let centered = columns.iter().flatten().any(|cell| cell.kind == Kind::Code);
        for (i, column) in columns.into_iter().enumerate() {
            let place = i as i32 % count;
            if place == 0 {
                screens.push(Screen {
                    page: number,
                    part: screens.len(),
                    elements: Vec::new(),
                    alert: false,
                    problems: Vec::new(),
                });
            }
            if let Some(screen) = screens.last_mut() {
                let g = &self.steps[step];
                self.place(
                    column,
                    self.geometry.column_left(place, count),
                    centered,
                    g,
                    &page.name,
                    screen,
                );
            }
        }
        screens
    }

    /// Places one column, spreading free height between its cells. On a page with a QR code,
    /// which can be as wide as there is room and not grow any more, it is `centered`: some of
    /// that height is above and below.
    fn place(
        &self,
        column: Vec<Cell>,
        x: i32,
        centered: bool,
        g: &Geometry,
        name: &str,
        screen: &mut Screen,
    ) {
        let top = self.body_top();
        let room = g.area.h - top;
        let but_last = &column[..column.len().saturating_sub(1)];
        let gaps = but_last.iter().filter(|c| gap_after(c.kind, g.item_gap()) > 0).count() as i32;
        let used = column.iter().map(|c| c.h).sum::<i32>() + gaps * g.item_gap();
        let free = (room - used).max(0);
        let most = g.px(g.measures.item_spread, 0);
        // How much is spread, over how many places. Each ends at its part of the whole, so that
        // pixels which cannot be shared by all are not left at the end.
        let has_code = column.iter().any(|cell| cell.kind == Kind::Code);
        let (spread, places) =
            if has_code { (free, gaps + 2) } else { (free.min(gaps * most), gaps.max(1)) };
        let until = |place: i32| spread * place / places;
        let (mut y, mut passed) = match has_code {
            true => (until(1), 1),
            false => (if centered { (free - spread) / 2 } else { 0 }, 0),
        };
        for cell in column {
            screen.alert |= cell.alert;
            for text in &cell.cut {
                screen.problems.push(format!("page {name}: \"{text}\" is cut off"));
            }
            if y + cell.h > room {
                screen.problems.push(format!("page {name}: an item is taller than the page"));
            }
            let gap = gap_after(cell.kind, g.item_gap());
            let (dx, dy) = (g.area.x + x, g.area.y + top + y);
            screen.elements.extend(cell.elements.into_iter().map(|e| e.moved(dx, dy)));
            y += cell.h;
            if gap > 0 {
                y += gap + until(passed + 1) - until(passed);
                passed += 1;
            }
        }
    }
}

/// Text that is higher than a whole page, in parts that are not.
fn pieces(mut cell: Cell, room: i32) -> Vec<Cell> {
    let line = cell.elements.first().map_or(0, |line| line.area.h);
    let is_text = matches!(cell.kind, Kind::Text | Kind::Caption);
    if !is_text || cell.h <= room || line <= 0 || line > room {
        return vec![cell];
    }
    let (kind, alert) = (cell.kind, cell.alert);
    let mut lines = std::mem::take(&mut cell.elements).into_iter().peekable();
    let mut parts = Vec::new();
    while let Some(top) = lines.peek().map(|line| line.area.y) {
        let some = lines.by_ref().take((room / line) as usize);
        let elements: Vec<_> = some.map(|line| line.moved(0, -top)).collect();
        let h = elements.len() as i32 * line;
        parts.push(Cell { kind, h, elements, cut: Vec::new(), alert });
    }
    parts
}

/// A caption belongs to what follows it: they stay close and together.
fn gap_after(kind: Kind, item_gap: i32) -> i32 {
    if kind == Kind::Caption { 0 } else { item_gap }
}

/// Distributes cells over as many columns as they need, `count` on each screen.
fn split(cells: Vec<Cell>, count: i32, room: i32, item_gap: i32) -> Vec<Vec<Cell>> {
    let total: i32 = cells.iter().map(|c| c.h + gap_after(c.kind, item_gap)).sum();
    let even = total / count;
    let is_last = |column: usize| (column as i32 + 1) % count == 0;
    let screens = |columns: &[Range<usize>]| columns.len().div_ceil(count as usize);
    let filled = fill(&cells, room, item_gap, |_, _| false);
    // Several columns share the items evenly instead of filling the first, unless
    // the page says where they end.
    let columns = if cells.iter().any(|c| c.kind == Kind::Break) {
        filled
    } else {
        let half_over = |column, next: Range<i32>| {
            !is_last(column) && next.start + (next.end - next.start) / 2 > even
        };
        let shared = fill(&cells, room, item_gap, half_over);
        if screens(&shared) > screens(&filled) {
            // Too much was left for the last column: the lowest height will do
            // that needs no other screen.
            let most = screens(&filled) * count as usize;
            let up_to = |h| fill(&cells, room, item_gap, |_, next| next.end > h);
            (even..room).map(up_to).find(|columns| columns.len() <= most).unwrap_or(filled)
        } else {
            shared
        }
    };
    let mut cells: Vec<_> = cells.into_iter().map(Some).collect();
    let take = |column: Range<usize>| cells[column].iter_mut().filter_map(Option::take).collect();
    columns.into_iter().map(take).collect()
}

/// The cells of each column. One ends where the page is full, at a break, and
/// where `is_full` says so of its number and of what the next item would take.
fn fill(
    cells: &[Cell],
    room: i32,
    item_gap: i32,
    is_full: impl Fn(usize, Range<i32>) -> bool,
) -> Vec<Range<usize>> {
    let mut columns = Vec::new();
    let mut start = 0;
    while start < cells.len() {
        if matches!(cells[start].kind, Kind::Line | Kind::Break) {
            start += 1; // separates nothing at the top
            continue;
        }
        let (mut end, mut y) = (start, 0);
        while end < cells.len() && cells[end].kind != Kind::Break {
            let last = with_caption(cells, end, room, item_gap);
            let above = &cells[end..last];
            let top = y + above.iter().map(|c| c.h + gap_after(c.kind, item_gap)).sum::<i32>();
            let bottom = top + cells[last].h;
            if end > start && (bottom > room || is_full(columns.len(), top..bottom)) {
                break;
            }
            y = bottom + gap_after(cells[last].kind, item_gap);
            end = last + 1;
        }
        let mut shown = start..end;
        while end < cells.len() && shown.len() > 1 && cells[shown.end - 1].kind == Kind::Line {
            shown.end -= 1;
        }
        columns.push(shown);
        start = end;
    }
    columns
}

/// The item that the caption at `at` belongs to, if there is room for both.
/// Others are on their own, and so are captions that another one follows.
fn with_caption(cells: &[Cell], at: usize, room: i32, item_gap: i32) -> usize {
    let next = (at + 1..cells.len()).find(|i| cells[*i].kind != Kind::Line);
    let Some(next) = next.filter(|_| cells[at].kind == Kind::Caption) else { return at };
    let above: i32 = cells[at..next].iter().map(|c| c.h + gap_after(c.kind, item_gap)).sum();
    let is_other = !matches!(cells[next].kind, Kind::Caption | Kind::Break);
    if is_other && above + cells[next].h <= room { next } else { at }
}

/// Where something of this width starts in the room it has.
fn aligned(align: Align, width: i32, room: i32) -> i32 {
    let free = (room - width).max(0);
    match align {
        Align::Left => 0,
        Align::Center => free / 2,
        Align::Right => free,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn measures() -> Measures {
        let mut config = Config::default();
        let defaults = concat!(env!("CARGO_MANIFEST_DIR"), "/data/default.ini");
        config.load(std::path::Path::new(defaults)).unwrap();
        Measures::new(&config)
    }

    #[test]
    fn chooses_columns() {
        let none = SafeArea::default();
        let all = Top { header: true, strip: true };
        let columns = |w, h| Geometry::new((w, h), none, 100, all, measures()).unwrap().columns;
        assert_eq!(columns(172, 320), 1);
        assert_eq!(columns(320, 172), 2);
        assert_eq!(columns(1024, 300), 3);
        // However wide the gaps are, columns keep room for their text.
        for column_gap in [0.0, 14.0, 60.0, 200.0] {
            let measures = Measures { column_gap, ..measures() };
            let g = Geometry::new((320, 172), none, 100, all, measures).unwrap();
            let least = g.px(measures.column_width * NARROWED, 0) - 1;
            assert!(g.column_width(g.columns) >= least, "{column_gap}");
        }
        for (side, left) in [(20, 10), (100, i32::MAX)] {
            let safe = SafeArea { left, ..none };
            assert!(Geometry::new((side, side), safe, 100, all, measures()).is_none());
        }
    }

    /// Always the same numbers, so that a failure can be repeated.
    struct Dice(u64);

    impl Dice {
        /// From 0 up to but not including `n`.
        fn roll(&mut self, n: i32) -> i32 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((self.0 >> 33) % n as u64) as i32
        }
    }

    type Item = (Kind, i32);

    /// What is wrong with how a page is split.
    fn faults(page: &[Item], count: i32, room: i32, gap: i32) -> Vec<&'static str> {
        let cell = |(i, (kind, h)): (usize, &Item)| Cell {
            kind: *kind,
            h: *h,
            elements: Vec::new(),
            cut: vec![i.to_string()],
            alert: false,
        };
        let cells = page.iter().enumerate().map(cell).collect();
        let columns: Vec<Vec<usize>> = split(cells, count, room, gap)
            .iter()
            .map(|column| column.iter().map(|c| c.cut[0].parse().unwrap()).collect())
            .collect();
        let kind = |i: usize| page[i].0;
        let is_content = |i: &usize| !matches!(kind(*i), Kind::Line | Kind::Break);
        let height = |items: &[usize]| {
            let gaps = items.split_last().map_or(&[][..], |(_, rest)| rest);
            let gaps: i32 = gaps.iter().map(|i| gap_after(kind(*i), gap)).sum();
            gaps + items.iter().map(|i| page[*i].1).sum::<i32>()
        };
        let mut wrong = Vec::new();
        let mut check = |is_right: bool, what| {
            if !is_right {
                wrong.push(what);
            }
        };
        let shown: Vec<usize> = columns.iter().flatten().copied().collect();
        check(shown.is_sorted_by(|a, b| a < b), "order");
        let content: Vec<usize> = shown.into_iter().filter(is_content).collect();
        check(content == (0..page.len()).filter(is_content).collect::<Vec<_>>(), "items");
        // What has to be moved to another column together with an item.
        let group = |first: usize| {
            let next = (first + 1..page.len()).find(|i| kind(*i) != Kind::Line);
            let next = next.filter(|i| !matches!(kind(*i), Kind::Caption | Kind::Break));
            let both = next.map(|next| (first..=next).collect::<Vec<_>>());
            both.filter(|both| kind(first) == Kind::Caption && height(both) <= room)
        };
        let has = |kinds: &[Kind]| page.iter().any(|(kind, _)| kinds.contains(kind));
        for (i, column) in columns.iter().enumerate() {
            check(column.iter().any(is_content), "empty column");
            check(column.len() < 2 || height(column) <= room, "too high");
            check(column.last().is_none_or(|last| group(*last).is_none()), "caption alone");
            if let Some(next) = columns.get(i + 1).filter(|_| count == 1 && !has(&[Kind::Break])) {
                let last = group(next[0]).map_or(next[0], |both| both[both.len() - 1]);
                // With the lines between them.
                let more: Vec<_> = (column[0]..=last).collect();
                check(height(&more) > room, "room left");
            }
        }
        // Filling each column needs the fewest of them.
        if !has(&[Kind::Break, Kind::Line, Kind::Caption]) {
            let (mut fewest, mut y) = (1, 0);
            for (_, h) in page {
                if y > 0 && y + h > room {
                    (fewest, y) = (fewest + 1, 0);
                }
                y += h + gap;
            }
            let screens = |columns: usize| columns.div_ceil(count as usize);
            check(screens(columns.len()) <= screens(fewest), "needless screen");
        }
        wrong
    }

    #[test]
    fn captions_in_a_row_are_shared() {
        let heights = |page: &[Item], count| {
            let cell = |(kind, h): &Item| Cell {
                kind: *kind,
                h: *h,
                elements: Vec::new(),
                cut: Vec::new(),
                alert: false,
            };
            let columns = split(page.iter().map(cell).collect(), count, 130, 5);
            columns.iter().map(Vec::len).collect::<Vec<_>>()
        };
        let notes = [(Kind::Caption, 10); 14];
        assert_eq!(heights(&notes[..12], 2), [6, 6]);
        assert_eq!(heights(&notes, 2), [7, 7]);
        // The last one goes with the row, which is on the next screen.
        assert_eq!(heights(&[&notes[..], &[(Kind::Row, 10)]].concat(), 1), [13, 2]);
        assert_eq!(heights(&[(Kind::Caption, 10), (Kind::Row, 50)], 2), [2]);
    }

    #[test]
    fn splits_random_pages() {
        let mut dice = Dice(1);
        let mut found = std::collections::BTreeMap::<_, (usize, String)>::new();
        for _ in 0..50_000 {
            let (count, room, gap) = (1 + dice.roll(4), 20 + dice.roll(200), dice.roll(12));
            let plain = dice.roll(3) == 0;
            let item = |_| match dice.roll(if plain { 6 } else { 10 }) {
                0..6 => (Kind::Row, 1 + dice.roll(60)),
                6 | 7 => (Kind::Caption, 1 + dice.roll(15)),
                8 => (Kind::Line, 1),
                _ => (Kind::Break, 0),
            };
            let page: Vec<Item> = (0..12).map(item).collect();
            let page = &page[..1 + dice.roll(12) as usize];
            for wrong in faults(page, count, room, gap) {
                let example = format!("{count} columns, {room} high, gap {gap}: {page:?}");
                let (times, shortest) = found.entry(wrong).or_insert((0, example.clone()));
                *times += 1;
                if example.len() < shortest.len() {
                    *shortest = example;
                }
            }
        }
        assert!(found.is_empty(), "{found:#?}");
    }
}
