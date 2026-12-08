// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder, Rgba, RgbaImage};
use std::{fs, os::unix::fs::PermissionsExt, path::Path};

fn put(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn chunk(name: &[u8], value: &[u8]) -> Vec<u8> {
    let body = [name, value].concat();
    let crc = !body.iter().fold(!0u32, |crc, byte| (0..8).fold(crc ^ *byte as u32, |c, _| (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())));
    [&(value.len() as u32).to_be_bytes()[..], &body, &crc.to_be_bytes()].concat()
}

fn png(image: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::new();
    PngEncoder::new(&mut out).write_image(image, image.width(), image.height(), ExtendedColorType::Rgba8).unwrap();
    out
}

fn data_chunks(png: &[u8]) -> Vec<u8> {
    let (mut result, mut i) = (Vec::new(), 8);
    while i + 12 <= png.len() {
        let length = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
        if &png[i + 4..i + 8] == b"IDAT" {
            result.extend_from_slice(&png[i + 8..i + 8 + length]);
        }
        i += 12 + length;
    }
    result
}

/// A blue poster that is not part of the animation, then two red 4x4 tiles that each clear after showing.
fn poster_fixture() -> Vec<u8> {
    let be = |n: u32| n.to_be_bytes();
    let poster = png(&RgbaImage::from_pixel(30, 30, Rgba([0, 0, 255, 255])));
    let mut bytes = [&poster[..33], &chunk(b"acTL", &[be(2), be(0)].concat()), &chunk(b"IDAT", &data_chunks(&poster))].concat();
    let tile = data_chunks(&png(&RgbaImage::from_pixel(4, 4, Rgba([255, 0, 0, 255]))));
    for i in 0..2u32 {
        // sequence, width, height, x, y, delay (3 or 4)/100 s, dispose to background, no blend
        let control = [&be(2 * i)[..], &be(4), &be(4), &be(if i == 1 { 18 } else { 4 }), &be(6), &[0, 3 + i as u8, 0, 100, 1, 0]].concat();
        bytes.extend(chunk(b"fcTL", &control));
        bytes.extend(chunk(b"fdAT", &[&be(2 * i + 1)[..], &tile].concat()));
    }
    bytes.extend(chunk(b"IEND", &[]));
    bytes
}

fn base(directory: &Path) {
    let pixels = RgbaImage::from_fn(30, 30, |x, y| if (y * 30 + x) % 31 == 0 { Rgba([0xee, 0xee, 0xee, 0xff]) } else { Rgba([0; 4]) });
    put(&directory.join("cursors/default"), &xcursor::encode(&[xcursor::Image { size: 30, pixels, hot: (3, 2), delay: 0 }]).unwrap());
}

fn sandbox(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("doroshell-cursor-{name}-{}", std::process::id()));
    fs::remove_dir_all(&root).ok();
    fs::create_dir_all(root.join("home")).unwrap();
    fs::canonicalize(root).unwrap()
}

fn cli(arguments: &[&str]) -> Result<String, String> {
    run(&arguments.iter().map(|a| a.to_string()).collect::<Vec<_>>()).map_err(|failure| match failure {
        Failure::Help => "help".into(),
        Failure::Usage(message) | Failure::Message(message) => message,
    })
}

#[test]
fn command_line() {
    assert_eq!(cli(&["--help"]).unwrap_err(), "help");
    assert_eq!(cli(&["--bogus"]).unwrap_err(), "Unknown option 'bogus'.");
    assert_eq!(cli(&["--image"]).unwrap_err(), "Missing value after '--image'.");
    assert_eq!(cli(&["--apply=1"]).unwrap_err(), "Unexpected value after '--apply'.");
    for wrong in [&["x"][..], &["--apply", "--plan"], &["--asset", "gif", "--gif=a"], &["--asset", "png"]] {
        assert_eq!(cli(wrong).unwrap_err(), "Incompatible cursor options.");
    }
}

