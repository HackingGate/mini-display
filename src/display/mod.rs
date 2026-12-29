//! Where the picture goes, and how the display to use is found.
mod command;
#[cfg(feature = "display-drm")]
mod drm;
mod fbdev;
pub(crate) mod memory;
#[cfg(feature = "display-spi")]
mod spi;

use crate::config::{Config, parse_pixels};
use crate::files;
use crate::ui::{Area, SafeArea};
use std::io;

/// The kinds of files that a picture can be written as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Ppm,
}

/// What a binary PPM file starts with, before three bytes for each pixel.
fn ppm_header((width, height): (i32, i32)) -> Vec<u8> {
    format!("P6\n{width} {height}\n255\n").into_bytes()
}

pub trait Output {
    /// Width and height as the viewer sees them.
    fn size(&self) -> (i32, i32);

    /// Shows new pixels, four bytes each: red, green, blue and nothing.
    fn write(&mut self, area: &Area, rgba: &[u8]) -> io::Result<()>;

    /// All parts of a picture are written.
    fn finish(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// What the display makes of a color (0xRRGGBB). Edges look right only when
    /// they are blended with the background that is really there.
    fn shown(&self, color: u32) -> u32 {
        color
    }

    /// Turns the panel's output on or off; false where that is not possible.
    fn power(&mut self, _on: bool) -> bool {
        false
    }

    fn has_power(&self) -> bool {
        false
    }

    /// What is shown, as a file. Only the headless display can tell.
    fn picture(&self, _format: Format) -> Option<Vec<u8>> {
        None
    }
}

pub struct Display {
    pub output: Box<dyn Output>,
    /// A monitor, or a display of another program: the machine's backlight is not
    /// its own.
    pub external: bool,
    pub safe_area: SafeArea,
}

/// Whether a display is small enough to be used without being asked for: not a
/// monitor, nor the panel of a laptop or tablet.
fn is_small(width: u32, height: u32, most: u64) -> bool {
    width > 0 && height > 0 && u64::from(width) * u64::from(height) <= most
}

/// Red, green and blue in 16 bits.
fn rgb565(p: &[u8]) -> u16 {
    u16::from(p[0] >> 3) << 11 | u16::from(p[1] >> 2) << 5 | u16::from(p[2] >> 3)
}

/// The color that 16 bits leave of 0xRRGGBB.
fn shown_in_16_bits(color: u32) -> u32 {
    let [_, r, g, b] = color.to_be_bytes();
    let [r, g, b] = expand(rgb565(&[r, g, b]));
    u32::from_be_bytes([0, r, g, b])
}

/// Red, green and blue from 16 bits.
fn expand(v: u16) -> [u8; 3] {
    let (r, g, b) = ((v >> 11) as u8, (v >> 5 & 63) as u8, (v & 31) as u8);
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2]
}

/// Devices such as /dev/fb0, in the order of their numbers.
fn devices(dir: &str, name: &str) -> Vec<String> {
    files::numbers(dir, name).into_iter().map(|n| format!("{dir}/{name}{n}")).collect()
}

fn other<T>(message: String) -> io::Result<T> {
    Err(io::Error::other(message))
}

/// Every driver, as in `[display] driver`.
const DRIVERS: [&str; 6] = ["auto", "drm", "fbdev", "spi", "command", "headless"];

/// Something in `[display]` that is wrong whatever is connected.
#[derive(Debug)]
struct Wrong {
    key: &'static str,
    value: Option<String>,
    wrong: String,
}

impl Wrong {
    fn new(config: &Config, key: &'static str, wrong: impl Into<String>) -> Wrong {
        let value = config.get("display", key).map(str::to_owned);
        Wrong { key, value, wrong: wrong.into() }
    }
}

impl From<Wrong> for io::Error {
    fn from(Wrong { key, value, wrong }: Wrong) -> io::Error {
        let value = value.map(|value| format!(" = {value}")).unwrap_or_default();
        io::Error::other(format!("[display] {key}{value}: {wrong}"))
    }
}

/// For a driver that the program was built without.
#[cfg(not(all(feature = "display-drm", feature = "display-spi")))]
fn left_out(config: &Config, driver: &str) -> Wrong {
    Wrong::new(config, "driver", format!("this program was built without display-{driver}"))
}

/// Whether only DRM can open what the settings name.
#[cfg(not(feature = "display-drm"))]
fn needs_drm(config: &Config, driver: &str) -> bool {
    let get = |key| config.get("display", key);
    let is_named =
        || get("device").map_or(get("connector").is_some(), |d| !d.starts_with("/dev/fb"));
    driver == "drm" || (driver == "auto" && is_named())
}

