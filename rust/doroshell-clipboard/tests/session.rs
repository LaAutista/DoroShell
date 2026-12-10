// SPDX-License-Identifier: GPL-2.0-or-later
//! The running service against a test client on a private X display. Skipped unless
//! DOROSHELL_TEST_DISPLAY names the display in DISPLAY, so it can never touch a real desktop.
use doroshell_clipboard::entry::{self, Entry, Picture};
use doroshell_clipboard::selection::{Owner, X};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;

const SERVICE: &str = env!("CARGO_BIN_EXE_doroshell-clipboard");

/// Answer selection requests as the test client until `done` or the time is up.
fn pump(x: &X, owner: &mut Owner, ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_millis(ms);
    loop {
        while let Ok(Some(event)) = x.conn.poll_for_event() {
            owner.handle(x, &event);
        }
        if done() {
            return true;
        }
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn copy(items: &[(&str, &[u8])], image: Option<Picture>) -> Rc<Entry> {
    Rc::new(Entry { formats: items.iter().map(|(name, bytes)| (name.to_string(), bytes.to_vec())).collect(), image, ..Entry::default() })
}

#[test]
fn service_on_private_display() {
    let display = std::env::var("DOROSHELL_TEST_DISPLAY").unwrap_or_default();
    if display.is_empty() || std::env::var("DISPLAY").ok() != Some(display) {
        eprintln!("skipped: DOROSHELL_TEST_DISPLAY is not this DISPLAY");
        return;
    }
    let home = std::env::temp_dir().join(format!("dc-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    let run = |arguments: &[&str]| {
        let mut command = Command::new(SERVICE);
        command.args(arguments).env("HOME", &home).env("TMPDIR", &home).env("XDG_RUNTIME_DIR", &home).env_remove("DBUS_SESSION_BUS_ADDRESS");
        command
    };
    assert_eq!(run(&["--bogus"]).status().unwrap().code(), Some(2));
    assert_eq!(run(&["--show", "--stop"]).status().unwrap().code(), Some(2));
    assert_eq!(run(&["--stop"]).status().unwrap().code(), Some(0), "nothing to stop is not an error");

    let x = X::connect().unwrap();
    let mut owner = Owner::default();
    // What the capture child reports while this client owns the clipboard.
    let capture = |x: &X, owner: &mut Owner| {
        let mut child = run(&["--capture"]).stdout(Stdio::piped()).spawn().unwrap();
        assert!(pump(x, owner, 3000, || child.try_wait().unwrap().is_some()));
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        output.stdout
    };
    let mut service = run(&[]).spawn().unwrap();
    pump(&x, &mut owner, 450, || false);
    assert!(service.try_wait().unwrap().is_none(), "service runs (a socket path over 108 bytes stops it: keep TMPDIR short)");

    // A copy the service can keep completely is taken over, so it survives its source.
    assert!(owner.publish(&x, copy(&[("UTF8_STRING", b"synthetic copy"), ("text/plain", b"synthetic copy")], None), false));
    assert!(pump(&x, &mut owner, 3000, || ![0, x.window].contains(&x.owner())), "service took the selection over");
    assert_eq!(x.fetch("UTF8_STRING", 100).unwrap(), b"synthetic copy");
    assert_eq!(x.fetch("TEXT", 100).unwrap(), b"synthetic copy");
    assert_eq!(x.target_names(), ["TARGETS", "UTF8_STRING", "text/plain", "TEXT"]);

    // A format the service does not keep stays with its source.
    let mixed = copy(&[("UTF8_STRING", b"rich"), ("application/x-fixture", b"original")], None);
    assert!(owner.publish(&x, mixed, false));
    pump(&x, &mut owner, 400, || false);
    assert_eq!(x.owner(), x.window);
    let seen = entry::decode(&capture(&x, &mut owner)).unwrap();
    assert_eq!((seen.text.as_str(), seen.complete), ("rich", false));

    // When such a source exits, the formats that were kept take its place.
    let source = X::connect().unwrap();
    let (mut theirs, gone) = (Owner::default(), source.window);
    assert!(theirs.publish(&source, copy(&[("UTF8_STRING", b"left behind"), ("application/x-fixture", b"private")], None), false));
    pump(&source, &mut theirs, 600, || false);
    assert_eq!(x.owner(), gone);
    drop((source, theirs));
    assert!(pump(&x, &mut owner, 3000, || ![0, gone].contains(&x.owner())), "service kept the copy of a closed program");
    assert_eq!(x.fetch("UTF8_STRING", 100).unwrap(), b"left behind");
    assert!(x.fetch("application/x-fixture", 100).is_none());

    // A password manager's hint keeps the copy out of the history altogether.
    let secret = copy(&[("UTF8_STRING", b"hunter2"), ("x-kde-passwordManagerHint", b"secret")], None);
    assert!(owner.publish(&x, secret, false));
    assert_eq!(capture(&x, &mut owner), b"null");
    pump(&x, &mut owner, 400, || false);
    assert_eq!(x.owner(), x.window);

    // Large data travels in INCR pieces in both directions and comes back unchanged.
    let large: Vec<u8> = (0..1_500_000u32).map(|i| b'a' + (i % 23) as u8).collect();
    assert!(owner.publish(&x, copy(&[("UTF8_STRING", b"large"), ("text/html", &large)], None), false));
    assert!(pump(&x, &mut owner, 3000, || ![0, x.window].contains(&x.owner())), "large copy taken over");
    assert!(x.fetch("text/html", entry::MAX_ENTRY).unwrap() == large);
    assert!(x.fetch("text/html", 1000).is_none(), "reader refuses more than its limit");

    // An image is kept as pixels and offered again as PNG and BMP.
    let pixels: Vec<u8> = (0..300 * 200u32).flat_map(|i| [(i % 251) as u8, (i / 300) as u8, (i % 7 * 30) as u8, 255]).collect();
    let photo = Picture { width: 300, height: 200, rgba: pixels.clone() };
    let png = copy(&[], Some(photo)).data("image/png", false).unwrap().1;
    assert!(owner.publish(&x, copy(&[], Some(Picture { width: 300, height: 200, rgba: pixels.clone() })), false));
    assert!(pump(&x, &mut owner, 3000, || ![0, x.window].contains(&x.owner())), "image taken over");
    assert_eq!(x.target_names(), ["TARGETS", "image/png", "image/bmp"]);
    assert!(x.fetch("image/png", entry::MAX_ENTRY).unwrap() == png);
    let bmp = image::load_from_memory_with_format(&x.fetch("image/bmp", entry::MAX_ENTRY).unwrap(), image::ImageFormat::Bmp).unwrap();
    assert!(bmp.into_rgba8().into_raw() == pixels);

    // A second start finds the first and leaves; --show and --stop reach it.
    assert_eq!(run(&[]).status().unwrap().code(), Some(0));
    assert!(service.try_wait().unwrap().is_none());
    assert_eq!(run(&["--show"]).status().unwrap().code(), Some(0));
    pump(&x, &mut owner, 500, || false);
    assert_eq!(run(&["--stop"]).status().unwrap().code(), Some(0));
    let end = Instant::now() + Duration::from_millis(2500);
    while service.try_wait().unwrap().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = service.try_wait().unwrap();
    if status.is_none() {
        service.kill().unwrap();
    }
    assert_eq!(status.and_then(|s| s.code()), Some(0));
    let left: Vec<_> = std::fs::read_dir(&home).unwrap().flatten().map(|f| f.file_name()).filter(|n| n.to_string_lossy().starts_with("doroshell-clipboard-")).collect();
    assert!(left.is_empty(), "socket and lock removed: {left:?}");
    std::fs::remove_dir_all(&home).unwrap();
}