#[test]
fn install_and_restore() {
    let root = sandbox("test");
    let (home, base_directory, animation) = (root.join("home"), root.join("base"), root.join("fixture.apng"));
    base(&base_directory);
    put(&animation, &poster_fixture());
    let decoded = art::decode(Some(&poster_fixture())).unwrap();
    assert_eq!(decoded.frames.iter().map(|f| f.1).collect::<Vec<_>>(), [30, 40], "poster and frame timing");
    let pixel = |frame: usize, x| decoded.frames[frame].0.get_pixel(x, 6).0;
    assert!(pixel(0, 4) == [255, 0, 0, 255] && pixel(1, 4) == [0; 4] && pixel(1, 18) == [255, 0, 0, 255], "APNG disposal and canvas offsets");

    let (configuration, theme, receipt) = (home.join(".config/lxqt/session.conf"), home.join(".icons/DoroShell-Loading"), home.join(".local/state/lxqt-comfort/cursor-install.json"));
    put(&configuration, b"[Mouse]\ncursor_theme=base\n[Other]\ncustom=yes\n");
    let original = fs::read(&configuration).unwrap();
    let (anim, cursor) = (animation.to_str().unwrap(), |name: &str| theme.join("cursors").join(name));
    let run = |flags: &[&str]| cli(&[&["--base", base_directory.to_str().unwrap(), "--home", home.to_str().unwrap()], flags].concat());

    let plan = run(&["--plan"]).unwrap();
    assert!(plan.ends_with("Plan only.") && plan.contains(".icons/DoroShell-Loading/cursors/wait\n") && !theme.exists() && !receipt.exists(), "plan writes nothing; bundled APNG decodes");
    run(&["--plan", "--asset", "gif"]).expect("bundled GIF decodes");
    put(&cursor("arrow"), b"prior arrow");
    fs::set_permissions(cursor("arrow"), fs::Permissions::from_mode(0o600)).unwrap();
    run(&["--image", anim, "--pink-pointer", "--apply"]).unwrap();
    let baseline = fs::read(&receipt).unwrap();
    assert_eq!(fs::metadata(&receipt).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(run(&["--image", anim, "--pink-pointer", "--apply"]).unwrap(), "Cursor already matches.\nSettings saved. Restart affected applications or use your next login.");
    assert_eq!(fs::read(&receipt).unwrap(), baseline, "repeat preserves baseline");

    let images = xcursor::load(&fs::read(cursor("wait")).unwrap(), None).unwrap();
    assert_eq!(images.len(), 10);
    for (i, frame) in images.iter().enumerate() {
        assert_eq!((frame.delay, frame.hot), (if i % 2 == 1 { 40 } else { 30 }, (frame.size / 2, frame.size / 2)), "hotspot and delay");
        if frame.size == 30 {
            assert_eq!(frame.pixels.get_pixel(if i % 2 == 1 { 18 } else { 4 }, 6).0, [255, 0, 0, 255], "pixel matches APNG");
        }
    }
    let pointers = xcursor::load(&fs::read(cursor("default")).unwrap(), Some(30)).unwrap();
    assert_eq!((pointers[0].hot, pointers[0].pixels.get_pixel(0, 0).0), ((3, 2), [249, 130, 230, 255]), "pink pointer keeps its hotspot");
    assert!(fs::read(cursor("left_ptr")).unwrap() == fs::read(cursor("default")).unwrap() && fs::read(cursor("watch")).unwrap() == fs::read(cursor("wait")).unwrap(), "aliases");
    assert_eq!(fs::metadata(cursor("arrow")).unwrap().permissions().mode() & 0o777, 0o600, "replaced file keeps its mode");

    run(&["--gif", anim, "--apply"]).unwrap();
    assert!(fs::read(cursor("arrow")).unwrap() == b"prior arrow" && !cursor("default").exists(), "restore previous optional pointer");
    let managed = fs::read(&configuration).unwrap();
    assert_eq!(managed, b"[Mouse]\ncursor_theme=DoroShell-Loading\n[Other]\ncustom=yes\n");
    let edited = [&managed[..], b"# personal\n"].concat();
    put(&configuration, &edited);
    assert!(run(&["--rollback"]).is_err() && fs::read(&configuration).unwrap() == edited, "conflict refused");
    put(&configuration, &managed);

    // Either side of an interrupted apply checkpoint.
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    let entry = &mut record[".config/lxqt/session.conf"];
    entry["pending_from"] = transaction::sha256(&original).into();
    entry["pending_mode"] = entry["mode"].clone();
    put(&receipt, serde_json::to_string_pretty(&record).unwrap().as_bytes());
    put(&configuration, &original);
    run(&["--gif", anim, "--apply"]).unwrap();
    assert_eq!(fs::read(&configuration).unwrap(), managed, "interrupted receipt reapplied");
    run(&["--rollback"]).unwrap();
    assert!(fs::read(&configuration).unwrap() == original && fs::read(cursor("arrow")).unwrap() == b"prior arrow" && !receipt.exists() && !cursor("wait").exists(), "full rollback");
    assert_eq!(run(&["--rollback"]).unwrap(), "No managed cursor theme.\nSettings saved. Restart affected applications or use your next login.");

    let linked = root.join("symlink-home");
    fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(&root, linked.join(".icons")).unwrap();
    let refused = cli(&["--base", base_directory.to_str().unwrap(), "--home", linked.to_str().unwrap(), "--image", anim]);
    assert!(refused.unwrap_err().starts_with("Refusing a symlink"), "refuse linked destinations");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn spinner_without_artwork() {
    let root = sandbox("spinner");
    base(&root.join("base"));
    let cursors = generate::generate(None, root.join("base").to_str().unwrap(), false).unwrap();
    let wait = xcursor::load(&cursors["wait"], Some(32)).unwrap();
    assert_eq!((wait.len(), wait[0].delay), (12, 70));
    // The brightest spoke points up-left of twelve o'clock in the first frame; the centre stays clear.
    assert!(wait[0].pixels.get_pixel(11, 6)[3] > 200 && wait[0].pixels.get_pixel(16, 16)[3] == 0 && wait[0].pixels != wait[1].pixels);
    fs::remove_dir_all(root).unwrap();
}

/// Run with DISPLAY set to a private X server: `cargo test -p doroshell-cursor -- --ignored`.
#[test]
#[ignore = "needs a private X display"]
fn x_server_shows_the_theme() {
    use x11rb::{connection::Connection, cursor::Handle, protocol::{xfixes::ConnectionExt as _, xproto::{ChangeWindowAttributesAux, ConnectionExt as _}}, resource_manager::Database};
    let root = sandbox("x");
    let home = root.join("home");
    cli(&["--home", home.to_str().unwrap(), "--apply"]).unwrap();
    // x11rb finds themes the way libXcursor does: ~/.icons first, then the system directories.
    std::env::set_var("HOME", &home);
    std::env::set_var("XCURSOR_THEME", "DoroShell-Loading");
    std::env::set_var("XCURSOR_SIZE", "32");
    std::env::remove_var("XCURSOR_PATH");
    let (connection, screen) = x11rb::connect(None).unwrap();
    let window = connection.setup().roots[screen].root;
    connection.xfixes_query_version(4, 0).unwrap().reply().unwrap();
    let handle = Handle::new(&connection, screen, &Database::new_from_data(b"")).unwrap().reply().unwrap();
    let shots = std::env::var_os("DOROSHELL_CURSOR_SHOTS").map(std::path::PathBuf::from);
    for name in ["wait", "progress", "left_ptr"] {
        let cursor = handle.load_cursor(&connection, name).unwrap();
        connection.change_window_attributes(window, &ChangeWindowAttributesAux::new().cursor(cursor)).unwrap();
        connection.warp_pointer(x11rb::NONE, window, 0, 0, 0, 0, 200, 200).unwrap();
        let mut shown = Vec::new();
        for _ in 0..40 {
            let image = connection.xfixes_get_cursor_image().unwrap().reply().unwrap();
            let frame = (image.width, image.height, image.xhot, image.yhot, image.cursor_image.clone());
            // Until its next sprite update the server still reports the previous, empty 1x1 root cursor.
            if image.width > 1 && !shown.contains(&frame) {
                shown.push(frame);
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        if let Some(directory) = &shots {
            for (i, (width, height, _, _, argb)) in shown.iter().enumerate() {
                let rgba = argb.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
                RgbaImage::from_raw(*width as u32, *height as u32, rgba).unwrap().save(directory.join(format!("{name}-{i}.png"))).unwrap();
            }
        }
        if name == "left_ptr" {
            assert!(shown.len() == 1 && shown[0].4.iter().any(|p| *p != 0), "ordinary pointer comes from the inherited theme");
            continue;
        }
        let ours = xcursor::load(&fs::read(home.join(".icons/DoroShell-Loading/cursors").join(name)).unwrap(), Some(32)).unwrap();
        assert!(shown.len() > 1, "{name} animates");
        for (width, height, xhot, yhot, argb) in &shown {
            let found = ours.iter().any(|f| {
                let pixels: Vec<u32> = f.pixels.pixels().map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]])).collect();
                (f.pixels.width(), f.pixels.height(), f.hot.0, f.hot.1) == (*width as u32, *height as u32, *xhot as u32, *yhot as u32) && pixels == *argb
            });
            let closest = ours.iter().map(|f| f.pixels.pixels().zip(argb).filter(|(p, shown)| u32::from_be_bytes([p[3], p[0], p[1], p[2]]) != **shown).count()).min();
            assert!(found, "the server shows a {width}x{height} frame with hotspot {xhot},{yhot} that is not in the {name} file; closest differs in {closest:?} pixels");
        }
    }
    fs::remove_dir_all(root).unwrap();
}