/// "top right bottom left"
fn parse_safe_area(text: &str) -> Option<SafeArea> {
    let numbers: Vec<i32> = text.split_whitespace().map_while(|v| v.parse().ok()).collect();
    match numbers[..] {
        [top, right, bottom, left, ..] => Some(SafeArea { top, right, bottom, left }),
        _ => None,
    }
}

fn safe_area(config: &Config) -> Result<SafeArea, Wrong> {
    let text = config.get("display", "safe_area").unwrap_or("0 0 0 0");
    parse_safe_area(text).ok_or_else(|| {
        Wrong::new(config, "safe_area", "expected four numbers: top right bottom left")
    })
}

fn rotation(config: &Config) -> Result<Rotation, Wrong> {
    let set = config.get("display", "rotation").is_some();
    match if set { config.within("display", "rotation", 0, 270) } else { Some(0) } {
        Some(0) => Ok(Rotation::None),
        Some(90) => Ok(Rotation::Quarter),
        Some(180) => Ok(Rotation::Half),
        Some(270) => Ok(Rotation::ThreeQuarters),
        _ => Err(Wrong::new(config, "rotation", "expected 0, 90, 180 or 270")),
    }
}

/// The width or the height of the panel. Some drivers have no `default`.
fn side(config: &Config, key: &'static str, default: Option<i32>) -> Result<i32, Wrong> {
    if config.get("display", key).is_none() {
        let needs = || Wrong::new(config, "driver", format!("it needs {key}, from 16 to 4096"));
        return default.ok_or_else(needs);
    }
    let side = config.within("display", key, 16, 4096).and_then(|n| i32::try_from(n).ok());
    side.ok_or_else(|| Wrong::new(config, key, "expected a number from 16 to 4096"))
}

fn command(config: &Config) -> Result<&str, Wrong> {
    let command = config.get("display", "command");
    command.ok_or_else(|| Wrong::new(config, "driver", "it needs command"))
}

fn unknown(config: &Config) -> Wrong {
    Wrong::new(config, "driver", format!("expected {}", DRIVERS.join(", ")))
}

/// Tells what would keep a display from being opened, without looking for one.
/// `Config::validate` tells the rest.
pub fn check(config: &Config) {
    let driver = config.get("display", "driver").unwrap_or("auto");
    let default = if matches!(driver, "spi" | "command") { None } else { Some(16) };
    let mut all: Vec<Wrong> = Vec::new();
    all.extend((!DRIVERS.contains(&driver)).then(|| unknown(config)));
    all.extend(rotation(config).err());
    all.extend(safe_area(config).err());
    all.extend(["width", "height"].into_iter().filter_map(|key| side(config, key, default).err()));
    if driver == "command" {
        all.extend(command(config).err());
    }
    #[cfg(feature = "display-spi")]
    if driver == "spi" {
        all.extend(spi::settings(config).err());
    }
    #[cfg(not(feature = "display-spi"))]
    if driver == "spi" {
        all.push(left_out(config, "spi"));
    }
    #[cfg(not(feature = "display-drm"))]
    if needs_drm(config, driver) {
        all.push(left_out(config, "drm"));
    }
    for Wrong { key, value, wrong } in all {
        match value {
            Some(value) => config.wrong_value("display", key, &value, wrong),
            None => config.wrong_key("display", key, wrong),
        }
    }
}

/// Turns every picture written to a display that cannot rotate by itself.
struct Rotated {
    output: Box<dyn Output>,
    rotation: Rotation,
    /// Scratch buffer for rotated RGBA pixels.
    pixels: Vec<u8>,
}

impl Rotated {
    fn wrap(output: Box<dyn Output>, rotation: Rotation) -> Box<dyn Output> {
        if rotation == Rotation::None {
            output
        } else {
            Box::new(Rotated { output, rotation, pixels: Vec::new() })
        }
    }
}

impl Output for Rotated {
    fn size(&self) -> (i32, i32) {
        let (w, h) = self.output.size();
        self.rotation.turn(w, h)
    }

    fn write(&mut self, area: &Area, rgba: &[u8]) -> io::Result<()> {
        if area.is_empty() {
            return Ok(());
        }
        let (w, h) = self.output.size();
        let corner = |x, y| self.rotation.place(x, y, w, h);
        let (a, b) = (corner(area.x, area.y), corner(area.right() - 1, area.bottom() - 1));
        let (left, top) = (a.0.min(b.0), a.1.min(b.1));
        let (across, down) = ((a.0 - b.0).abs() + 1, (a.1 - b.1).abs() + 1);
        self.pixels.clear();
        self.pixels.reserve((across * down) as usize * 4);
        for y in 0..down {
            for x in 0..across {
                let (px, py) = match self.rotation {
                    Rotation::None => (x, y),
                    Rotation::Quarter => (area.w - 1 - y, x),
                    Rotation::Half => (area.w - 1 - x, area.h - 1 - y),
                    Rotation::ThreeQuarters => (y, area.h - 1 - x),
                };
                let at = (py * area.w + px) as usize * 4;
                self.pixels.extend_from_slice(&rgba[at..at + 4]);
            }
        }
        self.output.write(&Area::new(left, top, across, down), &self.pixels)
    }

