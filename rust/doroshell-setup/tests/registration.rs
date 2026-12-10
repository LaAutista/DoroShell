// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::{files::*, xfconf};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;
const RECORD: &str = ".local/state/doroshell-native";
const KEYS: &str = ".config/lxqt/globalkeyshortcuts.conf";
const LAUNCHER: &str = ".local/share/doroshell/xfwm-launch/doroshell-xfwm4";
const WM: &str = ".config/lxqt/session.conf";
const OLD: &str = ".config/openbox/rc.xml";
const SNAP: &str = ".config/autostart/doroshell-snap.desktop";
const BINDINGS: &str =
    "[Control%2BAlt%2BT.1]\nExec=qterminal\n\n[Print.8]\nEnabled=true\nExec=screengrab, -f\n";
fn put(p: &Path, b: &[u8], mode: u32) {
    atomic(p, b, mode).unwrap();
}
struct Sandbox {
    _tmp: TempDir,
    home: PathBuf,
    bin: PathBuf,
}
impl Sandbox {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let bin = temp.path().join("café's, 東京; $native %").join("bin");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::hard_link(
            env!("CARGO_BIN_EXE_doroshell-setup"),
            bin.join("doroshell-setup"),
        )
        .unwrap();
        for n in [
            "xfwm4",
            "xfconf-query",
            "doroshell-start",
            "doroshell-settings",
            "doroshell-network",
            "doroshell-screenshot",
            "doroshell-clipboard",
            "doroshell-desktop",
            "pcmanfm-qt",
            "doroshell-video-worker",
            "doroshell-display",
            "doroshell-config-input",
            "doroshell-input-preferences",
        ] {
            put(&bin.join(n), b"#!/bin/sh\nexit 0\n", 0o755);
        }
        put(
            &temp.path().join("system/lxqt/globalkeyshortcuts.conf"),
            BINDINGS.as_bytes(),
            0o644,
        );
        Self {
            _tmp: temp,
            home,
            bin,
        }
    }
    fn cmd(&self) -> Command {
        let mut c = Command::new(self.bin.join("doroshell-setup"));
        c.env_clear()
            .env("HOME", &self.home)
            .env(
                "PATH",
                std::env::join_paths([self.bin.as_path(), Path::new("/usr/bin")]).unwrap(),
            )
            .env("XDG_CONFIG_DIRS", self._tmp.path().join("system"));
        c
    }
    fn call(&self, args: &[&str], success: bool) {
        let o = self.cmd().args(args).output().unwrap();
        assert_eq!(
            o.status.success(),
            success,
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    fn file(&self, n: &str) -> PathBuf {
        self.home.join(n)
    }
    fn contents(&self, n: &str) -> String {
        fs::read_to_string(self.file(n)).unwrap()
    }
    fn receipt(&self, n: &str) -> PathBuf {
        self.file(&format!("{RECORD}/{n}.json"))
    }
    fn get(&self, n: &str) -> Value {
        serde_json::from_slice(&fs::read(self.receipt(n)).unwrap()).unwrap()
    }
}
#[test]
fn launcher_quoting_retry_recovery_and_refusal() {
    let t = Sandbox::new();
    let item = t.file(".local/share/applications/doroshell-network.desktop");
    t.call(&["--plan"], true);
    assert!(!item.exists() && !t.receipt("launchers").exists());
    t.call(&["--apply"], true);
    let original = read(&item).unwrap();
    assert!(fs::read_to_string(&item)
        .unwrap()
        .contains("\\\\$native %%"));
    let j = read(&t.receipt("launchers")).unwrap();
    t.call(&["--apply"], true);
    assert_eq!(j, read(&t.receipt("launchers")).unwrap());
    put(&item, b"# personal", 0o644);
    t.call(&["--undo"], false);
    t.call(&["--apply"], false);
    assert_eq!(fs::read(&item).unwrap(), b"# personal");
    write(&item, &original).unwrap();
    let mut j = t.get("launchers");
    j["phase"] = json!("applying");
    put(
        &t.receipt("launchers"),
        &serde_json::to_vec(&j).unwrap(),
        0o600,
    );
    fs::remove_file(&item).unwrap();
    t.call(&["--recover"], true);
    assert_eq!(read(&item).unwrap(), original);
    t.call(&["--undo"], true);
    put(&item, b"unmanaged", 0o600);
    t.call(&["--apply"], false);
    assert!(!t.receipt("launchers").exists());
}
#[test]
fn desktop_hook_hashes_and_personal_command() {
    let t = Sandbox::new();
    let d = t.file(".config/autostart/lxqt-desktop.desktop");
    t.call(&["--desktop", "--plan"], true);
    assert!(!d.exists());
    t.call(&["--desktop", "--apply"], true);
    t.call(&["--desktop", "--undo"], true);
    assert!(!d.exists());
    let original=b"[Desktop Entry]\nType=Application\nName=My desktop\nExec=sh -c \"systemctl --user start plasma-dolphin.service; exec pcmanfm-qt --desktop --profile=lxqt\"\n";
    put(&d, original, 0o640);
    t.call(&["--desktop", "--apply"], true);
    let old = fs::read_to_string(&d).unwrap();
    assert!(old.contains(" --dolphin-service ") && old.contains("Name=My desktop"));
    assert_eq!(
        old.split(" --dolphin-service ")
            .nth(1)
            .unwrap()
            .split_whitespace()
            .map(str::len)
            .collect::<Vec<_>>(),
        [64, 64, 64]
    );
    put(&t.bin.join("doroshell-display"), b"new desktop ABI", 0o755);
    t.call(&["--desktop", "--apply"], true);
    assert_ne!(fs::read_to_string(&d).unwrap(), old);
    t.call(&["--desktop", "--undo"], true);
    assert_eq!(read(&d).unwrap(), present(original, 0o640));
    put(&d, b"[Desktop Entry]\nExec=custom", 0o600);
    t.call(&["--desktop", "--apply"], false);
    assert!(!t.receipt("desktop").exists());
}
#[test]
fn session_keeps_custom_shortcuts_and_uses_native_tiling() {
    let t = Sandbox::new();
    let old = b"<openbox_config><keyboard/></openbox_config>";
    put(&t.file(OLD), old, 0o640);
    put(&t.file(KEYS), BINDINGS.as_bytes(), 0o640);
    let session =
        b"[General]\nwindow_manager=mywm\nleave_alone=yes\n[Environment]\nGTK_THEME=personal\n";
    put(&t.file(WM), session, 0o640);
    t.call(&["--session", "--plan"], true);
    assert!(!t.receipt("session").exists());
    t.call(&["--session", "--apply"], true);
    t.call(&["--session", "--apply"], true);
    assert_eq!(fs::read(t.file(OLD)).unwrap(), old);
    assert!(!t.file(SNAP).exists());
    assert!(t.contents(WM).contains(&format!(
        "window_manager={}\nleave_alone=yes",
        t.file(LAUNCHER).display()
    )));
    assert!(t
        .contents(KEYS)
        .contains("[Print.8]\nComment=DoroShell screenshot"));
    assert!(t.contents(KEYS).contains("Alt%2BF1.1"));
    assert!(t.contents(KEYS).contains("Exec=qterminal"));
    let mut xml = t.contents(xfconf::FILE);
    assert_eq!(
        xfconf::property(&xml, "/general/use_compositing").unwrap(),
        Some(("bool".into(), "false".into()))
    );
    assert_eq!(
        xfconf::property(&xml, "/general/tile_on_move").unwrap(),
        Some(("bool".into(), "true".into()))
    );
    xml = xfconf::with_property(&xml, "/general/workspace_count", "int", Some("4")).unwrap();
    put(&t.file(xfconf::FILE), xml.as_bytes(), 0o644);
    let edited = t
        .contents(WM)
        .replace("GTK_THEME=personal", "GTK_THEME=my-colours");
    put(&t.file(WM), edited.as_bytes(), 0o640);
    t.call(&["--session", "--apply"], true);
    t.call(&["--session", "--undo"], true);
    let remaining = t.contents(xfconf::FILE);
    assert!(xfconf::property(&remaining, "/general/use_compositing")
        .unwrap()
        .is_none());
    assert_eq!(
        xfconf::property(&remaining, "/general/workspace_count")
            .unwrap()
            .unwrap()
            .1,
        "4"
    );
    assert!(
        t.contents(WM).contains("window_manager=mywm")
            && t.contents(WM).contains("GTK_THEME=my-colours")
    );
    assert_eq!(
        read(&t.file(KEYS)).unwrap(),
        present(BINDINGS.as_bytes(), 0o640)
    );
    put(
        &t.file(KEYS),
        b"[Print.8]\nEnabled=true\nExec=my-capture\n",
        0o640,
    );
    t.call(&["--session", "--apply"], false);
    assert!(!t.receipt("session").exists());
    assert_eq!(fs::read(t.file(OLD)).unwrap(), old);
}
#[test]
fn refresh_and_remove_shortcut_groups_preserve_the_file_manager_and_personal_bindings() {
    let t = Sandbox::new();
    put(&t.file(KEYS), BINDINGS.as_bytes(), 0o640);
    t.call(&["--scope", "print-key", "--apply"], true);
    t.call(&["--scope", "start-key", "--apply"], true);
    let extra = "[Meta%2BE.1]\nExec=gio, open, file:///tmp/test\n\n[Meta%2BY.1]\nExec=my-app\n";
    let extended = format!(
        "{}\n{extra}",
        t.contents(KEYS)
            .replace("[Print.8]", "[Print.55]")
            .replace("[Alt%2BF1.1]", "[Alt%2BF1.54]")
    );
    put(&t.file(KEYS), extended.as_bytes(), 0o640);
    t.call(&["--scope", "print-key", "--apply"], true);
    assert_eq!(t.contents(KEYS), extended);
    let edited = extended.replace(
        "Comment=DoroShell screenshot",
        "Comment=Personal screenshot",
    );
    put(&t.file(KEYS), edited.as_bytes(), 0o640);
    t.call(&["--scope", "print-key", "--undo"], false);
    assert_eq!(t.contents(KEYS), edited);
    put(&t.file(KEYS), extended.as_bytes(), 0o640);
    t.call(&["--scope", "print-key", "--undo"], true);
    t.call(&["--scope", "start-key", "--undo"], true);
    let remaining = t.contents(KEYS);
    assert!(remaining.contains("Exec=screengrab, -f"));
    assert!(!remaining.contains("DoroShell Start"));
    assert!(remaining.ends_with(extra));
}

#[test]
fn workspace_property_merge_rejects_compositor_conflict_and_preserves_original_xml() {
    let t = Sandbox::new();
    let original = r#"<?xml version="1.0"?><channel name='xfwm4' version='1.0'><!-- original --><property name='general' type='empty'><property name='use_compositing' type='bool' value='true'/><property name='keyboard' type='string' value='special'/></property></channel>"#;
    put(&t.file(xfconf::FILE), original.as_bytes(), 0o640);
    t.call(&["--scope", "wm", "--apply"], true);
    let saved = t.contents(xfconf::FILE);
    let edit =
        xfconf::with_property(&saved, "/general/use_compositing", "bool", Some("true")).unwrap();
    put(&t.file(xfconf::FILE), edit.as_bytes(), 0o640);
    t.call(&["--scope", "wm", "--undo"], false);
    put(&t.file(xfconf::FILE), saved.as_bytes(), 0o640);
    t.call(&["--scope", "wm", "--undo"], true);
    assert_eq!(
        read(&t.file(xfconf::FILE)).unwrap(),
        present(original.as_bytes(), 0o640)
    );
    assert!(!t.file(WM).exists() && !t.file(OLD).exists());
}
fn old_scope(t: &Sandbox) -> (Value, String) {
    let orig = "<openbox_config><keyboard>\n</keyboard></openbox_config>\n";
    let block="\n<!-- DoroShell native snapping -->\n".to_owned()+&["Left","Right","Down"].iter().map(|k|format!("<keybind key=\"W-{k}\"><action name=\"Execute\"><command>'/old/doroshell-snap' test</command></action></keybind>\n")).collect::<String>();
    let after = orig.replace("</keyboard>", &(block + "</keyboard>"));
    let desktop = b"[Desktop Entry]\nName=DoroShell edge snapping\nExec=/old/doroshell-snap\n";
    let rows = json!({(OLD):{"original":present(orig.as_bytes(),0o640),"previous":present(orig.as_bytes(),0o640),"after":present(after.as_bytes(),0o640)},(SNAP):{"original":absent(),"previous":absent(),"after":present(desktop,0o644)}});
    let j = json!({"version":1,"phase":"installed","files":rows});
    put(&t.receipt("snap"), &serde_json::to_vec(&j).unwrap(), 0o600);
    put(&t.file(OLD), after.as_bytes(), 0o640);
    put(&t.file(SNAP), desktop, 0o644);
    (j, after)
}
#[test]
fn rc2_restore_to_previous_executable_or_remove_fully() {
    let t = Sandbox::new();
    let (j, old) = old_scope(&t);
    let archived = fs::read(t.receipt("snap")).unwrap();
    let xml = old.replace(
        "<keyboard>",
        "<theme><name>personal</name></theme><keyboard>",
    );
    put(&t.file(OLD), xml.as_bytes(), 0o640);
    t.call(&["--scope", "snap", "--apply"], true);
    assert!(!t.file(SNAP).exists());
    assert!(!t.contents(OLD).contains("DoroShell"));
    assert!(t.contents(OLD).contains("personal"));
    t.call(&["--restore-rc2-session"], true);
    t.call(&["--restore-rc2-session"], true);
    assert_eq!(fs::read(t.receipt("snap")).unwrap(), archived);
    assert_eq!(t.contents(OLD), xml);
    assert!(!t.file(WM).exists());
    assert_eq!(read(&t.file(SNAP)).unwrap(), j["files"][SNAP]["after"]);
    t.call(&["--scope", "snap", "--apply"], true);
    let mut journal = t.get("snap");
    journal["phase"] = json!("restoring-rc2");
    put(
        &t.receipt("snap"),
        &serde_json::to_vec(&journal).unwrap(),
        0o600,
    );
    write(&t.file(SNAP), &j["files"][SNAP]["after"]).unwrap();
    t.call(&["--scope", "snap", "--recover"], true);
    assert_eq!(fs::read(t.receipt("snap")).unwrap(), archived);
    t.call(&["--scope", "snap", "--apply"], true);
    t.call(&["--scope", "snap", "--undo"], true);
    assert!(!t.file(SNAP).exists() && !t.file(WM).exists() && !t.receipt("snap").exists());
    assert!(t.contents(OLD).contains("personal"));
}
#[test]
fn malformed_receipt_and_symlink_refused_before_mutation() {
    let t = Sandbox::new();
    let (mut j, old) = old_scope(&t);
    j["files"][".ssh/config"] = j["files"][SNAP].clone();
    put(&t.receipt("snap"), &serde_json::to_vec(&j).unwrap(), 0o600);
    t.call(&["--scope", "snap", "--apply"], false);
    assert_eq!(t.contents(OLD), old);
    assert!(!t.file(WM).exists());
    fs::remove_file(t.receipt("snap")).unwrap();
    fs::create_dir(t.file(".config/xfce4")).unwrap();
    symlink(t._tmp.path(), t.file(".config/xfce4/xfconf")).unwrap();
    t.call(&["--scope", "wm", "--apply"], false);
    assert!(!t.receipt("wm").exists());
    assert!(!t.file(WM).exists());
}
#[test]
fn wm_login_updates_only_owned_values_and_never_runs_during_setup() {
    let t = Sandbox::new();
    let script=b"#!/bin/sh\necho \"$*\" >> \"$HOME/probe\"\ncase \"$*\" in *' -s '*) exit 0;; *use_compositing) echo true;; *tile_on_move) echo false;; *) exit 2;; esac\n";
    put(&t.bin.join("xfconf-query"), script, 0o755);
    t.call(&["--wm-login"], true);
    assert!(!t.file("probe").exists());
    t.call(&["--scope", "wm", "--apply"], true);
    assert!(!t.file("probe").exists());
    t.call(&["--wm-login"], false); // an implicit bus must not be auto-discovered
    assert!(!t.file("probe").exists());
    put(
        &t.bin.join("gdbus"),
        br#"#!/bin/sh
case "$*" in
  *org.xfce.Xfconf) echo "(uint32 ${XFCONF_PEER:-$PPID},)" ;;
  *) echo "(uint32 ${BUS_PEER:-$PPID},)" ;;
esac
"#,
        0o755,
    );
    let login = || {
        let mut c = t.cmd();
        c.env("DBUS_SESSION_BUS_ADDRESS", "fixture")
            .arg("--wm-login");
        c
    };
    let other_home = std::process::id().to_string();
    assert!(!login()
        .env("BUS_PEER", &other_home)
        .output()
        .unwrap()
        .status
        .success());
    assert!(!t.file("probe").exists());
    assert!(!login()
        .env("XFCONF_PEER", &other_home)
        .output()
        .unwrap()
        .status
        .success());
    assert!(!t.contents("probe").contains(" -s "));
    assert!(login().output().unwrap().status.success());
    let log = t.contents("probe");
    assert!(log.contains("use_compositing -s false") && log.contains("tile_on_move -s true"));
    t.call(&["--restore-rc2-session"], true);
    assert!(t.receipt("wm").exists()); // independently installed scope
    t.call(&["--scope", "wm", "--undo"], true);
    t.call(&["--wm-login"], true);
    assert_eq!(t.contents("probe"), log);
}

