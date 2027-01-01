//! QR codes, which a phone reads from the screen.
use qrcodegen::{QrCode, QrCodeEcc};

/// Modules that are light on each side of a code, as the standard asks. Some phones do not
/// find a code on a dark screen with fewer, or one whose modules differ in size.
const QUIET: i32 = 4;
/// Pixels from which on modules are all of one size and have that edge. Smaller ones would
/// lose too much of their size to it.
const WHOLE: i32 = 3;
/// Half modules that are light on each side of a code with smaller modules.
const EDGE: i32 = 3;
/// Half pixels of a module from which on a phone reads a code with ease.
const READABLE: i32 = 5;

/// The modules of a code, from the top left.
#[derive(Clone, PartialEq, Debug)]
pub struct Code {
    size: i32,
    dark: Vec<bool>,
}

impl Code {
    /// None if the text is empty or too long.
    pub fn new(text: &str) -> Option<Code> {
        let text = Some(text).filter(|text| !text.is_empty())?;
        let code = QrCode::encode_text(text, QrCodeEcc::Low).ok()?;
        let size = code.size();
        let dark = (0..size * size).map(|i| code.get_module(i % size, i / size)).collect();
        Some(Code { size, dark })
    }

    /// The side of the largest square for this code in so much room, with the edges; 0 if
    /// there is too little. Modules of one size leave some of the room, which is no part of
    /// the edge: that is as wide around every code. Smaller ones fill the room, unless this
    /// makes them hard to read.
    pub fn side(&self, room: i32) -> i32 {
        if let Some(module) = self.whole(room) {
            return (self.size + 2 * QUIET) * module;
        }
        if self.is_readable(room) {
            return room;
        }
        let whole = |module: i32| self.size * module + 2 * ((EDGE * module + 1) / 2);
        [2, 1].into_iter().map(whole).find(|side| *side <= room).unwrap_or(0)
    }

    /// Whether a phone reads the code with ease in a square with such a side.
    pub fn is_readable(&self, side: i32) -> bool {
        2 * side >= READABLE * (self.size + EDGE)
    }

    /// The pixels of each module in a square with this side, if all can have the same and
    /// the edge is as wide as the standard asks.
    fn whole(&self, side: i32) -> Option<i32> {
        Some(side / (self.size + 2 * QUIET)).filter(|module| *module >= WHOLE)
    }

    /// Where the modules start in a square with this side, and where the last one ends.
    /// Small ones differ by a pixel, to be as large as there is room.
    pub fn places(&self, side: i32) -> Vec<i32> {
        if let Some(module) = self.whole(side) {
            let edge = (side - self.size * module) / 2;
            return (0..=self.size).map(|i| edge + i * module).collect();
        }
        let all = 2 * (self.size + EDGE);
        let edge = (2 * EDGE * side + all) / (2 * all);
        let inner = side - 2 * edge;
        (0..=self.size).map(|i| edge + (2 * i * inner + self.size) / (2 * self.size)).collect()
    }

    /// The dark parts of all rows, in modules: where they start, their row and their width.
    pub fn runs(&self) -> impl Iterator<Item = (i32, i32, i32)> {
        let rows = self.dark.chunks(self.size.max(1) as usize).zip(0..);
        rows.flat_map(|(row, y)| {
            let mut x = 0;
            row.chunk_by(|a, b| a == b).filter_map(move |run| {
                let (start, width) = (x, run.len() as i32);
                x += width;
                run[0].then_some((start, y, width))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_codes() {
        let code = Code::new("WIFI:T:WPA;S:Example;P:secret;;").unwrap();
        let modules: i32 = code.runs().map(|(_, _, width)| width).sum();
        assert_eq!(modules, code.dark.iter().filter(|dark| **dark).count() as i32);
        for room in 0..300 {
            let side = code.side(room);
            let fills = side == room || !code.is_readable(side) || code.whole(room).is_some();
            assert!(side <= room && fills, "{room}");
            // No more room would be lost than one pixel for each module.
            assert!(side == 0 || room - side < code.size + 2 * QUIET, "{room}");
            if side == 0 {
                continue;
            }
            let places = code.places(side);
            let widths: Vec<_> = places.windows(2).map(|pair| pair[1] - pair[0]).collect();
            let (least, most) = (widths.iter().min().unwrap(), widths.iter().max().unwrap());
            assert!(*least > 0 && most - least <= i32::from(code.is_readable(side)), "{room}");
            // The edges are the same on both sides, and as wide as the standard asks, or at
            // least wider than a module.
            let after = side - places[code.size as usize];
            if code.whole(side).is_some() {
                assert_eq!(code.whole(side), code.whole(room), "{room}");
                assert!(least == most, "{room}");
                assert_eq!([places[0], after], [QUIET * least; 2], "{room}");
            } else {
                assert!(after == places[0] && places[0] > *least, "{room}");
            }
        }
        // The corner that a camera looks for.
        assert_eq!(code.runs().next(), Some((0, 0, 7)));
        assert!(code.runs().all(|(x, _, width)| x >= 0 && x + width <= code.size));
        assert!(Code::new("").is_none() && Code::new(&"x".repeat(5000)).is_none());
    }
}