    fn finish(&mut self) -> io::Result<()> {
        self.output.finish()
    }

    fn shown(&self, color: u32) -> u32 {
        self.output.shown(color)
    }

    fn power(&mut self, on: bool) -> bool {
        self.output.power(on)
    }

    fn has_power(&self) -> bool {
        self.output.has_power()
    }

    fn picture(&self, format: Format) -> Option<Vec<u8>> {
        self.output.picture(format)
    }
}

/// Opens the configured display, or a small one that is connected. When there is
/// none, which may change, the reason if it is known. `driver` overrides that of
/// the configuration.
pub fn open(config: &Config, driver: Option<&str>) -> io::Result<Result<Display, Option<String>>> {
    let get = |key| config.get("display", key);
    let safe_area = safe_area(config)?;
    let mut driver = driver.or(get("driver")).unwrap_or("auto");
    let headless = driver == "headless";
    let rotation = rotation(config)?;
    let found = |output: Box<dyn Output>, external| Ok(Ok(Display { output, external, safe_area }));
    if headless || driver == "spi" || driver == "command" {
        let side = |key, default| side(config, key, headless.then_some(default));
        let (w, h) = (side("width", 320)?, side("height", 240)?);
        let size = rotation.turn(w, h);
        if headless {
            return found(Box::new(memory::Memory::new(size)), false);
        }
        if driver == "command" {
            let output = Box::new(command::Program::start(command(config)?, (w, h))?);
            return found(Rotated::wrap(output, rotation), true);
        }
        #[cfg(feature = "display-spi")]
        return found(Box::new(spi::Spi::open(config, size, rotation)?), false);
        #[cfg(not(feature = "display-spi"))]
        return Err(left_out(config, "spi").into());
    }

    let Some(most) = parse_pixels(config.required("display", "largest").unwrap_or("0x0")) else {
        return other("[display] largest must be a size such as 1024x600".into());
    };
    let device = get("device");
    #[cfg(feature = "display-drm")]
    let connector = get("connector");
    let mut any = driver == "auto";
    if let Some(device) = device.filter(|_| any) {
        // The device tells the driver.
        driver = if device.starts_with("/dev/fb") { "fbdev" } else { "drm" };
        any = false;
    }
    #[cfg(not(feature = "display-drm"))]
    if needs_drm(config, driver) {
        return Err(left_out(config, "drm").into());
    }
    #[cfg(feature = "display-drm")]
    if any || driver == "drm" {
        // A display named in the configuration may have any size.
        match drm::find(device, connector, (any && connector.is_none()).then_some(most)) {
            Ok(it) => {
                let external = it.is_external();
                return found(Rotated::wrap(Box::new(it.start()?), rotation), external);
            }
            // What goes to the framebuffer of a display that another program holds
            // is not seen.
            Err(Some(reason)) => return Ok(Err(Some(reason))),
            Err(None) if any && connector.is_none() => {}
            Err(None) => {
                let at = connector.map(|c| format!(" at {c}")).unwrap_or_default();
                return Ok(Err(Some(format!("no connected DRM display{at}"))));
            }
        }
    }
    let bgr = config.flag("display", "bgr", false);
    if any {
        let Some(device) = fbdev::find(most) else { return Ok(Err(None)) };
        let output = Box::new(fbdev::Fbdev::open(&device, bgr)?);
        return found(Rotated::wrap(output, rotation), false);
    }
    if driver == "fbdev" {
        let device = device.unwrap_or("/dev/fb0");
        let output = Box::new(fbdev::Fbdev::open(device, bgr)?);
        return found(Rotated::wrap(output, rotation), false);
    }
    Err(unknown(config).into())
}

/// How far the picture is turned on the panel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rotation {
    None,
    Quarter,
    Half,
    ThreeQuarters,
}

impl Rotation {
    /// The size as seen by the viewer, from that of the panel.
    fn turn(self, w: i32, h: i32) -> (i32, i32) {
        match self {
            Rotation::None | Rotation::Half => (w, h),
            Rotation::Quarter | Rotation::ThreeQuarters => (h, w),
        }
    }