#[test]
fn prerequisites_checked_before_wm_selection_or_legacy_retirement() {
    let t = Sandbox::new();
    let (_, xml) = old_scope(&t);
    let old = fs::read(t.receipt("snap")).unwrap();
    let call = |args: &[&str], want: bool| {
        let out = t.cmd().env("PATH", &t.bin).args(args).output().unwrap();
        assert_eq!(
            out.status.success(),
            want,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stderr
    };
    for name in ["xfwm4", "xfconf-query"] {
        let p = t.bin.join(name);
        fs::rename(&p, t.bin.join("held")).unwrap();
        call(&["--scope", "snap", "--plan"], true);
        let e = call(&["--scope", "snap", "--apply"], false);
        assert!(String::from_utf8(e)
            .unwrap()
            .contains("one-click installer"));
        assert_eq!(old, fs::read(t.receipt("snap")).unwrap());
        assert!(!t.file(WM).exists());
        assert_eq!(t.contents(OLD), xml);
        fs::rename(t.bin.join("held"), p).unwrap();
    }
    call(&["--scope", "snap", "--apply"], true);
    fs::remove_file(t.bin.join("xfwm4")).unwrap();
    call(&["--restore-rc2-session"], true);
    assert_eq!(old, fs::read(t.receipt("snap")).unwrap());
}
#[test]
fn migrated_python_workspace_and_later_acquisition_use_actual_previous_value() {
    let t = Sandbox::new();
    let key = "/general/workspace_count";
    t.call(&["--scope", "wm", "--apply"], true);
    let personal = xfconf::with_property(&t.contents(xfconf::FILE), key, "int", Some("7")).unwrap();
    put(&t.file(xfconf::FILE), personal.as_bytes(), 0o644);
    t.call(
        &["--scope", "wm", "--legacy-single-desktop", "--apply"],
        false,
    );
    put(&t.receipt("migration"), b"{\"wm\":true}", 0o600);
    t.call(
        &["--scope", "wm", "--legacy-single-desktop", "--apply"],
        true,
    );
    assert_eq!(t.get("wm")["legacy_single_desktop"], true);
    assert_eq!(
        xfconf::property(&t.contents(xfconf::FILE), key)
            .unwrap()
            .unwrap()
            .1,
        "1"
    );
    t.call(&["--scope", "wm", "--apply"], true);
    t.call(&["--restore-rc2-session"], true);
    let xml = t.contents(xfconf::FILE);
    assert_eq!(xfconf::property(&xml, key).unwrap().unwrap().1, "7");
    assert!(xfconf::property(&xml, "/general/tile_on_move")
        .unwrap()
        .is_none());
    put(&t.receipt("modules/single-desktop"), b"{}", 0o600);
    t.call(
        &["--scope", "wm", "--legacy-single-desktop", "--apply"],
        false,
    );
    assert!(!t.receipt("wm").exists());
}
#[test]
fn one_shot_survives_release_replacement_and_protects_current_login() {
    let t = Sandbox::new();
    let xml = xfconf::with_property("", "/general/use_compositing", "bool", Some("true")).unwrap();
    put(&t.file(xfconf::FILE), xml.as_bytes(), 0o640);
    t.call(&["--scope", "wm", "--apply"], true);
    put(
        &t.bin.join("gdbus"),
        br#"#!/bin/sh
case "$*" in
  *NameHasOwner*) echo '(true,)' ;;
  *GetConnectionUnixProcessID*) echo "(uint32 $FAKE_DAEMON,)" ;;
  *GetId*) echo "('$XDG_SESSION_ID',)" ;;
  *) exit 2 ;;
