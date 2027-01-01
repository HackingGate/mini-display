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

    fn rgb(&self) -> impl Iterator<Item = u8> {
        self.pixels.iter().flat_map(|v| expand(*v))
    }

    pub(crate) fn png(&self) -> Vec<u8> {
        let mut file = Vec::new();
        let mut png = png::Encoder::new(&mut file, self.size.0 as u32, self.size.1 as u32);
        png.set_color(png::ColorType::Rgb);
        // Large areas of one color need none, and the tests read it without.
        png.set_filter(png::Filter::NoFilter);
        let pixels: Vec<u8> = self.rgb().collect();
        let written = png.write_header().and_then(|mut png| png.write_image_data(&pixels));
        written.expect("memory takes a picture of the right size");
        file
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
            Format::Ppm => ppm_header(self.size).into_iter().chain(self.rgb()).collect(),
        })
    }
}
