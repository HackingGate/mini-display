//! MIPI DBI type C (4-wire SPI) panels through spidev and GPIO character
//! devices: ST7789, ILI9341, GC9307 and the many controllers alike.
use super::{Output, Rotation, Wrong, other, rgb565, shown_in_16_bits};
use crate::config::Config;
use crate::files;
use crate::ui::Area;
use gpiocdev::line::Value;
use gpiocdev::{Chip, Request};
use spidev::{Spidev, SpidevTransfer};
use std::io;
use std::thread::sleep;
use std::time::Duration;

// Commands that all of these controllers know.
const SOFT_RESET: u8 = 0x01;
const SLEEP_IN: u8 = 0x10;
const SLEEP_OUT: u8 = 0x11;
const NORMAL_MODE: u8 = 0x13;
const INVERT_OFF: u8 = 0x20;
const INVERT_ON: u8 = 0x21;
const DISPLAY_OFF: u8 = 0x28;
const DISPLAY_ON: u8 = 0x29;
const COLUMNS: u8 = 0x2A;
const ROWS: u8 = 0x2B;
const WRITE_MEMORY: u8 = 0x2C;
const ORIENTATION: u8 = 0x36;
const PIXEL_FORMAT: u8 = 0x3A;

const MIRROR_Y: u8 = 0x80;
const MIRROR_X: u8 = 0x40;
const SWAP: u8 = 0x20;
const BGR: u8 = 0x08;

pub struct Spi {
    device: Spidev,
    /// Low while a command is sent, high for its data.
    dc: Request,
    /// Held so that nothing else resets the panel.
    _reset: Option<Request>,
    speed_hz: u32,
    /// The most bytes that fit in one transfer.
    chunk: usize,
    size: (i32, i32),
    offset: (i32, i32),
    /// Whether the panel got as far as knowing commands.
    ready: bool,
    bytes: Vec<u8>,
}

fn wait(ms: u64) {
    sleep(Duration::from_millis(ms));
}

/// Takes an output line, which starts high. It is named "chip:line", the chip by
/// its label (gpio0) or device (gpiochip3). The kernel refuses a line that
/// something else owns.
fn gpio((name, line): (&str, u32)) -> io::Result<Request> {
    let named = |path: &std::path::PathBuf| {
        let info = Chip::from_path(path).and_then(|chip| chip.info());
        info.is_ok_and(|info| info.label == name || info.name == name)
    };
    let chips = gpiocdev::chip::chips().unwrap_or_default();
    let Some(path) = chips.into_iter().find(named) else {
        return other(format!("no GPIO chip named \"{name}\""));
    };
    Request::builder()
        .on_chip(path)
        .with_consumer("mini-display")
        .with_line(line)
        .as_output(Value::Active)
        .request()
        .or_else(|e| other(format!("cannot use GPIO {name}:{line}: {e}")))
}

/// A step of `init`: a wait, or a command and its parameters.
#[derive(Debug, PartialEq)]
enum Step {
    Wait(u64),
    Command(Vec<u8>),
}

fn parse_step(line: &str) -> Option<Step> {
    if let Some(ms) = line.strip_prefix("delay") {
        let (ms, _) = files::leading_number(ms).filter(|(ms, _)| *ms >= 0.0)?;
        return Some(Step::Wait(ms.min(1000.0) as u64));
    }
    let byte = |text: &str| {
        let digits = text.strip_prefix("0x").unwrap_or(text);
        u8::from_str_radix(digits, 16).ok()
    };
    let bytes: Vec<u8> = line.split_whitespace().map(byte).collect::<Option<_>>()?;
    (1..=65).contains(&bytes.len()).then_some(Step::Command(bytes))
}

/// What a panel cannot do without, and its steps.
pub struct Settings<'a> {
    device: &'a str,
    dc: (&'a str, u32),
    reset: Option<(&'a str, u32)>,
    steps: Vec<Step>,
}

pub fn settings(config: &Config) -> Result<Settings<'_>, Wrong> {
    let line = |key| {
        let Some(text) = config.get("display", key) else { return Ok(None) };
        let line = text.split_once(':').and_then(|(chip, n)| Some((chip, n.parse().ok()?)));
        let wrong = || Wrong::new(config, key, "expected chip:line, such as gpiochip0:25");
        line.map(Some).ok_or_else(wrong)
    };
    let (Some(device), Some(dc)) = (config.get("display", "device"), line("dc")?) else {
        return Err(Wrong::new(config, "driver", "it needs device and dc"));
    };
    let step = |line| {
        let wrong = "expected a command and its parameters in hex, or delay MS".to_owned();
        parse_step(line).ok_or(Wrong { key: "init", value: Some(str::to_owned(line)), wrong })
    };
    let steps = config.all("display", "init").map(step).collect::<Result<_, _>>()?;
    Ok(Settings { device, dc, reset: line("reset")?, steps })
}

/// How the panel has to read its memory out.
fn orientation(rotation: Rotation, mirror_x: bool, mirror_y: bool, bgr: bool) -> u8 {
    let (flip_x, flip_y, swap) = match rotation {
        Rotation::None => (false, false, false),
        Rotation::Quarter => (false, true, true),
        Rotation::Half => (true, true, false),
        Rotation::ThreeQuarters => (true, false, true),
    };
    let bit = |on, bit| if on { bit } else { 0 };
    bit(mirror_x != flip_x, MIRROR_X)
        | bit(mirror_y != flip_y, MIRROR_Y)
        | bit(swap, SWAP)
        | bit(bgr, BGR)
}