esac
"#,
        0o755,
    );
    put(
        &t.bin.join("xfconf-query"),
        br#"#!/bin/sh
key=${4##*/}
case "$5" in
  -s) printf '%s\n' "$6" > "$HOME/$key" ;;
  -r) rm -f "$HOME/$key" ;;
  *) cat "$HOME/$key" ;;
esac
"#,
        0o755,
    );
    put(&t.file("use_compositing"), b"false", 0o600);
    put(&t.file("tile_on_move"), b"true", 0o600);
    let mut daemon = Command::new("sleep")
        .env_clear()
        .env("HOME", &t.home)
        .arg("30")
        .spawn()
        .unwrap();
    struct Stop<'a>(&'a mut std::process::Child);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let pid = daemon.id();
    let _stop = Stop(&mut daemon);
    let call = |exe: &Path, args: &[&str], login: &str| {
        let out = Command::new(exe)
            .env_clear()
            .env("HOME", &t.home)
            .env(
                "PATH",
                std::env::join_paths([t.bin.as_path(), Path::new("/usr/bin")]).unwrap(),
            )
            .env("DBUS_SESSION_BUS_ADDRESS", "fixture")
            .env("FAKE_DAEMON", pid.to_string())
            .env("XDG_SESSION_ID", login)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    // Before xfconfd flushes, XML may still show the old settings. A matching
    // live daemon confirms the installed values without changing this session.
    put(&t.file(xfconf::FILE), xml.as_bytes(), 0o640);
    let setup = t.bin.join("doroshell-setup");
    call(&setup, &["--scope", "wm", "--undo"], "old");
    let helper = t.file(".local/state/doroshell-native/wm-restore-helper");
    let entry = t.file(".config/autostart/doroshell-restore-window-manager.desktop");
    assert!(entry.is_file() && helper.is_file());
    assert_eq!(t.contents("use_compositing"), "false");
    assert!(!t.receipt("wm").exists());
    fs::remove_file(setup).unwrap();
    call(&helper, &["--wm-restore-login"], "old");
    assert!(entry.is_file());
    assert_eq!(t.contents("use_compositing"), "false");
    // A newer personal change made since removal wins over the restore.
    put(&t.file("tile_on_move"), b"false", 0o600);
    call(&helper, &["--wm-restore-login"], "new");
    assert_eq!(t.contents("use_compositing").trim(), "true");
    assert_eq!(t.contents("tile_on_move"), "false");
    assert!(!helper.exists() && !entry.exists() && !t.receipt("wm-restore").exists());
}

