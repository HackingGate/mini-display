#![no_main]
use libfuzzer_sys::fuzz_target;
use std::path::Path;

fuzz_target!(|input: (u8, u8, &str)| {
    let (width, height, text) = input;
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../data");
    let size = (20 + i32::from(width), 20 + i32::from(height));
    mini_display::ui::read_anything(text, &data, size).expect("the pages can be shown");
});
