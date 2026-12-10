// SPDX-License-Identifier: GPL-2.0-or-later
use crate::palette::{edits, generate, palette, Edit, PRESETS};
use crate::transaction::{change, layout, status, Wm};
use crate::{unb64, Res};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// Stands in for xfconf so the tests never reach a real session.
struct Fake(RefCell<Res<Option<String>>>, RefCell<Vec<Option<String>>>);
impl Fake {
    fn new(theme: Option<&str>) -> Fake {
        Fake(RefCell::new(Ok(theme.map(String::from))), RefCell::default())
    }
    fn theme(&self) -> Option<String> {
        self.0.borrow().clone().unwrap()
    }
}
impl Wm for Fake {
    fn get(&self) -> Res<Option<String>> {
        self.0.borrow().clone()
    }
    fn set(&self, theme: Option<&str>) -> Res<()> {
        *self.0.borrow_mut() = Ok(theme.map(String::from));
        self.1.borrow_mut().push(theme.map(String::from));
        Ok(())
    }
}

fn put(name: &str, bytes: &[u8]) {
    fs::create_dir_all(name.rsplit_once('/').unwrap().0).unwrap();
    fs::write(name, bytes).unwrap();
}
fn get(name: &str) -> Vec<u8> {
    fs::read(name).unwrap_or_else(|_| panic!("read {name}"))
}
fn has(haystack: &[u8], needle: &str) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
}
fn exists(name: &str) -> bool {
    fs::symlink_metadata(name).is_ok()
}
fn chmod(name: &str, mode: u32) {
    fs::set_permissions(name, fs::Permissions::from_mode(mode)).unwrap();
}
fn home() -> (tempfile::TempDir, String) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().to_str().unwrap().to_string();
    (tmp, home)
}
const SETTINGS: &[u8] = b"[General]\r\nicon_theme =custom\r\n[Extra]\r\nkeep=true\r\n";

#[test]
fn xfwm4_theme_is_complete() {
    for preset in PRESETS {
        let p = palette(preset).unwrap();
        let list = edits(preset, 1.0).unwrap();
        let dir = ".local/share/themes/DoroShell/xfwm4/";
        let theme: Vec<&Edit> = list.iter().filter(|e| e.path.starts_with(dir)).collect();
        assert_eq!(theme.len(), 1 + 2 * 12 + 9 * 4);
        for part in ["themerc", "title-3-active.xpm", "top-left-inactive.xpm", "bottom-right-active.xpm", "close-prelight.xpm"] {
            assert!(theme.iter().any(|e| e.path == format!("{dir}{part}")), "{part}");
        }
        for e in theme {
            let text = String::from_utf8(unb64(&e.desired).unwrap()).unwrap();
            assert!(!text.contains('@'), "unfilled template in {}", e.path);
            if !e.path.ends_with(".xpm") {
                assert!(text.contains(&format!("active_text_color={}\n", p["ink"])));
                continue;
            }
            // Header "w h colours 1", then that many colours and h rows of w pixels.
            let rows: Vec<&str> = text.lines().filter(|l| l.starts_with('"')).map(|l| l.split('"').nth(1).unwrap()).collect();
            let head: Vec<usize> = rows[0].split(' ').map(|n| n.parse().unwrap()).collect();
            assert_eq!(rows.len(), 1 + head[2] + head[1], "{}", e.path);
            assert!(rows[1 + head[2]..].iter().all(|r| r.len() == head[0]), "{}", e.path);
            assert!(!text.contains("None"), "frame pieces must be opaque without a compositor");
        }
    }
    assert!(edits("pink", 1.0).is_err());
    let (_tmp, home) = home();
    let out = format!("{home}/out");
    generate("polar", &out).unwrap();
    assert!(exists(&format!("{out}/.local/share/themes/DoroShell/xfwm4/close-active.xpm")));
    assert!(generate("polar", &out).is_err(), "existing directory refused");
}

