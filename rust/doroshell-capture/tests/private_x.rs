// SPDX-License-Identifier: GPL-2.0-or-later
//! The real program on a private X server with real pointer and key input (port of
//! native/capture/private_test.cpp, plus the clipboard). Runs only when DOROSHELL_TEST_DISPLAY names a
//! private X server (never the desktop in use):
//! `DOROSHELL_TEST_DISPLAY=:102 cargo test -p doroshell-capture --test private_x`.
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;


fn pattern(x: usize, y: usize) -> [u8; 3] {
    [(x % 256) as u8, (y % 256) as u8, ((x >> 8) * 8 + (y >> 8)) as u8]
}

fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
    let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut rgb).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgb);
    (info.width, info.height, rgb)
}

/// The pattern pixels of the inclusive rectangle (left, top)..(right, bottom).
fn expected(left: usize, top: usize, right: usize, bottom: usize) -> Vec<u8> {
    (top..=bottom).flat_map(|y| (left..=right).flat_map(move |x| pattern(x, y))).collect()
}

fn wait(child: &mut Child, limit: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(start.elapsed() < limit, "capture did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn capture_on_a_private_display() {
    let Ok(display) = std::env::var("DOROSHELL_TEST_DISPLAY") else {
        eprintln!("skipped: DOROSHELL_TEST_DISPLAY is not set");
        return;
    };
    let home = std::env::temp_dir().join(format!("doroshell-capture-private-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let outcome = std::panic::catch_unwind(|| scenario(&display, &home));
    std::fs::remove_dir_all(&home).unwrap();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

fn scenario(display: &str, home: &std::path::Path) {
    let (c, screen) = x11rb::connect(Some(display)).unwrap();
    let screen = &c.setup().roots[screen];
    let root = screen.root;
    let size = (screen.width_in_pixels, screen.height_in_pixels);
    // An unmanaged window that shows a different colour in every pixel.
    let window = c.generate_id().unwrap();
    let look = xproto::CreateWindowAux::new().override_redirect(1).event_mask(xproto::EventMask::PROPERTY_CHANGE);
    c.create_window(screen.root_depth, window, root, 0, 0, size.0, size.1, 0, xproto::WindowClass::INPUT_OUTPUT, screen.root_visual, &look).unwrap();
    let gc = c.generate_id().unwrap();
    c.create_gc(gc, window, &xproto::CreateGCAux::new()).unwrap();
    let paint = || {
        c.map_window(window).unwrap();
        for y in (0..size.1 as usize).step_by(100) {
            let rows: Vec<u8> = (y..y + 100).flat_map(|y| (0..size.0 as usize).flat_map(move |x| pattern(x, y))).collect::<Vec<u8>>().chunks(3).flat_map(|p| [p[2], p[1], p[0], 0]).collect();
            c.put_image(xproto::ImageFormat::Z_PIXMAP, window, gc, size.0, 100, 0, y as i16, 0, screen.root_depth, &rows).unwrap();
        }
        c.sync().unwrap();
    };
    let input = |kind: u8, detail: u8, x: i16, y: i16| {
        c.xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, root, x, y, 0).unwrap();
        c.sync().unwrap();
        std::thread::sleep(Duration::from_millis(35));
    };
    let keys = c.get_keyboard_mapping(c.setup().min_keycode, c.setup().max_keycode - c.setup().min_keycode + 1).unwrap().reply().unwrap();
    let key = |symbol: u32| {
        let index = keys.keysyms.chunks(keys.keysyms_per_keycode as usize).position(|symbols| symbols[0] == symbol).expect("missing X11 keycode");
        let code = c.setup().min_keycode + index as u8;
        input(xproto::KEY_PRESS_EVENT, code, 0, 0);
        input(xproto::KEY_RELEASE_EVENT, code, 0, 0);
    };
    const RETURN: u32 = 0xff0d;
    const ESCAPE: u32 = 0xff1b;
    // Start the program and wait for its first line.
    let start = |arguments: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_doroshell-screenshot"))
            .args(arguments)
            .env("DISPLAY", display)
            .env("HOME", home)
            .env("XDG_RUNTIME_DIR", home)
            .env("XDG_SESSION_TYPE", "x11")
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        (child, line)
    };
    let frozen = |arguments: &[&str]| {
        paint();
        let (child, line) = start(arguments);
        assert_eq!(line, "FROZEN\n", "capture not frozen");
        // The desktop changes after the freeze: the overlay must keep showing the frozen frame.
        c.unmap_window(window).unwrap();
        let shown = || {
            let seen = c.get_image(xproto::ImageFormat::Z_PIXMAP, root, 700, 500, 1, 1, !0).unwrap().reply().unwrap().data;
            [seen[2], seen[1], seen[0]] == pattern(700, 500)
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !shown() {
            assert!(Instant::now() < deadline, "the overlay does not cover the desktop with the frozen frame");
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(300));
        child
    };
    input(xproto::MOTION_NOTIFY_EVENT, 0, 400, 300);

    for action in ["full", "crop", "cancel", "exists"] {
        let path = home.join(action);
        if action == "exists" {
            std::fs::write(&path, "preserve").unwrap();
        }
        let mut child = frozen(&["--notify", "--output", path.to_str().unwrap()]);
        if action == "crop" {
            input(xproto::MOTION_NOTIFY_EVENT, 0, 125, 200);
            input(xproto::BUTTON_PRESS_EVENT, 1, 0, 0);
            input(xproto::MOTION_NOTIFY_EVENT, 0, 299, 355);
            input(xproto::BUTTON_RELEASE_EVENT, 1, 0, 0);
        }
        key(if action == "cancel" { ESCAPE } else { RETURN });
        let status = wait(&mut child, Duration::from_secs(3));
        match action {
            "cancel" => assert!(status.success() && !path.exists(), "cancel wrote a file"),
            "exists" => assert!(!status.success() && std::fs::read(&path).unwrap() == b"preserve", "overwrote existing file"),
            _ => {
                assert!(status.success());
                assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600, "capture output permissions");
                let (width, height, rgb) = decode(&std::fs::read(&path).unwrap());
                let area = if action == "crop" { (125, 200, 299, 355) } else { (0, 0, size.0 as usize - 1, size.1 as usize - 1) };
                assert_eq!((width as usize, height as usize), (area.2 - area.0 + 1, area.3 - area.1 + 1));
                assert!(rgb == expected(area.0, area.1, area.2, area.3), "saved pixels differ ({action})");
            }
        }
    }

    // Without --output the image goes to the clipboard and the program stays to serve it.
    let mut owner = frozen(&["--notify"]);
    let (mut second, line) = start(&["--notify"]);
    assert_eq!(line, "BUSY\n", "a second capture while the overlay is open");
    assert!(wait(&mut second, Duration::from_secs(3)).success());
    input(xproto::MOTION_NOTIFY_EVENT, 0, 300, 100);
    input(xproto::BUTTON_PRESS_EVENT, 1, 0, 0);
    input(xproto::MOTION_NOTIFY_EVENT, 0, 520, 180);
    input(xproto::BUTTON_RELEASE_EVENT, 1, 0, 0);
    let atom = |name: &str| c.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    let (clipboard, png, targets, slot, incr) = (atom("CLIPBOARD"), atom("image/png"), atom("TARGETS"), atom("DORO_TEST"), atom("INCR"));
    // Whatever was copied before is ours now, so a new owner can only be the capture.
    c.set_selection_owner(window, clipboard, x11rb::CURRENT_TIME).unwrap();
    key(RETURN);
    let deadline = Instant::now() + Duration::from_secs(3);
    while c.get_selection_owner(clipboard).unwrap().reply().unwrap().owner == window {
        assert!(Instant::now() < deadline, "the capture did not take the clipboard");
        std::thread::sleep(Duration::from_millis(20));
    }
    let fetch = |target| {
        c.convert_selection(window, clipboard, target, slot, x11rb::CURRENT_TIME).unwrap();
        c.flush().unwrap();
        loop {
            if let Event::SelectionNotify(event) = c.wait_for_event().unwrap() {
                assert_eq!(event.property, slot, "the owner refused the request");
                break;
            }
        }
        let take = || c.get_property(true, window, slot, xproto::AtomEnum::ANY, 0, u32::MAX).unwrap().reply().unwrap();
        let first = take();
        if first.type_ != incr {
            return first.value;
        }
        // In pieces: each one arrives after the last was deleted, an empty one ends the transfer.
        let mut whole = Vec::new();
        loop {
            match c.wait_for_event().unwrap() {
                Event::PropertyNotify(event) if event.atom == slot && event.state == xproto::Property::NEW_VALUE => {
                    let part = take().value;
                    if part.is_empty() {
                        return whole;
                    }
                    whole.extend(part);
                }
                _ => {}
            }
        }
    };
    assert!(fetch(targets).chunks(4).any(|target| target == png.to_ne_bytes()), "image/png is offered");
    let (width, height, rgb) = decode(&fetch(png));
    assert_eq!((width, height), (221, 81));
    assert!(rgb == expected(300, 100, 520, 180), "pasted pixels differ");
    assert!(owner.try_wait().unwrap().is_none(), "the clipboard owner stays alive");
    // The overlay is gone and its lock with it: the next Print works while the image is still on offer.
    let mut next = frozen(&["--notify"]);
    key(ESCAPE);
    assert!(wait(&mut next, Duration::from_secs(3)).success());
    assert_eq!(c.get_selection_owner(clipboard).unwrap().reply().unwrap().owner != x11rb::NONE, true, "Escape keeps the previous clipboard");
    // Another program copies something: the owner lets go and exits.
    c.set_selection_owner(window, clipboard, x11rb::CURRENT_TIME).unwrap();
    c.flush().unwrap();
    assert!(wait(&mut owner, Duration::from_secs(3)).success());

    // An image too large for one request crosses in pieces and arrives whole.
    let large: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let (data, name) = (large.clone(), display.to_string());
    let server = std::thread::spawn(move || {
        std::env::set_var("DISPLAY", name);
        doroshell_capture::x11::serve_clipboard(&data, 4096, || ()).unwrap()
    });
    while c.get_selection_owner(clipboard).unwrap().reply().unwrap().owner == window {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(fetch(png) == large, "a transfer in pieces lost or changed bytes");
    assert!(fetch(png) == large, "a second transfer in pieces");
    c.set_selection_owner(window, clipboard, x11rb::CURRENT_TIME).unwrap();
    c.flush().unwrap();
    assert!(server.join().unwrap());
}
