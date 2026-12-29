//! Paints a list of shapes, but only where it differs from what was painted
//! before.
use super::code::Code;
use super::text::{Fonts, Ink, Line};
use crate::display::Output;
use std::io;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform,
};

/// Rows that are painted at a time: more would need more memory, fewer would
/// paint letters twice more often.
const BAND: i32 = 64;
/// How long text that scrolls stands still first, so that its start can be read.
const PAUSE: f32 = 1.5;
/// How many times its height such text moves in a second.
const SPEED: f32 = 2.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Area {
        Area { x, y, w: w.max(0), h: h.max(0) }
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    fn common(&self, other: &Area) -> Area {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = self.right().min(other.right());
        Area::new(x, y, right - x, self.bottom().min(other.bottom()) - y)
    }

    pub fn around(&self, other: &Area) -> Area {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let right = self.right().max(other.right());
        Area::new(x, y, right - x, self.bottom().max(other.bottom()) - y)
    }

    fn size(&self) -> i64 {
        i64::from(self.w) * i64::from(self.h)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Shape {
    Text {
        line: Rc<Line>,
        x: i32,
        baseline: i32,
    },
    Rect,
    /// A bar with round ends.
    Pill,
    /// Heights from 0 to 1000, or none where there is no sample.
    Chart {
        points: Vec<Option<i32>>,
        stroke: i32,
    },
    /// Text that is wider than its area, moved to the left and followed by itself.
    Scroll {
        line: Rc<Line>,
        baseline: i32,
        moved: i32,
        gap: i32,
    },
    /// A QR code in a square with this side.
    Code {
        code: Rc<Code>,
        side: i32,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub struct Element {
    pub area: Area,
    /// 0xRRGGBB
    pub color: u32,
    pub opacity: f32,
    pub shape: Shape,
}

impl Element {
    pub fn moved(mut self, dx: i32, dy: i32) -> Element {
        self.area.x += dx;
        self.area.y += dy;
        if let Shape::Text { x, baseline, .. } = &mut self.shape {
            *x += dx;
            *baseline += dy;
        }
        if let Shape::Scroll { baseline, .. } = &mut self.shape {
            *baseline += dy;
        }
        self
    }

    /// How much of the text on a page this is; what has to move counts twice.
    pub fn lines(&self) -> usize {
        match self.shape {
            Shape::Text { .. } => 1,
            Shape::Scroll { .. } => 2,
            _ => 0,
        }
    }

    pub fn scrolls(&self) -> bool {
        matches!(self.shape, Shape::Scroll { .. })
    }

    /// Where text that scrolls is so long after its page came.
    pub fn after(mut self, time: Duration) -> Element {
        let height = self.area.h;
        if let Shape::Scroll { line, moved, gap, .. } = &mut self.shape {
            let speed = height.max(1) as f32 * SPEED;
            *moved = way_after(time, (line.width + *gap) as f32, speed);
        }
        self
    }

    /// Everything the shape can touch. Letters may reach out of their line.
    fn reach(&self) -> Area {
        let more = match &self.shape {
            Shape::Text { .. } | Shape::Scroll { .. } => self.area.h / 3 + 1,
            Shape::Chart { stroke, .. } => *stroke,
            _ => 0,
        };
        let a = &self.area;
        Area::new(a.x - more, a.y - more, a.w + 2 * more, a.h + 2 * more)
    }
}

/// How far text has moved that starts again after so many pixels.
fn way_after(time: Duration, way: f32, speed: f32) -> i32 {
    // After days, an f32 has no room for parts of a second.
    let into = time.as_secs_f64() % f64::from(PAUSE + way / speed);
    ((into as f32 - PAUSE).max(0.0) * speed) as i32
}

/// A part of the screen whose shapes stay inside it.
#[derive(Clone, PartialEq, Debug)]
pub struct Layer {
    pub clip: Area,
    pub elements: Vec<Element>,
}

/// Where two states of a layer differ, as areas that do not overlap.
fn damage(old: Option<&Layer>, new: &Layer) -> Vec<Area> {
    let Some(old) = old.filter(|old| old.clip == new.clip) else { return vec![new.clip] };
    let gone = old.elements.iter().filter(|e| !new.elements.contains(e));
    let added = new.elements.iter().filter(|e| !old.elements.contains(e));
    let mut areas: Vec<Area> = Vec::new();
    for element in gone.chain(added) {
        let mut area = element.reach().common(&new.clip);
        if area.is_empty() {
            continue;
        }
        // Areas close to each other are painted as one.
        while let Some(i) = areas.iter().position(|a| {
            !a.common(&area).is_empty() || a.around(&area).size() <= a.size() + area.size()
        }) {
            area = area.around(&areas.swap_remove(i));
        }
        areas.push(area);
    }
    areas
}

pub struct Painter {
    background: u32,
    shown: Option<Vec<Layer>>,
    /// Paints black instead of the layers.
    dark: bool,
    band: Option<Pixmap>,
}

fn paint(rgb: u32, opacity: f32) -> Paint<'static> {
    let [_, r, g, b] = rgb.to_be_bytes();
    let mut color = Color::from_rgba8(r, g, b, 255);
    color.apply_opacity(opacity);
    let mut paint = Paint { anti_alias: true, ..Paint::default() };
    paint.set_color(color);
    paint
}

fn opaque(rgb: u32) -> Color {
    let [_, r, g, b] = rgb.to_be_bytes();
    Color::from_rgba8(r, g, b, 255)
}

fn pill(path: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32) {
    let r = h / 2.0;
    let w = w.max(h);
    // Four curves with this much bend are close enough to a circle.
    let k = r * 0.5523;
    path.move_to(x + r, y);
    path.line_to(x + w - r, y);
    path.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    path.cubic_to(x + w, y + r + k, x + w - r + k, y + h, x + w - r, y + h);
    path.line_to(x + r, y + h);
    path.cubic_to(x + r - k, y + h, x, y + r + k, x, y + r);
    path.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    path.close();
}

/// Puts letters on what is painted so far, all of which is opaque, but only into
/// these columns.
fn print(
    canvas: &mut Pixmap,
    ink: &Ink,
    (x, y): (i32, i32),
    element: &Element,
    within: Range<i32>,
) {
    let [_, r, g, b] = element.color.to_be_bytes().map(i32::from);
    // Of 65536, for a pixel that is covered in full: that is 255.
    let opacity = (element.opacity * 65536.0 / 255.0).round() as i32;
    let (left, top) = (x + ink.x, y + ink.y);
    let columns = canvas.width() as usize;
    let start = left.max(within.start).max(0);
    let most = (within.end - start).max(0) as usize;
    let (skipped, start) = ((start - left) as usize, start as usize);
    let rows = ink.coverage.chunks_exact(ink.width).skip((-top).max(0) as usize);
    let canvas_rows = canvas.data_mut().chunks_exact_mut(columns * 4).skip(top.max(0) as usize);
    for (covered, row) in rows.zip(canvas_rows) {
        let pixels = row.chunks_exact_mut(4).skip(start).take(most);
        for (&covered, pixel) in covered.iter().skip(skipped).zip(pixels) {
            if covered == 0 {
                continue;
            }
            let part = i32::from(covered) * opacity;
            for (old, new) in pixel.iter_mut().zip([r, g, b]) {
                let was = i32::from(*old);
                *old = (was + (((new - was) * part + 32768) >> 16)) as u8;
            }
        }
    }
}

fn draw(canvas: &mut Pixmap, fonts: &Fonts, element: &Element, dx: i32, dy: i32) {
    let paint = paint(element.color, element.opacity);
    let none = Transform::identity();
    let (x, y) = ((element.area.x - dx) as f32, (element.area.y - dy) as f32);
    let (w, h) = (element.area.w as f32, element.area.h as f32);
    let mut path = PathBuilder::new();
    match &element.shape {
        Shape::Rect => {
            if let Some(rect) = Rect::from_xywh(x, y, w, h) {
                canvas.fill_rect(rect, &paint, none, None);
            }
            return;
        }
        Shape::Pill => pill(&mut path, x, y, w, h),
        Shape::Text { line, x, baseline } => {
            if let Some(ink) = fonts.ink(line) {
                print(canvas, ink, (x - dx, baseline - dy), element, 0..i32::MAX);
            }
            return;
        }
        Shape::Scroll { line, baseline, moved, gap } => {
            if let Some(ink) = fonts.ink(line) {
                let left = element.area.x - dx;
                let first = left - moved;
                for x in [first, first + line.width + gap] {
                    let within = left..left + element.area.w;
                    print(canvas, ink, (x, baseline - dy), element, within);
                }
            }
            return;
        }
        Shape::Code { code, side } => {
            let at = code.places(*side);
            let mut fill = |color, x: i32, y: i32, w: i32, h: i32| {
                let (left, top) = (element.area.x - dx + x, element.area.y - dy + y);
                let size = (w as f32, h as f32);
                if let Some(rect) = Rect::from_xywh(left as f32, top as f32, size.0, size.1) {
                    canvas.fill_rect(rect, &self::paint(color, 1.0), none, None);
                }
            };
            fill(0xFFFFFF, 0, 0, *side, *side);
            for (x, y, width) in code.runs() {
                let (x, y, end) = (x as usize, y as usize, (x + width) as usize);
                fill(0, at[x], at[y], at[end] - at[x], at[y + 1] - at[y]);
            }
            return;
        }
        Shape::Chart { points, stroke } => {
            // The ends of the line are round and stay inside.
            let edge = *stroke as f32 / 2.0;
            let step = (w - 2.0 * edge) / points.len().saturating_sub(1).max(1) as f32;
            let mut drawing = false;
            for (i, height) in points.iter().enumerate() {
                if let Some(height) = height {
                    let to = (
                        x + edge + step * i as f32,
                        y + (h - 1.0) * (1.0 - *height as f32 / 1000.0),
                    );
                    if drawing { path.line_to(to.0, to.1) } else { path.move_to(to.0, to.1) }
                }
                drawing = height.is_some();
            }
            if let Some(path) = path.finish() {
                let stroke = Stroke {
                    width: *stroke as f32,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Stroke::default()
                };
                canvas.stroke_path(&path, &paint, &stroke, none, None);
            }
            return;
        }
    }
    if let Some(path) = path.finish() {
        canvas.fill_path(&path, &paint, FillRule::Winding, none, None);
    }
}

impl Painter {
    pub fn new(background: u32) -> Painter {
        Painter { background, shown: None, dark: false, band: None }
    }

    pub fn set_dark(&mut self, dark: bool) {
        if self.dark != dark {
            self.dark = dark;
            self.shown = None;
        }
    }

    /// Brings the display from what it shows to these layers.
    pub fn show(
        &mut self,
        fonts: &Fonts,
        out: &mut dyn Output,
        layers: Vec<Layer>,
    ) -> io::Result<()> {
        let old = self.shown.take();
        if self.dark {
            if old.is_none() {
                for layer in &layers {
                    self.fill(fonts, out, &layer.clip, &[], 0)?;
                }
                out.finish()?;
            }
            self.shown = Some(Vec::new());
            return Ok(());
        }
        // After a failure nothing counts as shown, and all is painted again.
        for (i, layer) in layers.iter().enumerate() {
            for area in damage(old.as_ref().and_then(|old| old.get(i)), layer) {
                self.fill(fonts, out, &area, &layer.elements, self.background)?;
            }
        }
        out.finish()?;
        self.shown = Some(layers);
        Ok(())
    }

    fn fill(
        &mut self,
        fonts: &Fonts,
        out: &mut dyn Output,
        area: &Area,
        elements: &[Element],
        background: u32,
    ) -> io::Result<()> {
        let mut y = area.y;
        while y < area.bottom() {
            let part = Area::new(area.x, y, area.w, BAND.min(area.bottom() - y));
            let same = |p: &Pixmap| (p.width(), p.height()) == (part.w as u32, part.h as u32);
            let mut canvas = self
                .band
                .take()
                .filter(same)
                .or_else(|| Pixmap::new(part.w as u32, part.h as u32))
                .ok_or(io::ErrorKind::InvalidInput)?;
            canvas.fill(opaque(out.shown(background)));
            for element in elements.iter().filter(|e| !e.reach().common(&part).is_empty()) {
                draw(&mut canvas, fonts, element, part.x, part.y);
            }
            out.write(&part, canvas.data())?;
            self.band = Some(canvas);
            y += part.h;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Element {
        Element { area: Area::new(x, y, w, h), color: 0xFFFFFF, opacity: 1.0, shape: Shape::Rect }
    }

    fn layer(elements: Vec<Element>) -> Layer {
        Layer { clip: Area::new(0, 0, 100, 100), elements }
    }

    /// Text moves as smoothly after months as at the start.
    #[test]
    fn scrolls_for_months() {
        let (way, speed) = (1000.0, 40.0);
        let moved = |ms: u64| way_after(Duration::from_millis(ms), way, speed);
        // How long the way takes, with the pause.
        let round = 26_500;
        let months = round * 400_000;
        for ms in (0..round).step_by(30) {
            assert!((moved(months + ms) - moved(ms)).abs() <= 1, "{ms}");
        }
        assert_eq!((moved(1500), moved(2500)), (0, 40));
    }

    #[test]
    fn repaints_only_what_changed() {
        let one = layer(vec![rect(0, 0, 10, 10), rect(50, 50, 10, 10)]);
        assert_eq!(damage(None, &one), [one.clip]);
        assert_eq!(damage(Some(&one), &one), []);
        let two = layer(vec![rect(0, 0, 10, 10), rect(52, 50, 10, 10)]);
        assert_eq!(damage(Some(&one), &two), [Area::new(50, 50, 12, 10)]);
        // Outside the layer there is nothing to paint.
        let out = layer(vec![rect(0, 0, 10, 10), rect(50, 50, 10, 10), rect(200, 0, 9, 9)]);
        assert_eq!(damage(Some(&one), &out), []);
        // Two changes far apart stay two.
        assert_eq!(damage(Some(&one), &layer(vec![])).len(), 2);
    }
}