impl Spi {
    /// `size` is that of the picture, after it is turned.
    pub fn open(config: &Config, size: (i32, i32), rotation: Rotation) -> io::Result<Spi> {
        let Settings { device, dc, reset, steps } = settings(config)?;
        let spi = Spidev::open(device).or_else(|e| other(format!("cannot open {device}: {e}")))?;
        // One owner at a time: two writers would interleave their commands.
        let dc = gpio(dc)?;
        let reset = reset.map(gpio).transpose()?;
        if let Some(reset) = &reset {
            for (ms, value) in [(10, Value::Inactive), (50, Value::Active)] {
                wait(ms);
                reset.set_lone_value(value).map_err(io::Error::other)?;
            }
            wait(120);
        }

        let number = |key| config.int("display", key, 0);
        let offset = |key| number(key).clamp(0, 4096) as i32;
        let bufsiz = files::number("/sys/module/spidev/parameters/bufsiz");
        let mut panel = Spi {
            device: spi,
            dc,
            _reset: reset,
            speed_hz: u32::try_from(number("speed_hz")).unwrap_or(0),
            chunk: bufsiz
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n >= 256)
                .unwrap_or(4096),
            size,
            offset: (offset("offset_x"), offset("offset_y")),
            ready: false,
            bytes: Vec::new(),
        };
        let flag = |key| config.flag("display", key, false);
        let turned = orientation(rotation, flag("mirror_x"), flag("mirror_y"), flag("bgr"));
        let invert = if flag("invert") { INVERT_ON } else { INVERT_OFF };
        panel
            .start(&steps, turned, invert)
            .or_else(|e| other(format!("cannot start the panel on {device}: {e}")))?;
        Ok(panel)
    }

    fn start(&mut self, steps: &[Step], turned: u8, invert: u8) -> io::Result<()> {
        for (command, ms) in [(SLEEP_IN, 10), (SOFT_RESET, 200), (SLEEP_OUT, 300)] {
            self.command(command, &[])?;
            wait(ms);
        }
        self.ready = true;
        self.command(NORMAL_MODE, &[])?;
        self.command(ORIENTATION, &[turned])?;
        self.command(PIXEL_FORMAT, &[0x55])?; // 16 bits
        self.command(DISPLAY_ON, &[])?;
        for step in steps {
            match step {
                Step::Wait(ms) => wait(*ms),
                Step::Command(bytes) => self.command(bytes[0], &bytes[1..])?,
            }
        }
        self.command(invert, &[])?;
        // The panel's own settings may have included the orientation.
        self.command(ORIENTATION, &[turned])
    }

    fn send(&self, bytes: &[u8]) -> io::Result<()> {
        for part in bytes.chunks(self.chunk) {
            let mut transfer = SpidevTransfer::write(part);
            // Per transfer: the default of the device stays as it is.
            transfer.speed_hz = self.speed_hz;
            transfer.bits_per_word = 8;
            self.device.transfer(&mut transfer)?;
        }
        Ok(())
    }

    fn command(&self, command: u8, data: &[u8]) -> io::Result<()> {
        self.dc.set_lone_value(Value::Inactive).map_err(io::Error::other)?;
        self.send(&[command])?;
        self.dc.set_lone_value(Value::Active).map_err(io::Error::other)?;
        self.send(data)
    }
}

impl Output for Spi {
    fn size(&self) -> (i32, i32) {
        self.size
    }

    fn write(&mut self, area: &Area, rgba: &[u8]) -> io::Result<()> {
        let range = |from: i32, n: i32| {
            let [a, b] = (from as u16).to_be_bytes();
            let [c, d] = ((from + n - 1) as u16).to_be_bytes();
            [a, b, c, d]
        };
        self.command(COLUMNS, &range(area.x + self.offset.0, area.w))?;
        self.command(ROWS, &range(area.y + self.offset.1, area.h))?;
        self.bytes.clear();
        self.bytes.extend(rgba.chunks_exact(4).flat_map(|p| rgb565(p).to_be_bytes()));
        self.command(WRITE_MEMORY, &self.bytes)
    }

    fn shown(&self, color: u32) -> u32 {
        shown_in_16_bits(color)
    }

    fn power(&mut self, on: bool) -> bool {
        self.command(if on { DISPLAY_ON } else { DISPLAY_OFF }, &[]).is_ok()
    }

    fn has_power(&self) -> bool {
        true
    }
}

impl Drop for Spi {
    fn drop(&mut self) {
        if self.ready {
            // Nothing can be done about a panel that does not listen any more.
            let _ = self.command(DISPLAY_OFF, &[]).and_then(|()| self.command(SLEEP_IN, &[]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_init() {
        assert_eq!(parse_step("delay 20"), Some(Step::Wait(20)));
        assert_eq!(parse_step("delay 99999"), Some(Step::Wait(1000)));
        assert_eq!(parse_step("B2 0c 0x0C"), Some(Step::Command(vec![0xB2, 12, 12])));
        for wrong in ["", "delay", "delay x", "B2 100", "B2 zz", "B2 -1", &"00 ".repeat(66)] {
            assert_eq!(parse_step(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn turns_the_panel() {
        let turned = |rotation| orientation(rotation, true, false, false);
        assert_eq!(turned(Rotation::None), MIRROR_X);
        assert_eq!(turned(Rotation::Quarter), MIRROR_X | MIRROR_Y | SWAP);
        assert_eq!(turned(Rotation::Half), MIRROR_Y);
        assert_eq!(turned(Rotation::ThreeQuarters), SWAP);
        assert_eq!(orientation(Rotation::None, false, false, true), BGR);
    }
}
