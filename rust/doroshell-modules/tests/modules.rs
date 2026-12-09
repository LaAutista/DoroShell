// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::{files, xfconf};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

const XML: &str = ".config/openbox/rc.xml";
const R: &str = ".local/state/doroshell-native/modules";
const STOCK: &str = ".config/lxqt/panel.conf";
const PANEL: &str = ".config/doroshell/panel.conf";
const MIME: &str = ".config/mimeapps.list";
const LX_MIME: &str = ".config/lxqt-mimeapps.list";
const KEYS: &str = ".config/lxqt/globalkeyshortcuts.conf";
const GLASS: &str = ".config/doroshell/wallpaper-glass.json";
const FOLDER: &str = "file-manager";
const FOLDER_LIST: &str = "org.kde.dolphin.desktop;pcmanfm-qt.desktop;";
const STOCK_FILES_KEY: &str = "[Control%2BAlt%2BE.6]\nComment=PCManFM-Qt\nEnabled=true\nExec=pcmanfm-qt\n";
struct Home {
    _dir: TempDir,
    home: PathBuf,
    bin: PathBuf,
    xdg: PathBuf,
}
impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let bin = dir.path().join("bin");
        let xdg = dir.path().join("xdg");
        for p in [&home, &bin, &xdg] {
            fs::create_dir(p).unwrap();
        }
        // The built inode is already sealed for execution while other test
        // threads fork; an independent writable copy can transiently get ETXTBSY.
        let exe = env!("CARGO_BIN_EXE_doroshell-modules");
        let target = bin.join("doroshell-modules");
        fs::hard_link(exe, &target)
            .or_else(|_| fs::copy(exe, &target).map(|_| ()))
            .unwrap();
        for n in ["doroshell-start", "doroshell-clipboard"] {
            symlink("/usr/bin/true", bin.join(n)).unwrap();
        }
        Self {
            _dir: dir,
            home,
            bin,
            xdg,
        }
    }
    fn call(&self, m: &str, args: &[&str]) -> Output {
        Command::new(self.bin.join("doroshell-modules"))
            .arg(m)
            .args(args)
            .arg("--home")
            .arg(&self.home)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_DIRS", &self.xdg)
            .env("XDG_CURRENT_DESKTOP", "LXQt:Fixture")
            .env_remove("DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .output()
            .unwrap()
    }
    fn ok(&self, m: &str, args: &[&str]) -> String {
        let o = self.call(m, args);
        assert!(
            o.status.success(),
            "{m} {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    }
    fn fail(&self, m: &str, args: &[&str]) {
        let o = self.call(m, args);
        assert!(!o.status.success(), "{m} {args:?} unexpectedly succeeded");
    }
    fn set(&self, n: &str, s: &str, mode: u32) {
        files::atomic(&self.home.join(n), s.as_bytes(), mode).unwrap();
    }
    fn text(&self, n: &str) -> String {
        fs::read_to_string(self.home.join(n)).unwrap()
    }
    fn state(&self, n: &str) -> Value {
        files::read(&self.home.join(n)).unwrap()
    }
    fn record(&self, m: &str) -> Value {
        serde_json::from_str(&self.text(&format!("{R}/{m}.json"))).unwrap()
    }
    fn save_record(&self, m: &str, v: &Value) {
        self.set(&format!("{R}/{m}.json"), &v.to_string(), 0o600);
    }
    fn status(&self, m: &str) -> Value {
        serde_json::from_str(&self.ok(m, &["--status"])).unwrap()
    }
    fn count(&self) -> Option<(String, String)> {
        xfconf::property(&self.text(xfconf::FILE), "/general/workspace_count").unwrap()
    }
}
fn wm(count: u32) -> String {
    format!("<channel name=\"xfwm4\" version=\"1.0\"><property name=\"general\" type=\"empty\"><property name=\"workspace_count\" type=\"int\" value=\"{count}\"/><property name=\"use_compositing\" type=\"bool\" value=\"false\"/></property></channel>\n")
}
#[test]
fn file_manager_default_falls_back_through_gio_and_recovers_exactly() {
    let mut h = Home::new();
    let home = h.home.with_file_name("My home, 100% \"東京\" #");
    fs::rename(&h.home, &home).unwrap();
    h.home = home;
    files::atomic(&h.xdg.join("lxqt/globalkeyshortcuts.conf"), STOCK_FILES_KEY.as_bytes(), 0o644).unwrap();
    let apply = ["--apply", "--claim", "desktop"];
    h.ok(FOLDER, &["--plan", "--claim", "desktop"]);
    assert!(!h.home.join(KEYS).exists());
    assert!(!h.home.join(R).exists());
    h.ok(FOLDER, &apply);
    let mut journal = h.record(FOLDER);
    assert!(h.text(MIME).contains(FOLDER_LIST));
    assert!(!h.home.join(LX_MIME).exists());
    let commands = h.text(KEYS);
    assert!(commands.contains("[Meta%2BE.1]"));
    assert_eq!(commands.matches("Exec=gio, open, file:///").count(), 2);
    assert!(commands.contains("My%20home%2C%20100%25%20%22%E6%9D%B1%E4%BA%AC%22%20%23"));
    let entry = "[Desktop Entry]\nType=Application\nName=Test\nExec=/usr/bin/true %U\nMimeType=inode/directory;\n";
    let apps = h.home.join(".local/share/applications");
    fs::create_dir_all(&apps).unwrap();
    for id in ["pcmanfm-qt.desktop", "org.kde.dolphin.desktop"] {
        fs::write(apps.join(id), entry).unwrap();
        let query = Command::new("gio").args(["mime", "inode/directory"])
            .env("HOME", &h.home).env("XDG_CONFIG_HOME", h.home.join(".config"))
            .env("XDG_CONFIG_DIRS", &h.xdg).env("XDG_CURRENT_DESKTOP", "LXQt")
            .env("XDG_DATA_HOME", h.home.join(".local/share")).env("XDG_DATA_DIRS", &h.xdg)
            .env("LC_ALL", "C").env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
            .output().unwrap();
        assert!(query.status.success());
        assert!(String::from_utf8_lossy(&query.stdout).lines().next().unwrap().ends_with(id));
    }
    journal["phase"] = json!("applying");
    h.save_record(FOLDER, &journal);
    files::write(&h.home.join(KEYS), &journal["files"][KEYS]["from"]).unwrap();
    h.ok(FOLDER, &["--recover", "--claim", "desktop"]);
    assert_eq!(h.text(KEYS), commands);
    h.ok(FOLDER, &apply);
    h.ok(FOLDER, &["--undo", "--claim", "desktop"]);
    assert!(!h.home.join(KEYS).exists() && !h.home.join(MIME).exists());
}

#[test]
fn file_manager_leaves_personal_defaults_and_keys_alone() {
    let user = "[Default Applications]\ninode/directory=org.example.Files.desktop;\n";
    for (i, name) in [
        MIME, LX_MIME, ".local/share/applications/mimeapps.list",
        ".local/share/applications/lxqt-mimeapps.list", ".local/share/applications/defaults.list",
        ".config/fixture-mimeapps.list", ".local/share/applications/fixture-mimeapps.list",
        ".local/state/doroshell/dolphin.json", ".local/state/doroshell-native/modules/dolphin.json",
    ].into_iter().enumerate() {
        let h = Home::new();
        let binding = ["Meta%2BE.14", "Super+E.1", "meta%2be.73"][i % 3];
        let (enabled, command) = if i % 2 == 0 { ("false", "pcmanfm-qt") } else { ("true", "personal") };
        let keys = format!(
            "[{binding}]\nExec=my-files\nEnabled=false\n\n[Control%2BAlt%2BE.6]\nEnabled={enabled}\nExec={command}\n"
        );
        h.set(KEYS, &keys, 0o640);
        h.set(name, if name.ends_with(".json") { "{}" } else { user }, 0o640);
        let before = h.state(MIME);
        for mode in ["--apply", "--apply", "--undo"] {
            h.ok(FOLDER, &[mode, "--claim", "desktop"]);
            assert_eq!(h.state(MIME), before, "{name}");
            assert_eq!(h.text(KEYS), keys, "{name}");
        }
    }
}

#[test]
fn file_manager_undo_preserves_later_choices_and_unrelated_settings() {
    let h = Home::new();
    h.set(KEYS, STOCK_FILES_KEY, 0o640);
    h.ok(FOLDER, &["--apply"]);
    let stock_end = h.text(KEYS).find("[Meta%2BE.1]").unwrap();
    let own = "[Meta%2BE.1]\nExec=my-files\nEnabled=false\nComment=My files\n";
    h.set(KEYS, &(h.text(KEYS)[..stock_end].to_owned() + own), 0o640);
    let custom = "[Default Applications]\ninode/directory=my-files.desktop;\n";
    h.set(MIME, custom, 0o644);
    h.ok(FOLDER, &["--apply"]);
    h.ok(FOLDER, &["--undo"]);
    assert_eq!(h.text(MIME), custom);
    assert_eq!(h.text(KEYS), format!("{STOCK_FILES_KEY}\n{own}"));

    let h = Home::new();
    h.set(KEYS, STOCK_FILES_KEY, 0o640);
    h.ok(FOLDER, &["--apply"]);
    h.set(KEYS, &(h.text(KEYS) + "[Personal.71]\nExec=mine\n"), 0o640);
    h.set(MIME, &(h.text(MIME) + "text/plain=kate.desktop;\n"), 0o644);
    h.ok(FOLDER, &["--undo"]);
    assert_eq!(h.text(KEYS), format!("{STOCK_FILES_KEY}[Personal.71]\nExec=mine\n"));
    assert_eq!(h.text(MIME), "[Default Applications]\ntext/plain=kate.desktop;\n");
    assert_eq!(h.state(MIME)["mode"], 0o644);
}

#[test]
fn file_manager_and_explicit_dolphin_restore_their_own_layers() {
    for first in [FOLDER, "dolphin"] {
        let h = Home::new();
        let second = if first == FOLDER { "dolphin" } else { FOLDER };
        h.ok(first, &["--apply"]);
        let (generic, lxqt) = (h.state(MIME), h.state(LX_MIME));
        h.ok(second, &["--apply"]);
        assert!(h.text(MIME).contains("inode/directory=org.kde.dolphin.desktop;\n"));
        h.ok(FOLDER, &["--apply"]);
        h.ok(second, &["--undo"]);
        assert_eq!((h.state(MIME), h.state(LX_MIME)), (generic, lxqt));
        h.ok(first, &["--undo"]);
        assert!(!h.home.join(MIME).exists() && !h.home.join(LX_MIME).exists());
    }
}

#[test]
#[ignore = "requires Xvfb, lxqt-globalkeysd and xdotool; uses a private display, bus and home"]
fn real_file_manager_shortcuts_open_the_home_in_its_selected_handler() {
    let mut h = Home::new();
    let home = h.home.with_file_name("Home, 100% # 東京");
    fs::rename(&h.home, &home).unwrap();
    h.home = home;
    h.set(KEYS, STOCK_FILES_KEY, 0o600);
    h.ok(FOLDER, &["--apply", "--claim", "desktop"]);
    for (id, file) in [
        ("pcmanfm-qt", ".local/share/applications/pcmanfm-qt.desktop"),
        ("dolphin", "dolphin-entry"),
    ] {
        let browser = h.bin.join(id);
        files::atomic(&browser, b"#!/bin/sh\nprintf '%s\\n%s' \"${0##*/}\" \"$1\" >\"$HOME/opened\"\n", 0o755).unwrap();
        let entry = format!("[Desktop Entry]\nType=Application\nName={id}\nExec={} %f\nMimeType=inode/directory;\n", browser.display());
        h.set(file, &entry, 0o600);
    }
    symlink("/usr/share/mime", h.xdg.join("mime")).unwrap();
    let runtime = h._dir.path().join("runtime");
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let child = Command::new("dbus-run-session")
        .args(["--", "xvfb-run", "-a", "-e", "/dev/stderr", "-s", "-screen 0 800x600x24 -extension GLX", "sh", "-eu", "-c", r#"
            lxqt-globalkeysd >"$HOME/daemon.log" 2>&1 &
            daemon=$!
            trap 'kill "$daemon" 2>/dev/null || true; wait "$daemon" || true' EXIT
            check_open() {
                expected=$1
                for delay in $(seq 1 40); do
                    if test -s "$HOME/opened"; then
                        test "$(cat "$HOME/opened")" = "$(printf '%s\n%s' "$expected" "$HOME")" || { cat "$HOME/opened"; exit 1; }
                        rm "$HOME/opened"
                        return
                    fi
                    sleep .1
                done
                echo "Folder did not open with $expected"; exit 1
            }
            xdg-open "$HOME"
            check_open pcmanfm-qt
            mv "$HOME/dolphin-entry" "$HOME/.local/share/applications/org.kde.dolphin.desktop"
            xdg-open "$HOME"
            check_open dolphin
            for chord in Super_L+e ctrl+alt+e; do
                rm -f "$HOME/opened"
                attempts=0
                until test -e "$HOME/opened"; do
                    kill -0 "$daemon" || { cat "$HOME/daemon.log"; exit 1; }
                    xdotool key --clearmodifiers "$chord"
                    sleep .1
                    attempts=$((attempts+1))
                    if test "$attempts" -ge 40; then cat "$HOME/daemon.log"; exit 1; fi
                done
                check_open dolphin
            done
        "#])
        .env_remove("DISPLAY").env_remove("XAUTHORITY")
        .env_remove("DBUS_SESSION_BUS_ADDRESS").env_remove("DBUS_STARTER_ADDRESS")
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/dev/null")
        .env("QT_QPA_PLATFORM", "xcb").env("XDG_CURRENT_DESKTOP", "LXQt")
        .env("HOME", &h.home).env("XDG_CONFIG_HOME", h.home.join(".config"))
        .env("XDG_CONFIG_DIRS", &h.xdg).env("XDG_DATA_HOME", h.home.join(".local/share"))
        .env("XDG_DATA_DIRS", &h.xdg).env("XDG_RUNTIME_DIR", runtime)
        .output().unwrap();
    assert!(
        child.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    let daemon_keys = h.text(KEYS);
    h.ok(FOLDER, &["--undo"]);
    let restored = h.text(KEYS);
    assert!(!restored.contains("gio, open"), "before rollback:\n{daemon_keys}\nafter rollback:\n{restored}");
    assert!(restored.contains("Exec=pcmanfm-qt") && !restored.contains("Meta%2BE."));
}

#[test]
fn file_manager_leaves_dotfile_manager_links_and_their_targets_intact() {
    let h = Home::new();
    h.set(MIME, "[Default Applications]\ninode/directory=mine.desktop;\n", 0o640);
    let target = h._dir.path().join("mimeapps.list");
    fs::rename(h.home.join(MIME), &target).unwrap();
    symlink(&target, h.home.join(MIME)).unwrap();
    h.ok(FOLDER, &["--apply"]);
    assert!(h.text(KEYS).contains("Meta%2BE"));
    assert_eq!(h.record(FOLDER)["files"].get(MIME), None);
    h.ok(FOLDER, &["--undo"]);
    assert_eq!(fs::read_link(h.home.join(MIME)).unwrap(), target);
    assert_eq!(h.text(MIME), "[Default Applications]\ninode/directory=mine.desktop;\n");

    let h = Home::new();
    h.ok(FOLDER, &["--apply"]);
    let target = h._dir.path().join("personal-keys");
    fs::write(&target, "[Meta%2BE.91]\nExec=mine\n").unwrap();
    fs::remove_file(h.home.join(KEYS)).unwrap();
    symlink(&target, h.home.join(KEYS)).unwrap();
    h.ok(FOLDER, &["--apply"]);
    h.ok(FOLDER, &["--undo"]);
    assert_eq!(fs::read_link(h.home.join(KEYS)).unwrap(), target);
    assert_eq!(h.text(KEYS), "[Meta%2BE.91]\nExec=mine\n");
}
#[test]
fn xfwm_only_claims_restoration_and_rebase() {
    let h = Home::new();
    h.set(XML, "<not-an-openbox-file/>", 0o640);
    h.set(xfconf::FILE, &wm(4), 0o640);
    let original = h.state(xfconf::FILE);
    let m = "single-desktop";
    h.ok(m, &["--plan"]);
    assert!(!h.home.join(R).exists());
    assert_eq!(h.state(xfconf::FILE), original);
    h.ok(m, &["--apply", "--claim", "build-A"]);
    assert_eq!(h.count().unwrap(), ("int".into(), "1".into()));
    assert_eq!(h.text(XML), "<not-an-openbox-file/>");
    h.ok(m, &["--undo", "--claim", "build-B"]);
    h.ok(m, &["--apply"]);
    assert_eq!(h.status(m)["claim"], "build-A");
    h.ok(m, &["--undo", "--claim", "build-A"]);
    assert_eq!(h.state(xfconf::FILE), original);
    h.ok(m, &["--resume", "--claim", "build-A"]);
    assert_eq!(h.status(m)["owner"], "none");
    h.ok(m, &["--apply", "--claim", "build-A"]);
    h.ok(m, &["--suspend", "--claim", "other"]);
    assert_eq!(h.count().unwrap().1, "1");
    h.set(
        xfconf::FILE,
        &(h.text(xfconf::FILE) + "<!-- custom -->\n"),
        0o640,
    );
    for _ in 0..2 {
        h.ok(m, &["--suspend", "--claim", "build-A"]);
    }
    assert!(h.text(xfconf::FILE).contains("<!-- custom -->"));
    assert_eq!(h.count().unwrap().1, "4");
    assert_eq!(
        h.status(m),
        json!({"owner":"native","enabled":true,"pending":false,"suspended":true,"claim":"build-A"})
    );
    let rebased = wm(7) + "<!-- other layer -->";
    h.set(xfconf::FILE, &rebased, 0o600);
    let basestate = h.state(xfconf::FILE);
    for _ in 0..2 {
        h.ok(m, &["--resume", "--claim", "build-A"]);
    }
    assert_eq!(h.count().unwrap().1, "1");
    h.ok(m, &["--undo"]);
    assert_eq!(h.state(xfconf::FILE), basestate);
    h.ok(m, &["--apply", "--claim", "build-A"]);
    h.ok(m, &["--suspend", "--claim", "build-A"]);
    h.set(xfconf::FILE, &wm(6), 0o640);
    h.ok(m, &["--undo"]);
    assert_eq!(h.count().unwrap().1, "6");
}
#[test]
fn xfwm_absent_personal_changes_and_duplicate_property() {
    let h = Home::new();
    let m = "single-desktop";
    h.ok(m, &["--apply"]);
    assert!(!h.home.join(XML).exists());
    h.ok(m, &["--undo"]);
    assert!(!h.home.join(xfconf::FILE).exists());
    h.set(xfconf::FILE, &wm(5), 0o600);
    h.ok(m, &["--apply"]);
    let owned = h.text(xfconf::FILE);
    h.set(xfconf::FILE, &wm(2), 0o600);
    h.fail(m, &["--undo"]);
    assert_eq!(h.count().unwrap().1, "2");
    h.set(xfconf::FILE, &(owned + "<!-- custom -->"), 0o600);
    h.ok(m, &["--undo"]);
    assert_eq!(h.count().unwrap().1, "5");
    assert!(h.text(xfconf::FILE).contains("custom"));
    let duplicate=wm(1).replace("<property name=\"use_compositing\"","<property name=\"workspace_count\" type=\"int\" value=\"2\"/><property name=\"use_compositing\"");
    h.set(xfconf::FILE, &duplicate, 0o600);
    h.fail(m, &["--apply"]);
    assert_eq!(h.text(xfconf::FILE), duplicate);
}
#[test]
fn mime_layers_preflight_and_recovery_after_first_file() {
    let h = Home::new();
    h.set(
        MIME,
        "[Default Applications]\r\ntext/plain=old.desktop;\r\ninode/directory=file.desktop;\r\n",
        0o640,
    );
    let start = h.state(MIME);
    for m in ["dolphin", "kate"] {
        h.ok(m, &["--apply"]);
    }
    for m in ["kate", "dolphin"] {
        h.ok(m, &["--undo"]);
    }
    assert_eq!(h.state(MIME), start);
    assert_eq!(h.state(LX_MIME), files::absent());
    h.ok("kate", &["--apply", "--claim", "build-A"]);
    for (action, phase) in [("--suspend", "suspending"), ("--resume", "resuming")] {
        h.ok("kate", &[action, "--claim", "build-A"]);
        let mut j = h.record("kate");
        j["phase"] = json!(phase);
        h.save_record("kate", &j);
        files::write(&h.home.join(MIME), &j["files"][MIME]["from"]).unwrap();
        h.ok("kate", &["--recover", "--claim", "other"]);
        assert_eq!(h.state(MIME), j["files"][MIME]["from"]);
        h.ok("kate", &["--recover", "--claim", "build-A"]);
        assert_eq!(h.state(MIME), j["files"][MIME]["to"]);
        assert_eq!(h.status("kate")["pending"], false);
    }
    let kept = h.text(MIME) + "[Personal]\r\nfoo=yes\r\n";
    h.set(MIME, &kept, 0o640);
    let lx = h.text(LX_MIME);
    h.set(LX_MIME, &lx.replace("org.kde.kate", "org.custom"), 0o600);
    h.fail("kate", &["--undo"]);
    assert_eq!(h.text(MIME), kept);
    h.set(LX_MIME, &lx, 0o600);
    h.ok("kate", &["--undo"]);
    assert!(h.text(MIME).contains("foo=yes\r\n"));
    assert!(h.text(MIME).contains("text/plain=old.desktop;\r\n"));
    h.set(".local/state/doroshell/kate.json", "{}", 0o600);
    assert_eq!(h.status("kate")["owner"], "rc2");
    h.fail("kate", &["--apply"]);
    h.ok("kate", &["--apply", "--claim", "build-C"]);
    assert!(!h.home.join(R).join("kate.json").exists());
}
#[test]
fn panel_taskbar_glass_colors_and_clipboard() {
    let h = Home::new();
    h.set(
        GLASS,
        "{\"version\":1,\"enabled\":false,\"other\":\"x\"}",
        0o640,
    );
    let glass = h.state(GLASS);
    h.ok("wallpaper-glass", &["--apply"]);
    assert_eq!(
        serde_json::from_str::<Value>(&h.text(GLASS)).unwrap()["enabled"],
        true
    );
    h.ok("wallpaper-glass", &["--undo"]);
    assert_eq!(h.state(GLASS), glass);
    for m in ["kate-dark", "dolphin-dark"] {
        if Path::new("/usr/share/color-schemes/BreezeDark.colors").is_file() {
            h.ok(m, &["--apply"]);
            assert!(h
                .text(&format!(".config/{}rc", m.split('-').next().unwrap()))
                .contains("BreezeDark"));
            h.ok(m, &["--undo"]);
        }
    }
    h.set(
        STOCK,
        "[panel1]\nplugins=dockbarx,clock\n[clock]\ntype=worldclock\n",
        0o640,
    );
    let stock = h.state(STOCK);
    h.ok("taskbar", &["--apply", "--taskbar-style", "standard"]);
    assert!(h.text(STOCK).contains("buttonStyle=IconText"));
    h.ok("taskbar", &["--undo"]);
    assert_eq!(h.state(STOCK), stock);
    h.set(PANEL,"[panel2]\nplugins=doroshellTasks,statusnotifier,clock\niconSize=26\n[doroshellTasks]\ntype=taskbar\nbuttonWidth=38\n",0o640);
    let original = h.state(PANEL);
    h.fail("taskbar-size", &["--apply"]);
    h.set(
        ".local/state/doroshell-native/panel.json",
        "{\"phase\":\"installed\"}",
        0o600,
    );
    h.ok(
        "taskbar-size",
        &["--apply", "--taskbar-size", "large", "--claim", "build-A"],
    );
    assert!(h.text(PANEL).contains("buttonWidth=56"));
    assert!(h.text(PANEL).contains("iconSize=36"));
    h.ok("taskbar-size", &["--suspend", "--claim", "build-A"]);
    h.ok("taskbar-size", &["--resume", "--claim", "build-A"]);
    assert!(h.text(PANEL).contains("buttonWidth=56"));
    h.ok("taskbar-size", &["--apply", "--taskbar-size", "small"]);
    h.ok("taskbar-drag", &["--apply"]);
    assert_eq!(h.status("taskbar-drag")["owner"], "panel");
    h.set(
        ".local/share/applications/doroshell-clipboard.desktop",
        "[Desktop Entry]\nExec=doroshell-clipboard --show\n",
        0o644,
    );
    h.ok("clipboard", &["--apply"]);
    assert!(h
        .text(PANEL)
        .contains("doroshellTasks, doroClipboard, statusnotifier"));
    assert!(h
        .text(".config/autostart/doroshell-clipboard.desktop")
        .contains("OnlyShowIn=LXQt;"));
    h.ok("clipboard", &["--undo"]);
    h.ok("taskbar-size", &["--undo"]);
    assert_eq!(h.state(PANEL), original);
}
#[test]
fn inherited_shortcut_personal_consent_and_bad_receipt() {
    let h = Home::new();
    h.set(
        KEYS,
        "[Alt%2BF1.2]\nEnabled=true\nExec=personal\n[Print.1]\nExec=other\n",
        0o640,
    );
    let start = h.state(KEYS);
    h.fail("start-shortcut", &["--apply"]);
    h.ok("start-shortcut", &["--apply", "--replace-start-shortcut"]);
    assert!(h.text(KEYS).contains("Exec=other"));
    h.ok("start-shortcut", &["--undo"]);
    assert_eq!(h.state(KEYS), start);
    files::atomic(
        &h.xdg.join("lxqt/globalkeyshortcuts.conf"),
        b"[Print.7]\nExec=personal-default\n",
        0o644,
    )
    .unwrap();
    fs::remove_file(h.home.join(KEYS)).unwrap();
    h.ok("start-shortcut", &["--apply"]);
    assert!(h.text(KEYS).contains("Exec=personal-default"));
    h.ok("start-shortcut", &["--undo"]);
    assert!(!h.home.join(KEYS).exists());
    h.ok("kate", &["--apply"]);
    let mut receipt = h.record("kate");
    receipt["files"]["../elsewhere"] = receipt["files"][MIME].clone();
    h.save_record("kate", &receipt);
    h.fail("kate", &["--undo"]);
    h.fail("kate", &["--status"]);
    assert!(h.text(MIME).contains("org.kde.kate"));
}

const OLD:&str="<ob:openbox_config xmlns:ob=\"urn:openbox\"><!-- <number>96</number> --><ob:desktops><ob:number>4</ob:number></ob:desktops><ob:keyboard/></ob:openbox_config>\n";
fn legacy_native(h: &Home, claim: &str, suspended: bool) {
    let installed = OLD.replace(
        ">4</ob:number>",
        ">1</ob:number><ob:firstdesk>1</ob:firstdesk>",
    );
    let before = files::present(OLD.as_bytes(), 0o640);
    let after = files::present(installed.as_bytes(), 0o640);
    h.set(XML, if suspended { OLD } else { &installed }, 0o640);
    h.save_record("single-desktop",&json!({"version":1,"module":"single-desktop","phase":if suspended{"suspended"}else{"installed"},"claim":claim,
        "options":{"size":"medium","style":"icons","replace":false,"start":"/old/bin/doroshell-start","clipboard":"/old/bin/doroshell-clipboard"},
        "files":{XML:{"original":before,"effective":before,"from":if suspended{&after}else{&before},"to":if suspended{&before}else{&after},"installed":if suspended{&before}else{&after}}}}));
}
#[test]
fn rc2_workspace_migration_keeps_original_claim_and_suspension_across_switches() {
    for (claim, suspended) in [("", false), ("build-A", false), ("build-A", true)] {
        let h = Home::new();
        legacy_native(&h, claim, suspended);
        h.set(xfconf::FILE, &wm(8), 0o640);
        let m = "single-desktop";
        // Existing post-install personal XML must survive both conversions.
        h.set(XML, &(h.text(XML) + "<!-- personal -->\n"), 0o640);
        for _ in 0..2 {
            h.ok(m, &["--prepare-session", "xfwm4"]);
        }
        assert!(h.text(XML).contains("<ob:number>4</ob:number>"));
        assert!(h.text(XML).contains("personal"));
        assert!(!h.text(XML).contains("ob:firstdesk"));
        let mut baseline = h.text(XML);
        baseline = baseline.replace(
            "<ob:keyboard/>",
            "<ob:keyboard><!-- new base --></ob:keyboard>",
        );
        h.set(XML, &baseline, 0o640);
        for _ in 0..2 {
            h.ok(m, &["--finish-session", "xfwm4"]);
        }
        assert_eq!(h.count().unwrap().1, if suspended { "8" } else { "1" });
        assert_eq!(h.text(XML), baseline);
        assert_eq!(h.status(m)["claim"], claim);
        assert_eq!(h.status(m)["suspended"], suspended);
        for _ in 0..2 {
            h.ok(m, &["--prepare-session", "openbox"]);
        }
        assert_eq!(h.count().unwrap().1, "8");
        assert!(!h
            .home
            .join(".config/autostart/doroshell-workspace-count.desktop")
            .exists());
        for _ in 0..2 {
            h.ok(m, &["--finish-session", "openbox"]);
        }
        let rc2 = h.record(m);
        assert_eq!(
            rc2["files"].as_object().unwrap().keys().collect::<Vec<_>>(),
            vec![XML]
        );
        assert!(rc2.get("workspace_transition").is_none());
        assert_eq!(h.status(m)["suspended"], suspended);
        assert_eq!(
            h.text(XML).contains("<ob:firstdesk>1</ob:firstdesk>"),
            !suspended
        );
        h.ok(m, &["--undo"]);
        assert_eq!(h.text(XML), baseline);
    }
}
#[test]
fn workspace_migration_can_reverse_before_exchange_and_recover_mid_write() {
    let h = Home::new();
    let m = "single-desktop";
    legacy_native(&h, "a", false);
    let scheduled = h.text(XML);
    h.ok(m, &["--prepare-session", "xfwm4"]);
    h.ok(m, &["--prepare-session", "openbox"]);
    h.ok(m, &["--finish-session", "openbox"]);
    assert_eq!(h.text(XML), scheduled);
    h.ok(m, &["--prepare-session", "xfwm4"]);
    h.ok(m, &["--finish-session", "xfwm4"]);
    // Model loss of power after file one was written, before the journal settled.
    let mut j = h.record(m);
    j["phase"] = json!("resuming");
    j["workspace_transition"] = json!({"target":"xfwm4","active":true});
    files::write(
        &h.home.join(xfconf::FILE),
        &j["files"][xfconf::FILE]["from"],
    )
    .unwrap();
    h.save_record(m, &j);
    h.ok(m, &["--finish-session", "xfwm4"]);
    assert_eq!(h.count().unwrap().1, "1");
    assert!(h.record(m).get("workspace_transition").is_none());
    h.ok(m, &["--undo"]);
    assert!(!h.home.join(xfconf::FILE).exists());
    assert_eq!(h.text(XML), OLD);
    legacy_native(&h, "a", false);
    h.set(
        XML,
        &h.text(XML).replace("1</ob:number>", "2</ob:number>"),
        0o640,
    );
    h.fail(m, &["--prepare-session", "xfwm4"]);
    assert!(!h.home.join(xfconf::FILE).exists());
    assert!(h.text(XML).contains("2</ob:number>"));
}
#[test]
fn apply_directly_migrates_realistic_rc2_receipt_and_preserves_python_claim() {
    let h = Home::new();
    legacy_native(&h, "a", false);
    let saved = h.record("single-desktop");
    let data = h.state(XML);
    h.ok("single-desktop", &["--plan"]);
    assert_eq!(h.record("single-desktop"), saved);
    assert_eq!(h.state(XML), data);
    assert!(!h.home.join(xfconf::FILE).exists());
    h.ok("single-desktop", &["--apply"]);
    assert_eq!(h.count().unwrap().1, "1");
    assert_eq!(h.text(XML), OLD);
    h.ok("single-desktop", &["--undo"]);
    assert!(!h.home.join(xfconf::FILE).exists());
    h.set(
        ".local/state/doroshell-native/wm.json",
        "{\"legacy_single_desktop\":true}",
        0o600,
    );
    h.fail("single-desktop", &["--apply"]);
    assert!(!h.home.join(xfconf::FILE).exists());
}
#[test]
fn login_enforces_only_an_installed_selection_and_checks_readback() {
    let h = Home::new();
    let fake = h.bin.join("xfconf-query");
    fs::write(
        &fake,
        r#"#!/bin/sh
set -eu
test "$1" = -c && test "$2" = xfwm4
shift 2
printf '%s\n' "$*" >> "$HOME/calls"
if test "$1" = -l; then exit 0; fi
test "$1" = -p && test "$2" = /general/workspace_count
shift 2
if test "$#" = 0; then test -f "$HOME/value" && cat "$HOME/value"; exit $?; fi
test ! -f "$HOME/ignore" && printf '1\n' > "$HOME/value"
exit 0
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let login = || {
        Command::new(h.bin.join("doroshell-modules"))
            .args(["single-desktop", "--login", "--home"])
            .arg(&h.home)
            .env("HOME", &h.home)
            .env("PATH", format!("{}:/usr/bin", h.bin.display()))
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DISPLAY")
            .output()
            .unwrap()
    };
    assert!(login().status.success());
    assert!(!h.home.join("calls").exists());
    h.ok("single-desktop", &["--apply", "--claim", "a"]);
    assert!(!h.home.join("calls").exists());
    assert!(h
        .text(".config/autostart/doroshell-workspace-count.desktop")
        .contains("single-desktop --login\n"));
    assert!(login().status.success());
    assert!(h.text("calls").contains("-n -t int -s 1"));
    assert_eq!(h.text("value"), "1\n");
    h.set("calls", "", 0o600);
    assert!(login().status.success());
    assert_eq!(h.text("calls").lines().count(), 1);
    h.set("value", "4\n", 0o600);
    h.set("ignore", "", 0o600);
    assert!(!login().status.success());
    fs::remove_file(h.home.join("ignore")).unwrap();
    h.set(xfconf::FILE, &wm(3), 0o600);
    h.set("calls", "", 0o600);
    assert!(login().status.success());
    assert!(h.text("calls").is_empty());
    h.set(xfconf::FILE, &wm(1), 0o600);
    h.ok("single-desktop", &["--suspend", "--claim", "a"]);
    assert!(login().status.success());
    assert!(h.text("calls").is_empty());
}

#[test]
fn recover_replays_direct_workspace_conversion_without_a_release_journal() {
    let h = Home::new();
    legacy_native(&h, "build-A", false);
    let m = "single-desktop";
    h.ok(m, &["--prepare-session", "xfwm4"]);
    let mut j = h.record(m);
    j["workspace_transition"]["standalone"] = json!(true);
    h.save_record(m, &j);
    h.ok(m, &["--recover", "--claim", "foreign"]);
    assert_eq!(h.status(m)["suspended"], true);
    h.ok(m, &["--recover"]);
    assert_eq!(h.count().unwrap().1, "1");
    assert_eq!(h.status(m)["suspended"], false);
}

#[test]
#[ignore = "requires dbus-run-session and xfconfd; only the test's private bus and home are used"]
fn real_xfconf_stage_rebase_undo_and_concurrent_edit() {
    let h = Home::new();
    h.set(XML, OLD, 0o640);
    let run = h._dir.path().join("runtime");
    fs::create_dir(&run).unwrap();
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).unwrap();
    let daemon = std::env::var_os("DOROSHELL_TEST_XFCONFD")
        .unwrap_or_else(|| "/usr/lib/xfce4/xfconf/xfconfd".into());
    let mut cmd = Command::new("dbus-run-session");
    cmd.args(["--","sh","-eu","-c",r#"
"$DAEMON" >"$HOME/daemon.log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
file="$HOME/.config/xfce4/xfconf/xfce-perchannel-xml/xfwm4.xml"
wait_for() { i=0; until "$@"; do i=$((i+1)); test "$i" -lt 400; sleep .05; done; }
owner() { gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner org.xfce.Xfconf | grep -q true; }
flush() { grep -q "$1" "$file" 2>/dev/null; }
q() { xfconf-query -c xfwm4 "$@"; }
count() { q -p /general/workspace_count; }
module() { "$MODULE" single-desktop "$@"; }
wait_for owner
q -p /general/workspace_count -n -t int -s 4
wait_for flush 'name="workspace_count" type="int" value="4"'
module --apply --claim private
test "$(count)" = 4
module --login
test "$(count)" = 1
module --suspend --claim private
test "$(count)" = 1
q -p /general/unrelated_test -n -t bool -s true
wait_for flush 'unrelated_test'
module --resume --claim private
test "$(count)" = 1
q -p /general/workspace_count -s 3
if module --undo; then exit 1; fi
test "$(count)" = 3
q -p /general/workspace_count -s 1
module --recover
test "$(count)" = 4
q -p /general/flush_test -n -t bool -s true
wait_for flush 'flush_test'
grep -q 'name="workspace_count" type="int" value="4"' "$file"
grep -q 'unrelated_test' "$file"
module --apply --claim private
module --login
test "$(count)" = 1
module --prepare-session openbox
test "$(count)" = 1
q -p /general/rollback_test -n -t bool -s true
wait_for flush 'rollback_test'
module --finish-session openbox
test "$(count)" = 4
module --undo
grep -q '<ob:number>4</ob:number>' "$HOME/.config/openbox/rc.xml"
"#]).env_remove("DISPLAY").env_remove("DBUS_SESSION_BUS_ADDRESS").env_remove("DBUS_STARTER_ADDRESS").env("HOME",&h.home).env("XDG_CONFIG_HOME",h.home.join(".config")).env("XDG_CONFIG_DIRS",&h.xdg).env("XDG_RUNTIME_DIR",run).env("MODULE",h.bin.join("doroshell-modules")).env("DAEMON",daemon);
    if let Some(bin) = std::env::var_os("DOROSHELL_TEST_XFCONF_BIN") {
        let mut b = vec![PathBuf::from(bin)];
        b.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        cmd.env("PATH", std::env::join_paths(b).unwrap());
    }
    if let Some(lib) = std::env::var_os("DOROSHELL_TEST_XFCONF_LIBDIR") {
        cmd.env("LD_LIBRARY_PATH", lib);
    }
    let result = cmd.output().unwrap();
    assert!(
        result.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