#[test]
fn xfwm4_frame_follows_the_saved_scale() {
    let size = |scale: f32, part: &str| {
        let list = edits("windows", scale).unwrap();
        let e = list.iter().find(|e| e.path.ends_with(&format!("/xfwm4/{part}.xpm"))).unwrap();
        let text = String::from_utf8(unb64(&e.desired).unwrap()).unwrap();
        text.lines().find(|l| l.starts_with('"')).unwrap().split(' ').take(2).collect::<Vec<_>>().join(" ")
    };
    assert_eq!((size(1.0, "close-active"), size(1.0, "title-1-active")), ("\"22 24".into(), "\"8 24".into()));
    assert_eq!((size(1.5, "close-active"), size(1.5, "top-left-active")), ("\"33 36".into(), "\"6 36".into()));
    assert_eq!(size(2.0, "bottom-active"), "\"8 8");
    let (_tmp, home) = home();
    assert_eq!(crate::transaction::ui_scale(&home), 1.0, "no saved scale");
    fs::create_dir_all(format!("{home}/.config/doroshell")).unwrap();
    for (saved, scale) in [("{\"scale\":150}", 1.5), ("{\"scale\":130}", 1.0), ("not json", 1.0)] {
        fs::write(format!("{home}/.config/doroshell/display.json"), saved).unwrap();
        assert_eq!(crate::transaction::ui_scale(&home), scale, "{saved}");
    }
}

#[test]
fn layout_requires_standard_config_home() {
    assert!(layout("/h", None).is_ok() && layout("/h", Some("")).is_ok() && layout("/h", Some("/h/.config/")).is_ok());
    assert!(layout("/h", Some("/elsewhere")).is_err());
}

