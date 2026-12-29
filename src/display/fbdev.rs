//! Framebuffer devices, for panels whose driver knows nothing newer. What the
//! kernel tells about them is read from /sys.
use super::{Output, is_small, other, rgb565, shown_in_16_bits};
use crate::files;
use crate::ui::Area;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

pub struct Fbdev {
    file: File,
    size: (i32, i32),
    /// The first visible pixel.
    offset: (i32, i32),
    stride: usize,
    /// Bytes per pixel.
    depth: usize,
    bgr: bool,
}

fn attributes(device: &str) -> Option<PathBuf> {
    let real = std::fs::canonicalize(device).ok()?;
    Some(Path::new("/sys/class/graphics").join(real.file_name()?))
}

/// Two numbers, such as "480,320" or "480x320p-0".
fn pair(text: &str) -> Option<(u32, u32)> {
    let mut numbers = text.split(|c: char| !c.is_ascii_digit()).filter(|n| !n.is_empty());
    Some((numbers.next()?.parse().ok()?, numbers.next()?.parse().ok()?))
}

/// The visible size. Drivers that name no mode show all of their memory.
fn size(dir: &Path) -> Option<(u32, u32)> {
    let mode = files::line(dir.join("mode")).or_else(|| files::line(dir.join("modes")));
    let visible = mode.as_deref().and_then(|m| pair(m.split_once(':')?.1));
    visible.or_else(|| pair(&files::line(dir.join("virtual_size"))?))
}

/// The first framebuffer device with at most so many pixels that can be used.
pub fn find(most: u64) -> Option<String> {
    super::devices("/dev", "fb").into_iter().find(|device| {
        let small = attributes(device).and_then(|dir| size(&dir));
        small.is_some_and(|(w, h)| is_small(w, h, most))
            && File::options().read(true).write(true).open(device).is_ok()
    })
}

impl Fbdev {
    pub fn open(device: &str, bgr: bool) -> io::Result<Fbdev> {
        let file = File::options().write(true).open(device);
        let file = file.or_else(|e| other(format!("cannot open the framebuffer {device}: {e}")))?;
        let dir = attributes(device).unwrap_or_default();
        let number = |name| files::number(dir.join(name)).and_then(|n| usize::try_from(n).ok());
        let side = |n: u32| i32::try_from(n).ok().filter(|n| (1..=16384).contains(n));
        let size = size(&dir).and_then(|(w, h)| Some((side(w)?, side(h)?)));
        let (Some(size), Some(stride)) = (size, number("stride")) else {
            return other(format!("{device} does not tell its size"));
        };
        let memory = files::line(dir.join("virtual_size")).and_then(|v| pair(&v));
        let width = memory.map_or(size.0, |m| size.0.max(m.0 as i32)) as usize;
        // Some drivers tell a wrong depth, but the stride is always right.
        let depth = [4, 3, 2, 1].into_iter().find(|depth| width * depth == stride);
        let depth = depth.or(number("bits_per_pixel").map(|bits| bits / 8));
        let Some(depth) = depth.filter(|d| (1..=4).contains(d) && width * d <= stride) else {
            return other(format!("{device} has colors that are not supported"));
        };
        let pan = files::line(dir.join("pan")).and_then(|p| pair(&p)).unwrap_or_default();
        let offset = (side(pan.0).unwrap_or(0), side(pan.1).unwrap_or(0));
        // The console would go on blinking its cursor over the picture. Where
        // there is no console, and where nothing is blank, that is refused.
        let _ = files::write("/sys/class/graphics/fbcon/cursor_blink", "0");
        let _ = files::write(dir.join("blank"), "0");
        Ok(Fbdev { file, size, offset, stride, depth, bgr })
    }

    fn encode(&self, pixel: &[u8], out: &mut Vec<u8>) {
        let mut p = [pixel[0], pixel[1], pixel[2]];
        if self.bgr {
            p.reverse();
        }
        match self.depth {
            1 => {
                let [r, g, b] = p.map(u32::from); // as bright as it looks
                out.push(((r * 77 + g * 151 + b * 28) >> 8) as u8);
            }
            2 => out.extend(rgb565(&p).to_ne_bytes()),
            3 => out.extend([p[2], p[1], p[0]]),
            _ => out.extend(u32::from_be_bytes([0xFF, p[0], p[1], p[2]]).to_ne_bytes()),
        }
    }
}

impl Output for Fbdev {
    fn size(&self) -> (i32, i32) {
        self.size
    }

    fn shown(&self, color: u32) -> u32 {
        if self.depth == 2 { shown_in_16_bits(color) } else { color }
    }

    fn write(&mut self, area: &Area, rgba: &[u8]) -> io::Result<()> {
        let mut row = Vec::with_capacity(area.w as usize * self.depth);
        for (y, from) in rgba.chunks_exact(area.w as usize * 4).enumerate() {
            row.clear();
            for pixel in from.chunks_exact(4) {
                self.encode(pixel, &mut row);
            }
            let at = (self.offset.1 + area.y + y as i32) as usize * self.stride
                + (self.offset.0 + area.x) as usize * self.depth;
            self.file.write_all_at(&row, at as u64)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sizes() {
        assert_eq!(pair("480,320"), Some((480, 320)));
        assert_eq!(pair("1024x600p-0"), Some((1024, 600)));
        assert_eq!(pair("nothing"), None);
    }

    #[test]
    fn writes_with_offset() {
        let path = std::env::temp_dir().join(format!("mini-display-fb-{}", std::process::id()));
        let mut how = File::options();
        how.read(true).write(true).create(true).truncate(true);
        let file = how.open(&path).unwrap();
        let (size, offset) = ((5, 4), (1, 1));
        let mut fb = Fbdev { file, size, offset, stride: 32, depth: 4, bgr: false };
        let area = Area::new(1, 1, 3, 2);
        let rgba: Vec<u8> = (1..=6).flat_map(|i| [i, 0, 0, 255]).collect();
        fb.write(&area, &rgba).unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.resize(32 * 5, 0);
        for i in 0..6 {
            let (x, y) = (area.x + i % 3, area.y + i / 3);
            let at = ((y + offset.1) * 32 + (x + offset.0) * 4) as usize;
            let value = u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap());
            assert_eq!(value, 0xFF00_0000 | (i as u32 + 1) << 16);
        }
        std::fs::remove_file(&path).unwrap();
    }
}
