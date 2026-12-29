//! Nothing that comes from outside may stop the program. This tries a fixed
//! number of damaged inputs; `cargo fuzz` in fuzz/ looks for more.
use mini_display::icons::from_svg;
use mini_display::{collect, ui};
use std::path::Path;

/// Numbers that look random and are the same in every run.
struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }

    /// A copy with a few bytes changed, put in or cut out.
    fn damage(&mut self, seed: &[u8]) -> Vec<u8> {
        let mut bytes = seed.to_vec();
        for _ in 0..=self.next(6) {
            let at = self.next(bytes.len() + 1);
            match self.next(5) {
                0 => bytes.truncate(at.max(bytes.len() / 2)),
                1 => bytes.insert(at, self.next(256) as u8),
                2 => bytes.splice(at..at, *b"999999999999999999999").for_each(drop),
                3 if at < bytes.len() => _ = bytes.remove(at),
                _ if at < bytes.len() => bytes[at] = self.next(256) as u8,
                _ => {}
            }
        }
        bytes
    }
}

const PAGES: &str = "[ui]\nscale = 90\nheader = no\npages = a, *\nstatus_right = [{x} ]{time:%H:%M}\n\
    [page.a]\ntitle = {x}\nitem = big | {icon:up} | x\nitem = row? | {x:value} | [a {b}]\n\
    item = chart | c | x | 5 | auto\nitem = bar | b | x | -5..1e9\nitem = bar | {x} | x\nitem = line\nitem = text | 日本 {x}\n\
    item = bars | b | *\nitem = qr | {x}\nitem = text | {x} | scroll = yes\n\
    [text]\nc = d\n. = ,\n{h}h {m}m = {m}:{h}\nMbps = M\n\
    [keys]\n0x10 = next\n[metric.y]\ncommand = echo\ninterval = 5\n\
    [alert]\nx = > 1\n[metric.z]\nfrom = y\nas = bytes\n";

#[test]
fn pages() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    for i in 0..400 {
        let bytes = random.damage(PAGES.as_bytes());
        let size = (16 + random.next(300) as i32, 16 + random.next(300) as i32);
        let shown = ui::read_anything(&String::from_utf8_lossy(&bytes), &data, size);
        // A display can be too small for its margins.
        assert!(shown.is_ok() || size.0.min(size.1) < 20, "{i}");
    }
}

#[test]
fn icons() {
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" \
        stroke=\"currentColor\" stroke-width=\"2\"><g transform=\"rotate(9)\"><circle cx=\"12\" \
        cy=\"12\" r=\"4\"/><path d=\"M12 2v2M4.9 4.9l1.4 1.4a3 3 0 0 1 9 9z\" fill=\"#fff\" \
        fill-rule=\"evenodd\"/></g></svg>";
    assert!(from_svg(svg).is_some_and(|icon| icon.parts.len() == 3));
    let mut random = Random(0x1234_5678_9ABC_DEF1);
    for _ in 0..5_000 {
        from_svg(&random.damage(svg));
    }
}

#[test]
fn kernel_and_files() {
    let mut route = vec![44, 0, 0, 0, 24, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    route.extend([2, 0, 0, 0, 254, 3, 0, 1, 0, 0, 0, 0]);
    route.extend([8, 0, 5, 0, 192, 0, 2, 1, 8, 0, 4, 0, 2, 0, 0, 0]);
    let seeds: [&[u8]; 6] = [
        &route,
        b"cpu  10 0 5 80 5 0 0 0 0 0\ncpu0 10 0 5 80 5 0 0 0 0 0\n",
        b"MemTotal: 2 kB\nMemAvailable: 1 kB\nPRETTY_NAME=\"x\"\n",
        b"2026-12-26 3420000000 2026-12 87100000000 boot eth0 12 34\n",
        b"12.75",
        b"{\"a b\": [1.5, {\"c\": \"x\"}], \"d\": true, \"e\": null}",
    ];
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    for seed in seeds {
        collect::read_anything(seed);
        for _ in 0..20_000 {
            collect::read_anything(&random.damage(seed));
        }
    }
}