#[test]
fn cancelled_downgrade_reinstates_releases_exact_newly_acquired_scope() {
    for scope in ["snap", "session"] {
        let t = Sandbox::new();
        let args = if scope == "session" {
            vec!["--session", "--apply"]
        } else {
            vec!["--scope", "snap", "--apply"]
        };
        t.call(&args, true);
        let before = read(&t.receipt(scope)).unwrap();
        t.call(&["--restore-rc2-session"], true);
        assert!(!t.file(WM).exists() && !t.receipt(scope).exists());
        assert!(t.receipt("rc2-session-reapply").exists());
        // External edits made after suspension cannot be overwritten. Scope
        // acquisition remains cancellable with a retry after resolving them.
        let entry = t.file(".config/autostart/doroshell-xfwm-settings.desktop");
        put(&entry, b"# personal", 0o600);
        t.call(&["--cancel-rc2-session"], false);
        assert_eq!(fs::read(&entry).unwrap(), b"# personal");
        fs::remove_file(&entry).unwrap();
        t.call(&["--cancel-rc2-session"], true);
        t.call(&["--cancel-rc2-session"], true);
        assert_eq!(read(&t.receipt(scope)).unwrap(), before);
        assert!(!t.receipt("rc2-session-reapply").exists());
        assert!(t
            .contents(WM)
            .contains(&format!("window_manager={}", t.file(LAUNCHER).display())));
    }
}

