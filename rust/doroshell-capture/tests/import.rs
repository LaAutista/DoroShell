// SPDX-License-Identifier: GPL-2.0-or-later
//! The editor hand-off, with this program standing in for ScreenGrab (native/capture/import_test.cpp).
use doroshell_capture::import::import_screenshot;
use doroshell_capture::render::{encode_png, Image};
use std::io::Read;
use std::time::Duration;

fn pattern() -> Image {
    let mut image = Image::new(11, 8, [0, 0, 0, 255]);
    for y in 0..8 {
        for x in 0..11 {
            image.set_pixel(x, y, [(x * 17) as u8, (y * 29) as u8, (x + y) as u8, 255]);
        }
    }
    image
}

fn main() {
    let png = encode_png(&pattern()).unwrap();
    if std::env::args().any(|a| a == "--import-png") {
        let mut input = Vec::new();
        std::io::stdin().read_to_end(&mut input).unwrap();
        if input != png {
            std::process::exit(1);
        }
        let mode = std::env::var("DORO_IMPORT_TEST").unwrap_or_default();
        if mode == "silent" {
            std::thread::sleep(Duration::from_secs(10));
        }
        println!("{}", if mode == "reject" { "REJECT" } else { "IMPORTED" });
        return;
    }
    let editor = std::env::current_exe().unwrap();
    let run = |mode: &str, editor: &std::path::Path, timeout| {
        std::env::set_var("DORO_IMPORT_TEST", mode);
        import_screenshot(&png, editor, Duration::from_millis(timeout))
    };
    assert!(run("accept", &editor, 8000), "an editor that answers IMPORTED");
    assert!(!run("reject", &editor, 8000), "an editor that refuses");
    let start = std::time::Instant::now();
    assert!(!run("silent", &editor, 100), "an editor that never answers");
    assert!(start.elapsed() < Duration::from_secs(5), "the silent editor is killed at the deadline");
    assert!(!run("accept", &editor.with_extension("absent"), 8000), "no editor installed");
    println!("ok   editor transfer");
}
