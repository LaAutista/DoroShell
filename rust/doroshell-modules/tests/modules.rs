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