#[test]
fn expired_session_address_permits_offline_restore() {
    let t = Sandbox::new();
    let address = format!("unix:path={}", t._tmp.path().join("closed.sock").display());
    for stale in [false, true] {
        if stale {
            drop(
                std::os::unix::net::UnixListener::bind(t._tmp.path().join("closed.sock")).unwrap(),
            );
        }
        t.call(&["--scope", "wm", "--apply"], true);
        let result = t
            .cmd()
            .env("DBUS_SESSION_BUS_ADDRESS", &address)
            .args(["--scope", "wm", "--undo"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            !t.receipt("wm").exists() && !t.receipt("wm-restore").exists() && !t.file(WM).exists()
        );
    }
}

#[test]
fn xfwm4_launcher_runs_one_real_command_and_upgrades_previous_receipt() {
    let t = Sandbox::new();
    t.call(&["--scope", "wm", "--apply"], true);
    let mut old = t.get("wm");
    let old_selection = present(b"[General]\nwindow_manager=xfwm4\n", 0o644);
    old["files"]
        .as_object_mut()
        .unwrap()
        .remove(LAUNCHER)
        .unwrap();
    old["files"][WM]["after"] = old_selection.clone();
    write(&t.file(WM), &old_selection).unwrap();
    fs::remove_file(t.file(LAUNCHER)).unwrap();
    put(&t.receipt("wm"), &serde_json::to_vec(&old).unwrap(), 0o600);
    t.call(&["--scope", "wm", "--apply"], true);
    assert!(t.get("wm")["files"][LAUNCHER].is_object());
    assert!(!t.contents(WM).contains("PATH="));
    let wrapper = t.file(LAUNCHER);
    let log = t.file("wm-args");
    put(
        &t.bin.join("xfwm4"),
        b"#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/wm-args\"\n",
        0o755,
    );
    assert!(Command::new(wrapper)
        .env_clear()
        .env("HOME", &t.home)
        .env("PATH", &t.bin)
        .status()
        .unwrap()
        .success());
    assert_eq!(fs::read(log).unwrap(), b"--compositor=off\n");
    t.call(&["--scope", "wm", "--undo"], true);
    assert!(!t.file(WM).exists() && !t.file(LAUNCHER).exists());
}

#[test]
fn managed_pre_dpi_launcher_upgrades_and_undo_restores_the_original_session() {
    let t = Sandbox::new();
    let original = present(
        b"[General]\nwindow_manager=mywm\n[Environment]\nKEEP=one\n",
        0o640,
    );
    write(&t.file(WM), &original).unwrap();
    t.call(&["--scope", "wm", "--apply"], true);
    let old = present(b"#!/bin/sh\nexec xfwm4 --compositor=off\n", 0o755);
    let mut receipt = t.get("wm");
    receipt["files"][LAUNCHER]["after"] = old.clone();
    put(
        &t.receipt("wm"),
        &serde_json::to_vec(&receipt).unwrap(),
        0o600,
    );
    put(&t.file(LAUNCHER), b"# personal launcher\n", 0o755);
    t.call(&["--scope", "wm", "--apply"], false);
    assert_eq!(t.contents(LAUNCHER), "# personal launcher\n");
    write(&t.file(LAUNCHER), &old).unwrap();

    t.call(&["--scope", "wm", "--apply"], true);
    let upgraded = t.get("wm");
    assert_eq!(upgraded["files"][LAUNCHER]["previous"], old);
    assert_eq!(
        upgraded["files"][LAUNCHER]["after"],
        read(&t.file(LAUNCHER)).unwrap()
    );
    assert!(t.contents(LAUNCHER).contains("restore-dpi"));
    t.call(&["--scope", "wm", "--apply"], true);
    assert_eq!(t.get("wm"), upgraded);
    t.call(&["--scope", "wm", "--undo"], true);
    assert_eq!(read(&t.file(WM)).unwrap(), original);
    assert!(!t.file(LAUNCHER).exists());
}

#[test]
fn xfwm4_starts_after_the_dpi_attempt_even_if_the_helper_fails_or_hangs() {
    let t = Sandbox::new();
    t.call(&["--scope", "wm", "--apply"], true);
    let helper = t.bin.join("doroshell-display");
    put(
        &t.bin.join("xfwm4"),
        b"#!/bin/sh\nprintf '%s\\n' \"$@\" >>\"$HOME/order\"\n",
        0o755,
    );
    for action in [
        Some("exit 0"),
        Some("exit 1"),
        Some("trap '' TERM; exec /usr/bin/sleep 20"),
        None,
    ] {
        if let Some(action) = action {
            put(
                &helper,
                format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >>\"$HOME/order\"\n{action}\n")
                    .as_bytes(),
                0o755,
            );
        } else {
            fs::remove_file(&helper).unwrap();
        }
        let run = Command::new("/usr/bin/timeout")
            .arg("7")
            .arg(t.file(LAUNCHER))
            .env_clear()
            .env("HOME", &t.home)
            .env("PATH", &t.bin)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{action:?}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let order = if action.is_some() {
            "restore-dpi\n--compositor=off\n"
        } else {
            "--compositor=off\n"
        };
        assert_eq!(t.contents("order"), order);
        fs::remove_file(t.file("order")).unwrap();
    }
}

