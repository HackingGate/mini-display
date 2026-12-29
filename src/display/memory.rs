//! A picture in memory, for screenshots. Its colors are those of a panel with
//! 16 bits per pixel.
use super::{Format, Output, expand, ppm_header, rgb565, shown_in_16_bits};
use crate::ui::Area;
use std::io;

pub struct Memory {
    size: (i32, i32),
    pub(crate) pixels: Vec<u16>,
}

impl Memory {
    pub fn new(size: (i32, i32)) -> Memory {
        Memory { size, pixels: vec![0; size.0 as usize * size.1 as usize] }
    }

    pub(crate) fn png(&self) -> Vec<u8> {
        let mut raw = Vec::with_capacity(self.pixels.len() * 3 + self.size.1 as usize);
        for row in self.pixels.chunks_exact(self.size.0 as usize) {
            raw.push(0); // no filter
            for v in row {
                raw.extend(expand(*v));
            }
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut header = Vec::new();
        header.extend(self.size.0.to_be_bytes());
        header.extend(self.size.1.to_be_bytes());
        header.extend([8, 2, 0, 0, 0]); // eight bits each of red, green and blue
        chunk(&mut png, b"IHDR", &header);
        chunk(&mut png, b"IDAT", &zlib(&raw));
        chunk(&mut png, b"IEND", &[]);
        png
    }
}

impl Output for Memory {
    fn size(&self) -> (i32, i32) {
        self.size
    }

    fn write(&mut self, area: &Area, rgba: &[u8]) -> io::Result<()> {
        let width = self.size.0 as usize;
        let rows = self.pixels.chunks_exact_mut(width).skip(area.y as usize);
        for (row, from) in rows.zip(rgba.chunks_exact(area.w as usize * 4)) {
            for (to, pixel) in row.iter_mut().skip(area.x as usize).zip(from.chunks_exact(4)) {
                *to = rgb565(pixel);
            }
        }
        Ok(())
    }

    fn shown(&self, color: u32) -> u32 {
        shown_in_16_bits(color)
    }

    fn picture(&self, format: Format) -> Option<Vec<u8>> {
        Some(match format {
            Format::Png => self.png(),
            Format::Ppm => {
                let pixels = self.pixels.iter().flat_map(|v| expand(*v));
                ppm_header(self.size).into_iter().chain(pixels).collect()
            }
        })
    }
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend(kind);
    png.extend(data);
    let mut crc = u32::MAX;
    for byte in &png[start..] {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { 0xEDB88320 ^ crc >> 1 } else { crc >> 1 };
        }
    }
    png.extend((!crc).to_be_bytes());
}

/// A zlib stream that stores the data as it is.
fn zlib(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut blocks = data.chunks(65535).peekable();
    while let Some(block) = blocks.next() {
        out.push(u8::from(blocks.peek().is_none()));
        let len = block.len() as u16;
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend((b << 16 | a).to_be_bytes());
    out
}