    /// Where a pixel of the picture is on a panel of `w` by `h`.
    fn place(self, x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
        match self {
            Rotation::None => (x, y),
            Rotation::Quarter => (y, h - 1 - x),
            Rotation::Half => (w - 1 - x, h - 1 - y),
            Rotation::ThreeQuarters => (w - 1 - y, x),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_displays() {
        let most = parse_pixels("1024x600").unwrap();
        let is_small = |w, h| is_small(w, h, most);
        assert!(is_small(128, 64) && is_small(1024, 600) && is_small(480, 800));
        assert!(!is_small(1280, 800) && !is_small(0, 64) && !is_small(u32::MAX, u32::MAX));
        assert!(["", "1024", "1024x", "-1x5", "axb"].iter().all(|t| parse_pixels(t).is_none()));
    }

    #[test]
    fn safe_areas() {
        let area = SafeArea { top: 1, right: 2, bottom: 3, left: 4 };
        assert_eq!(parse_safe_area("1 2  3 4"), Some(area));
        assert_eq!(parse_safe_area("1 2 3"), None);
        assert_eq!(parse_safe_area("1 2 x 4"), None);
    }

    #[test]
    fn rotations_cover_the_panel() {
        for r in [Rotation::None, Rotation::Quarter, Rotation::Half, Rotation::ThreeQuarters] {
            let (w, h) = (5, 3);
            let (across, down) = r.turn(w, h);
            let mut seen = [false; 15];
            for (x, y) in (0..down).flat_map(|y| (0..across).map(move |x| (x, y))) {
                let (px, py) = r.place(x, y, w, h);
                assert!((0..w).contains(&px) && (0..h).contains(&py));
                seen[(py * w + px) as usize] = true;
            }
            assert!(seen.iter().all(|s| *s), "{r:?}");
        }
    }

    #[test]
    fn rotates_pictures() {
        use std::sync::{Arc, Mutex};
        struct Canvas {
            size: (i32, i32),
            pixels: Arc<Mutex<Vec<u8>>>,
        }
        impl Output for Canvas {
            fn size(&self) -> (i32, i32) {
                self.size
            }
            fn write(&mut self, area: &Area, rgba: &[u8]) -> io::Result<()> {
                let mut pixels = self.pixels.lock().unwrap();
                for y in 0..area.h {
                    for x in 0..area.w {
                        let from = ((y * area.w + x) * 4) as usize;
                        let to = (((area.y + y) * self.size.0 + area.x + x) * 4) as usize;
                        pixels[to..to + 4].copy_from_slice(&rgba[from..from + 4]);
                    }
                }
                Ok(())
            }
        }
        let size = (5, 4);
        let area = Area::new(1, 1, 3, 2);
        let rgba: Vec<u8> = (1..=6).flat_map(|i| [i, 0, 0, 255]).collect();
        for rotation in [Rotation::None, Rotation::Quarter, Rotation::Half, Rotation::ThreeQuarters]
        {
            let pixels = Arc::new(Mutex::new(vec![0; (size.0 * size.1 * 4) as usize]));
            let mut out =
                Rotated::wrap(Box::new(Canvas { size, pixels: pixels.clone() }), rotation);
            assert_eq!(out.size(), rotation.turn(size.0, size.1));
            out.write(&area, &rgba).unwrap();
            let pixels = pixels.lock().unwrap();
            for i in 0..6 {
                let (x, y) = rotation.place(area.x + i % 3, area.y + i / 3, size.0, size.1);
                let at = ((y * size.0 + x) * 4) as usize;
                assert_eq!(pixels[at], i as u8 + 1, "{rotation:?}");
            }
        }
    }

    #[test]
    fn opens_without_hardware() {
        let mut c = Config::default();
        c.set("display", "width", "240");
        c.set("display", "height", "135");
        c.set("display", "rotation", "90");
        let d = open(&c, Some("headless")).unwrap().unwrap();
        assert_eq!(d.output.size(), (135, 240));
        c.set("display", "command", "cat >/dev/null");
        let d = open(&c, Some("command")).unwrap().unwrap();
        assert_eq!(d.output.size(), (135, 240));
        drop(d);
        for (key, value) in [("rotation", "45"), ("width", "9"), ("safe_area", "1")] {
            let mut c = Config::default();
            c.set("display", key, value);
            assert!(open(&c, Some("headless")).is_err(), "{key}");
        }
        assert!(open(&Config::default(), Some("spi")).is_err());
        assert!(open(&Config::default(), Some("other")).is_err());
        assert!(open(&Config::default(), Some("command")).is_err());
        #[cfg(feature = "display-drm")]
        {
            let mut c = Config::default();
            c.set("display", "largest", "1024x600");
            c.set("display", "device", "/nonexistent");
            let reason = open(&c, Some("drm")).unwrap().err().unwrap().unwrap();
            assert!(reason.starts_with("cannot open /nonexistent: "), "{reason}");
        }
    }
}