#[test]
#[ignore = "uses a private Xvfb, D-Bus, xprop and DOROSHELL_TEST_DISPLAY pointing at the built helper"]
fn window_manager_reads_the_saved_dpi_at_startup() {
    let t = Sandbox::new();
    let display = std::env::var_os("DOROSHELL_TEST_DISPLAY").expect("Set DOROSHELL_TEST_DISPLAY");
    fs::copy(display, t.bin.join("doroshell-display")).unwrap();
    t.call(&["--scope", "wm", "--apply"], true);
    // Observe what the WM inherits at exec, before any LXQt autostart can repair it.
    put(
        &t.bin.join("xfwm4"),
        b"#!/bin/sh\nexec xprop -root -notype RESOURCE_MANAGER\n",
        0o755,
    );
    fs::create_dir_all(t.file(".config/doroshell")).unwrap();
    let mut probe = Command::new("xvfb-run");
    probe
        .args([
            "-a",
            "-s",
            "-noreset -nolisten tcp -extension GLX -screen 0 640x480x24",
            "dbus-run-session",
            "--",
            "sh",
            "-eu",
            "-c",
            r#"
            for scale in 100 125 150 175 200; do
                printf '{"scale":%s}\n' "$scale" > "$HOME/.config/doroshell/display.json"
                xprop -root -f RESOURCE_MANAGER 8s -set RESOURCE_MANAGER 'Xcursor.size: 30'
                "$1"
            done"#,
            "probe",
        ])
        .arg(t.file(LAUNCHER))
        .env_clear()
        .env("HOME", &t.home)
        .env("TMPDIR", t._tmp.path())
        .env(
            "PATH",
            std::env::join_paths([t.bin.as_path(), Path::new("/usr/bin")]).unwrap(),
        )
        .env("LIBGL_ALWAYS_SOFTWARE", "1");
    let mesa = Path::new("/usr/share/glvnd/egl_vendor.d/50_mesa.json");
    if mesa.is_file() {
        probe.env("__EGL_VENDOR_LIBRARY_FILENAMES", mesa);
    }
    let out = probe.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let probe = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<_> = probe.lines().collect();
    assert_eq!(lines.len(), 5, "{probe}");
    for (line, dpi) in lines.into_iter().zip([96, 120, 144, 168, 192]) {
        assert!(
            line.contains("Xcursor.size: 30") && line.contains(&format!(r"Xft.dpi:\t{dpi}\n")),
            "{line}"
        );
    }
}