#[test]
fn apply_switch_restore() {
    let (_tmp, home) = home();
    let home = home.as_str();
    let wm = Fake::new(Some("Default"));
    let ini = format!("{home}/.config/lxqt/lxqt.conf");
    let manifest = format!("{home}/.local/state/doroshell/theme.json");
    let themerc = format!("{home}/.local/share/themes/DoroShell/xfwm4/themerc");
    put(&ini, SETTINGS);
    chmod(&ini, 0o640);
    assert_eq!(status(home).unwrap(), json!({"apps": "dark", "managed": false, "pending": false, "preset": "windows"}));
    assert_eq!(status(home).unwrap().to_string(), r#"{"apps":"dark","managed":false,"pending":false,"preset":"windows"}"#);
    let preview = change(home, "windows", true, false, &wm).unwrap();
    assert!(preview.contains(&".config/lxqt/lxqt.conf".to_string()) && preview.contains(&"Xfwm4 theme".to_string()));
    assert!(!exists(&manifest) && get(&ini) == SETTINGS && wm.theme().as_deref() == Some("Default"), "preview is read-only");
    assert_eq!(change(home, "windows", false, true, &wm).unwrap(), ["Theme settings already match."]);
    for preset in PRESETS {
        change(home, preset, false, false, &wm).unwrap();
        let raw = get(&manifest);
        assert_eq!(status(home).unwrap()["preset"], preset, "selected preset");
        assert_eq!(change(home, preset, false, false, &wm).unwrap(), ["Theme settings already match."]);
        assert!(get(&manifest) == raw, "repeat stable");
        assert_eq!(wm.theme().as_deref(), Some("DoroShell"));
        let ink = &palette(preset).unwrap()["ink"];
        assert!(has(&get(&themerc), &format!("active_text_color={ink}\n")), "Xfwm4 theme follows the palette");
        assert!(has(&get(&ini), "icon_theme =breeze") && has(&get(&ini), "[Extra]\r\nkeep=true\r\n"), "scoped INI edit");
        assert_eq!(fs::metadata(&ini).unwrap().permissions().mode() & 0o777, 0o640);
    }
    let doro = Some("DoroShell".to_string());
    let reloads = [vec![doro.clone()], vec![None, doro.clone()], vec![None, doro.clone()], vec![None, doro]].concat();
    assert_eq!(*wm.1.borrow(), reloads, "each palette switch makes Xfwm4 reread the theme");
    let receipt: Value = serde_json::from_slice(&get(&manifest)).unwrap();
    assert_eq!(receipt["xfwm4"], json!({"after": "DoroShell", "before": "Default"}), "original WM theme kept across switches");
    assert_eq!(fs::metadata(&manifest).unwrap().permissions().mode() & 0o777, 0o600);
    let expected = get(&ini);
    put(&ini, &[expected.as_slice(), b"# unrelated\r\n"].concat());
    change(home, "windows", false, true, &wm).unwrap();
    assert!(has(&get(&ini), "# unrelated\r\n") && has(&get(&ini), "icon_theme =custom\r\n"), "personal INI change preserved");
    assert!(!exists(&manifest) && !exists(&format!("{home}/.config/katerc")) && !exists(&themerc), "exact absence restored");
    assert_eq!(wm.theme().as_deref(), Some("Default"), "WM theme restored");

    put(&ini, SETTINGS);
    change(home, "windows", false, false, &wm).unwrap();
    let sheet = format!("{home}/.config/doroshell/panel-theme.qss");
    let original = get(&sheet);
    put(&sheet, &[original.as_slice(), b"/* mine */"].concat());
    let before = get(&manifest);
    assert!(change(home, "spring", false, false, &wm).is_err(), "conflict preflight");
    assert!(get(&manifest) == before && status(home).unwrap()["preset"] == "windows");
    put(&sheet, &original);
    // A WM theme the user picked afterwards is theirs to keep.
    wm.set(Some("Kokodi")).unwrap();
    change(home, "windows", false, true, &wm).unwrap();
    assert!(get(&ini) == SETTINGS && wm.theme().as_deref() == Some("Kokodi"), "unchanged file restored byte for byte");

    // No previous WM theme: restoring resets the property.
    let unset = Fake::new(None);
    change(home, "heretic", false, false, &unset).unwrap();
    assert!(has(&get(&ini), "icon_theme =breeze-dark"));
    change(home, "windows", false, true, &unset).unwrap();
    assert_eq!(unset.theme(), None);

    let link = format!("{home}/.config/dolphinrc");
    std::os::unix::fs::symlink(&ini, &link).unwrap();
    assert!(change(home, "polar", false, false, &wm).unwrap_err().contains("symbolic link"));
    assert!(get(&ini) == SETTINGS && !exists(&manifest));
}

#[test]
fn missing_xfconf_is_skipped() {
    let (_tmp, home) = home();
    let home = home.as_str();
    let manifest = format!("{home}/.local/state/doroshell/theme.json");
    let absent = Fake(RefCell::new(Err("xfconf-query is not available".into())), RefCell::default());
    let out = change(home, "polar", false, false, &absent).unwrap();
    assert_eq!(out.last().unwrap(), "Xfwm4 theme skipped: xfconf-query is not available");
    assert!(exists(&format!("{home}/.local/share/themes/DoroShell/xfwm4/themerc")));
    let receipt: Value = serde_json::from_slice(&get(&manifest)).unwrap();
    assert!(receipt.get("xfwm4").is_none());
    // Once xfconf answers, the same apply selects the theme and records what it replaced.
    let wm = Fake::new(Some("Default"));
    assert_eq!(change(home, "polar", false, false, &wm).unwrap(), ["Xfwm4 theme"]);
    assert_eq!(wm.theme().as_deref(), Some("DoroShell"));
    // A daemon that exists but cannot be reached keeps the receipt, so the restore can be repeated.
    let unreachable = Fake(RefCell::new(Err("no bus".into())), RefCell::default());
    assert!(change(home, "windows", false, true, &unreachable).unwrap_err().contains("Nothing was changed"));
    assert!(exists(&manifest) && exists(&format!("{home}/.local/share/themes/DoroShell/xfwm4/themerc")));
    let out = change(home, "windows", false, true, &absent).unwrap();
    assert!(out.last().unwrap().starts_with("Xfwm4 theme skipped") && !exists(&manifest));
}

#[test]
fn daemon_home_is_read_from_its_environment() {
    use crate::transaction::config_dir;
    assert_eq!(config_dir(["HOME=/a", "X=1"].into_iter()).unwrap().to_str(), Some("/a/.config"));
    assert_eq!(config_dir(["XDG_CONFIG_HOME=/b/c", "HOME=/a"].into_iter()).unwrap().to_str(), Some("/b/c"));
    assert!(config_dir(["X=1"].into_iter()).is_none());
}

#[test]
fn cxx_openbox_receipt_and_journal_are_refused() {
    let (_tmp, home) = home();
    let home = home.as_str();
    let wm = Fake::new(Some("Default"));
    let manifest = format!("{home}/.local/state/doroshell/theme.json");
    let pending = format!("{home}/.local/state/doroshell/theme-native-pending.json");
    let ini = format!("{home}/.config/lxqt/lxqt.conf");
    put(&ini, SETTINGS);
    let rc = json!({".config/openbox/rc.xml": {"data": null, "mode": 0o644}});
    put(&manifest, json!({"backup": rc, "edits": [], "version": 1}).to_string().as_bytes());
    chmod(&manifest, 0o600);
    for restore in [false, true] {
        assert!(change(home, "windows", false, restore, &wm).unwrap_err().contains("0.3.0-rc.2"));
    }
    fs::remove_file(&manifest).unwrap();
    let journal = json!({"version": 1, "preset": "polar", "restore": false, "files": rc, "receipt": {"data": null, "mode": 0o644}});
    put(&pending, journal.to_string().as_bytes());
    chmod(&pending, 0o600);
    assert!(change(home, "polar", false, false, &wm).unwrap_err().contains("0.3.0-rc.2"));
    assert!(get(&ini) == SETTINGS && exists(&pending) && wm.1.borrow().is_empty(), "nothing changed");
}

#[test]
fn receipt_from_an_older_palette_still_switches() {
    let (_tmp, home) = home();
    let home = home.as_str();
    let wm = Fake::new(Some("Default"));
    change(home, "heretic", false, false, &wm).unwrap();
    // An earlier release wrote a different Heretic colour and recorded it.
    let manifest = format!("{home}/.local/state/doroshell/theme.json");
    let mut receipt: Value = serde_json::from_slice(&get(&manifest)).unwrap();
    for row in receipt["edits"].as_array_mut().unwrap().iter_mut().filter(|e| e["after"] == "#181818") {
        row["after"] = json!("#222124");
    }
    put(&manifest, receipt.to_string().as_bytes());
    let conf = format!("{home}/.config/lxqt/lxqt.conf");
    let text = String::from_utf8(get(&conf)).unwrap().replace("=#181818", "=#222124");
    put(&conf, text.as_bytes());
    change(home, "polar", false, false, &wm).unwrap();
    // Applications are dark by default: a light shell gets dark interiors.
    assert!(has(&get(&conf), "base_color=#1b1e20"));
    crate::appearance::choose_locked(home, false).unwrap();
    change(home, "polar", false, false, &wm).unwrap();
    assert!(has(&get(&conf), "base_color=#f4fbff"));
}

struct FakeScheme(RefCell<Result<Option<String>, String>>, bool);
impl crate::appearance::Scheme for FakeScheme {
    fn get(&self) -> Res<Option<String>> {
        self.0.borrow().clone()
    }
    fn set(&self, value: Option<&str>) -> Res<()> {
        if !self.1 {
            return Err("the settings service on this session bus belongs to another home".into());
        }
        *self.0.borrow_mut() = Ok(value.map(String::from));
        Ok(())
    }
}

fn scheme(value: Option<&str>) -> FakeScheme {
    FakeScheme(RefCell::new(Ok(value.map(String::from))), true)
}

#[test]
fn dark_applications_round_trip() {
    use crate::appearance::{sync_locked as sync, Scheme};
    let (_tmp, home) = home();
    let home = home.as_str();
    let gtk3 = format!("{home}/.config/gtk-3.0/settings.ini");
    let gtk4 = format!("{home}/.config/gtk-4.0/settings.ini");
    let mine = b"[Settings]\ngtk-theme-name=Breeze\n# kept\n";
    put(&gtk3, mine);
    let unset = scheme(None);
    assert!(sync(home, true, &unset).unwrap().1);
    assert!(has(&get(&gtk3), "gtk-theme-name=Breeze") && has(&get(&gtk3), "gtk-application-prefer-dark-theme=true"));
    assert!(has(&get(&gtk4), "gtk-application-prefer-dark-theme=true"));
    assert_eq!(unset.get().unwrap().as_deref(), Some("prefer-dark"));
    assert!(sync(home, true, &unset).unwrap().0.is_empty(), "a second dark sync changes nothing");
    sync(home, false, &unset).unwrap();
    assert!(get(&gtk3) == mine && !exists(&gtk4), "GTK files restored byte for byte");
    assert_eq!(unset.get().unwrap(), None, "an unset colour scheme is unset again, not 'default'");
    // A colour scheme the user chose while dark is theirs to keep.
    let set = scheme(Some("default"));
    sync(home, true, &set).unwrap();
    set.set(Some("prefer-light")).unwrap();
    sync(home, false, &set).unwrap();
    assert_eq!(set.get().unwrap().as_deref(), Some("prefer-light"));
}

#[test]
fn dark_applications_keep_later_edits_and_report_what_was_not_done() {
    use crate::appearance::sync_locked as sync;
    let (_tmp, home) = home();
    let home = home.as_str();
    let gtk3 = format!("{home}/.config/gtk-3.0/settings.ini");
    let prefs = format!("{home}/.config/doroshell/appearance.json");
    put(&gtk3, b"[Settings]\ngtk-application-prefer-dark-theme=false\n");
    chmod(&gtk3, 0o600);
    sync(home, true, &scheme(None)).unwrap();
    // An unrelated edit and a new mode while dark: light puts back only the key, and keeps both.
    let edited = String::from_utf8(get(&gtk3)).unwrap() + "gtk-font-name=Mine 11\n";
    put(&gtk3, edited.as_bytes());
    chmod(&gtk3, 0o640);
    sync(home, false, &scheme(Some("prefer-dark"))).unwrap();
    assert_eq!(String::from_utf8(get(&gtk3)).unwrap(), "[Settings]\ngtk-application-prefer-dark-theme=false\ngtk-font-name=Mine 11\n");
    assert_eq!(fs::metadata(&gtk3).unwrap().permissions().mode() & 0o777, 0o640);

    // The colour scheme could not be set: the GTK part is recorded, the scheme is not, and the run says so.
    let refused = FakeScheme(RefCell::new(Ok(None)), false);
    let (lines, complete) = sync(home, true, &refused).unwrap();
    assert!(!complete && lines.iter().any(|line| line.contains("skipped")));
    let saved: Value = serde_json::from_slice(&get(&prefs)).unwrap();
    assert!(saved.get(".config/gtk-3.0/settings.ini").is_some() && saved.get("colorScheme").is_none());
    let absent = FakeScheme(RefCell::new(Err("dconf is not available".into())), true);
    assert!(!sync(home, true, &absent).unwrap().1);
}

#[test]
fn damaged_records_and_unreadable_files_change_nothing() {
    use crate::appearance::sync_locked as sync;
    let (_tmp, home) = home();
    let home = home.as_str();
    let gtk3 = format!("{home}/.config/gtk-3.0/settings.ini");
    let gtk4 = format!("{home}/.config/gtk-4.0/settings.ini");
    let prefs = format!("{home}/.config/doroshell/appearance.json");
    let mine = b"[Settings]\ngtk-theme-name=Mine\n";
    put(&gtk3, mine);
    // GTK 4's file is not UTF-8: nothing is written, GTK 3 included.
    put(&gtk4, b"[Settings]\n\xff\n");
    assert!(sync(home, true, &scheme(None)).is_err());
    assert!(get(&gtk3) == mine && !exists(&prefs));
    fs::remove_file(&gtk4).unwrap();
    // A damaged "before" is never read as "there was no file".
    sync(home, true, &scheme(None)).unwrap();
    let mut saved: Value = serde_json::from_slice(&get(&prefs)).unwrap();
    saved[".config/gtk-3.0/settings.ini"]["before"] = json!("not base64!");
    put(&prefs, saved.to_string().as_bytes());
    let dark = get(&gtk3);
    assert!(sync(home, false, &scheme(Some("prefer-dark"))).is_err());
    assert!(get(&gtk3) == dark, "the user's file is not unlinked or changed");
}