#[test]
fn spaced_home_preserves_lxqt_environment_including_personal_path_changes() {
    for original in [
        None,
        Some("/opt/user:/usr/bin"),
        Some("/opt/tool suite:/opt/user:/usr/bin"),
        Some("@ByteArray(/opt/user:/usr/bin)"),
        Some("\"/opt/user:/usr/bin\""),
    ] {
        let mut t = Sandbox::new();
        t.home = t._tmp.path().join("café 東京");
        fs::create_dir(&t.home).unwrap();
        let mut source = "[General]\nwindow_manager=mywm\n[Environment]\nKEEP=one\nQT_SCALE_FACTOR=1.25\nGDK_DPI_SCALE=1.5\n".to_owned();
        if let Some(p) = original {
            source += &format!("PATH={p}\n");
        }
        put(&t.file(WM), source.as_bytes(), 0o640);
        t.call(&["--scope", "wm", "--apply"], true);
        let conf = t.contents(WM);
        assert!(conf.contains("QT_SCALE_FACTOR=1.25") && conf.contains("GDK_DPI_SCALE=1.5"));
        assert!(conf.contains("window_manager=doroshell-xfwm4"));
        assert!(conf.contains(r#"\"$HOME/.local/share/doroshell/xfwm-launch\":"#));
        t.call(&["--scope", "wm", "--apply"], true);
        t.call(&["--scope", "wm", "--undo"], true);
        assert_eq!(
            read(&t.file(WM)).unwrap(),
            present(source.as_bytes(), 0o640)
        );
        t.call(&["--scope", "wm", "--apply"], true);
        let edited = t
            .contents(WM)
            .replace("KEEP=one", "KEEP=two")
            .replace("QT_SCALE_FACTOR=1.25", "QT_SCALE_FACTOR=1.75");
        assert!(edited.contains("GDK_DPI_SCALE=1.5"));
        let edited = if original.is_some() {
            edited.replace("/opt/user:/usr/bin", "/opt/personal:/usr/bin")
        } else {
            edited.replace(r#"\"$PATH\""#, "/opt/personal:/usr/bin")
        };
        put(&t.file(WM), edited.as_bytes(), 0o640);
        t.call(&["--scope", "wm", "--apply"], true);
        t.call(&["--scope", "wm", "--undo"], true);
        let out = t.contents(WM);
        assert!(
            out.contains("KEEP=two")
                && out.contains("QT_SCALE_FACTOR=1.75")
                && out.contains("GDK_DPI_SCALE=1.5")
                && out.contains("/opt/personal:/usr/bin")
                && out.contains("window_manager=mywm")
        );
        if original.is_some_and(|s| s.contains("tool suite")) {
            assert!(out.contains("PATH=/opt/tool suite:/opt/personal:/usr/bin\n"));
        }
        assert!(!out.contains("xfwm-launch") && !t.file(LAUNCHER).exists());
    }
}

#[test]
#[ignore = "uses a private Xvfb, D-Bus and the installed lxqt-globalkeysd"]
fn a_running_shortcut_daemon_keeps_the_installed_print_key() {
    let t = Sandbox::new();
    put(&t.file(KEYS), BINDINGS.as_bytes(), 0o640);
    // Install while the daemon runs, then make it save its own copy as a panel start does.
    let script = r#"
        lxqt-globalkeysd </dev/null >/dev/null 2>&1 &
        bus="gdbus call --session --timeout 3 --dest org.lxqt.global_key_shortcuts --object-path /daemon"
        until $bus --method org.lxqt.global_key_shortcuts.daemon.getAllActionIds >/dev/null 2>&1; do sleep 0.1; done
        "$1" --scope print-key --apply >/dev/null
        $bus --method org.lxqt.global_key_shortcuts.daemon.addCommandAction Meta+F12 true '[]' probe >/dev/null
        $bus --method org.lxqt.global_key_shortcuts.daemon.getAllActions
        kill $(pgrep -u "$(id -u)" -f -n '^lxqt-globalkeysd$') 2>/dev/null || true"#;
    let mut probe = Command::new("xvfb-run");
    probe
        .args([
            "-a",
            "-s",
            "-noreset -nolisten tcp",
            "dbus-run-session",
            "--",
            "sh",
            "-eu",
            "-c",
            script,
            "probe",
        ])
        .arg(t.bin.join("doroshell-setup"))
        .env_clear()
        .env("HOME", &t.home)
        .env("TMPDIR", t._tmp.path())
        .env("XDG_CONFIG_DIRS", t._tmp.path().join("system"))
        .env(
            "PATH",
            std::env::join_paths([t.bin.as_path(), Path::new("/usr/bin")]).unwrap(),
        );
    let out = probe.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let live = String::from_utf8(out.stdout).unwrap();
    assert!(
        live.contains("doroshell-screenshot") && !live.contains("screengrab"),
        "daemon holds: {live}"
    );
    let file = t.contents(KEYS);
    assert!(
        file.contains("DoroShell screenshot") && !file.contains("screengrab"),
        "{file}"
    );
    assert!(
        file.contains("Exec=qterminal"),
        "other bindings are kept: {file}"
    );
}
