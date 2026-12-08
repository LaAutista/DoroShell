// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::{
    files,
    theme_handoff::{cancel, finish, prepare},
    xfconf,
};
use serde_json::{json, Map, Value};
use std::{
    env, fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{tempdir, TempDir};
const RECEIPT: &str = ".local/state/doroshell/theme.json";
const JOURNAL: &str = ".local/state/doroshell-native/theme-handoff.json";
const PENDING: &str = ".local/state/doroshell/theme-native-pending.json";
const LXQT: &str = ".config/lxqt/lxqt.conf";
const OPENBOX: &str = ".config/openbox/rc.xml";
const ASSET: &str = ".local/share/themes/DoroShell/xfwm4/themerc";
const XML:&str="<?xml version=\"1.0\"?><channel name=\"xfwm4\" version=\"1.0\"><property name=\"general\" type=\"empty\"><property name=\"theme\" type=\"string\" value=\"DoroShell\"/><property name=\"custom\" type=\"int\" value=\"8\"/></property></channel>\n";
fn put(root: &Path, name: &str, data: impl AsRef<[u8]>, mode: u32) {
    files::atomic(&root.join(name), data.as_ref(), mode).unwrap();
}
fn raw(root: &Path, name: &str) -> Value {
    files::read_limit(&root.join(name), 64 * 1024 * 1024).unwrap()
}
fn json_file(root: &Path, name: &str) -> Value {
    serde_json::from_slice(&fs::read(root.join(name)).unwrap()).unwrap()
}
fn write_json(root: &Path, name: &str, v: &Value) {
    put(root, name, serde_json::to_vec(v).unwrap(), 0o600);
}
fn fixture_receipt(rust: bool) -> Value {
    let mut all = vec![
        ".config/doroshell/panel-theme.qss",
        ".config/doroshell/panel-theme-glass.qss",
        ".config/doroshell/start-theme.qss",
        ".config/doroshell/start-theme-glass.qss",
        ".local/share/color-schemes/DoroShell.colors",
        ".local/share/org.kde.syntax-highlighting/themes/doroshell.theme",
        ".config/doroshell/theme.conf",
        LXQT,
        ".config/katerc",
        ".config/dolphinrc",
    ]
    .into_iter()
    .map(String::from)
    .collect::<Vec<_>>();
    if rust {
        let dir = ".local/share/themes/DoroShell/xfwm4/";
        all.push(format!("{dir}themerc"));
        for state in ["active", "inactive"] {
            for part in [
                "title-1",
                "title-2",
                "title-3",
                "title-4",
                "title-5",
                "bottom",
                "bottom-left",
                "bottom-right",
                "top-left",
                "top-right",
                "left",
                "right",
            ] {
                all.push(format!("{dir}{part}-{state}.xpm"));
            }
        }
        for part in [
            "close",
            "hide",
            "maximize",
            "maximize-toggled",
            "menu",
            "shade",
            "shade-toggled",
            "stick",
            "stick-toggled",
        ] {
            for state in ["active", "inactive", "pressed", "prelight"] {
                all.push(format!("{dir}{part}-{state}.xpm"));
            }
        }
    } else {
        all.extend([
            OPENBOX.to_owned(),
            ".local/share/themes/DoroShell/openbox-3/themerc".to_owned(),
        ]);
    }
    let backup: Map<_, _> = all
        .into_iter()
        .map(|s| (s, json!({"data":null,"mode":420})))
        .collect();
    let mut receipt = json!({"version":1,"backup":backup,"edits":[{"file":".config/doroshell/theme.conf","section":"Theme","key":"name","after":"polar"}]});
    if rust {
        receipt["xfwm4"] = json!({"before":"Original Xfwm","after":"DoroShell"});
    }
    receipt
}
struct Fixture {
    _root: TempDir,
    home: PathBuf,
    rust: PathBuf,
    cpp: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = tempdir().unwrap();
        let home = root.path().join("Café home");
        fs::create_dir(&home).unwrap();
        let rust = root.path().join("rust");
        let cpp = root.path().join("cpp");
        for (bundle, rev, id) in [(&rust, "a", "123abc"), (&cpp, "b", "abc123")] {
            put(
                bundle,
                ".doroshell-release",
                format!("{}\nstable\nbuild-{id}\n", rev.repeat(40)),
                0o644,
            );
        }
        put(&rust, ".doroshell-rust-theme-v1", "1\n", 0o644);
        Self {
            _root: root,
            home,
            rust,
            cpp,
        }
    }
    fn stub() -> Self {
        let f = Self::new();
        let guard="set -eu\n[ \"$DBUS_SESSION_BUS_ADDRESS\" = unix:path=/dev/null ]\n[ \"$XDG_CONFIG_HOME\" = \"$HOME/.config\" ]\n[ \"${DISPLAY+x}\" != x ]\n[ \"${DOROSHELL_TEST_HOST+x}\" != x ]\ncd \"$HOME\"\n";
        put(&f.rust,"bin/doroshell-theme",format!("#!/bin/sh\n{guard}[ \"$1\" = --restore ]\n! grep -q '\"xfwm4\"' .local/state/doroshell/theme.json\nrm .local/state/doroshell/theme.json\nrm -f .local/share/themes/DoroShell/xfwm4/themerc\n"),0o755);
        put(&f.cpp,"bin/doroshell-theme",format!("#!/bin/sh\n{guard}[ \"$2\" = polar ]\ncase \"$1\" in\n--plan) test -f .local/state/doroshell/theme.json;;\n--apply) test -f .config/openbox/rc.xml\ncp \"$(dirname \"$0\")/expected.json\" .local/state/doroshell/theme.json\nchmod 600 .local/state/doroshell/theme.json\nprintf 'installed cpp\\n' >> .config/openbox/rc.xml;;\n*) exit 1;;\nesac\n"),0o755);
        write_json(&f.cpp, "bin/expected.json", &fixture_receipt(false));
        write_json(&f.home, RECEIPT, &fixture_receipt(true));
        put(&f.home, OPENBOX, b"personal xml\n", 0o640);
        put(&f.home, ASSET, b"rust resource\n", 0o644);
        put(&f.home, LXQT, b"[Personal]\nkeep=1\n", 0o640);
        put(&f.home, xfconf::FILE, XML, 0o640);
        f
    }
    fn prepare(&self) -> files::Result<()> {
        prepare(&self.home, &self.rust, &self.cpp)
    }
    fn cancel(&self) -> files::Result<()> {
        cancel(&self.home, &self.rust, &self.cpp)
    }
    fn finish(&self) -> files::Result<()> {
        finish(&self.home, &self.rust, &self.cpp)
    }
}
#[test]
fn unsupported_or_uninstalled_is_never_adopted() {
    let f = Fixture::new();
    f.prepare().unwrap();
    f.cancel().unwrap();
    f.finish().unwrap();
    assert_eq!(fs::read_dir(&f.home).unwrap().count(), 0);
    let f = Fixture::stub();
    write_json(&f.home, RECEIPT, &fixture_receipt(false));
    let previous = raw(&f.home, RECEIPT);
    f.prepare().unwrap();
    assert_eq!(raw(&f.home, RECEIPT), previous);
    assert!(!f.home.join(JOURNAL).exists());
    let mut invalid = fixture_receipt(true);
    invalid["backup"]["../../private-file"] = json!({"data":null,"mode":420});
    write_json(&f.home, RECEIPT, &invalid);
    assert!(f.prepare().is_err());
    assert!(!f.home.join(JOURNAL).exists());
    write_json(&f.home, RECEIPT, &fixture_receipt(true));
    put(&f.home, PENDING, "original", 0o600);
    assert!(f.prepare().unwrap_err().to_string().contains("pending"));
    assert_eq!(fs::read(f.home.join(PENDING)).unwrap(), b"original");
    fs::remove_file(f.home.join(PENDING)).unwrap();
    fs::remove_file(f.home.join(ASSET)).unwrap();
    symlink("/dev/null", f.home.join(ASSET)).unwrap();
    assert!(f.prepare().is_err());
    assert!(!f.home.join(JOURNAL).exists());
}
#[test]
fn runtime_pair_and_completed_state_follow_the_exchange() {
    let f = Fixture::stub();
    let baseline = raw(&f.home, RECEIPT);
    f.prepare().unwrap();
    assert!(json_file(&f.home, JOURNAL)["prepared"].as_bool().unwrap());
    assert!(!f.home.join(ASSET).exists());
    assert_eq!(json_file(&f.home, RECEIPT), fixture_receipt(false));
    let x = fs::read_to_string(f.home.join(xfconf::FILE)).unwrap();
    assert!(x.contains("Original Xfwm") && x.contains("custom"));
    f.prepare().unwrap();
    f.cancel().unwrap();
    assert_eq!(raw(&f.home, RECEIPT), baseline);
    assert_eq!(fs::read_to_string(f.home.join(xfconf::FILE)).unwrap(), XML);
    assert!(!f.home.join(JOURNAL).exists());
    assert_eq!(fs::read(f.home.join(ASSET)).unwrap(), b"rust resource\n");
    f.prepare().unwrap();
    let original = fs::read(f.cpp.join(".doroshell-release")).unwrap();
    put(
        &f.cpp,
        ".doroshell-release",
        format!("{}\nstable\nbuild-321cba\n", "d".repeat(40)),
        0o644,
    );
    assert!(f.prepare().is_err() && f.finish().is_err() && f.cancel().is_err());
    put(&f.cpp, ".doroshell-release", original, 0o644);
    put(
        &f.home,
        OPENBOX,
        "session restore and subsequent personal edits",
        0o640,
    );
    f.prepare().unwrap();
    let prepared_receipt = raw(&f.home, RECEIPT);
    files::write(&f.home.join(RECEIPT), &baseline).unwrap();
    assert!(f.finish().is_err());
    assert!(f.home.join(JOURNAL).exists());
    files::write(&f.home.join(RECEIPT), &prepared_receipt).unwrap();
    fs::rename(&f.rust, f.rust.with_extension("parked")).unwrap();
    finish(&f.home, &f.rust.with_extension("parked"), &f.cpp).unwrap();
    assert!(!f.home.join(JOURNAL).exists());
    assert_eq!(
        fs::read(f.home.join(OPENBOX)).unwrap(),
        b"session restore and subsequent personal edits"
    );
}
#[test]
fn interrupted_switch_retries_or_cancels_and_preserves_conflicts() {
    let f = Fixture::stub();
    let baseline = raw(&f.home, RECEIPT);
    f.prepare().unwrap();
    let mut j = json_file(&f.home, JOURNAL);
    j["prepared"] = false.into();
    write_json(&f.home, JOURNAL, &j);
    assert!(f.finish().is_err());
    // The receipt is already RC2, but later files or the completion checkpoint were lost.
    files::write(&f.home.join(ASSET), &j["files"][ASSET]["before"]).unwrap();
    let old = raw(&f.home, LXQT);
    put(&f.home, LXQT, "personal change encountered on retry", 0o640);
    assert!(f.prepare().is_err() && f.cancel().is_err());
    assert!(f.home.join(ASSET).exists());
    files::write(&f.home.join(LXQT), &old).unwrap();
    f.prepare().unwrap();
    assert!(!f.home.join(ASSET).exists());
    let xml = fs::read_to_string(f.home.join(xfconf::FILE))
        .unwrap()
        .replace("value=\"8\"", "value=\"9\"");
    put(&f.home, xfconf::FILE, xml, 0o640);
    f.cancel().unwrap();
    assert_eq!(raw(&f.home, RECEIPT), baseline);
    let xml = fs::read_to_string(f.home.join(xfconf::FILE)).unwrap();
    assert!(xml.contains("value=\"DoroShell\"") && xml.contains("value=\"9\""));
}
#[test]
fn transient_path_cannot_leak_into_real_configuration() {
    let f = Fixture::stub();
    let exe = f.cpp.join("bin/doroshell-theme");
    let mut data = fs::read_to_string(&exe).unwrap();
    data.push_str("printf '%s' \"$HOME\" >> .config/openbox/rc.xml\n");
    put(&f.cpp, "bin/doroshell-theme", data, 0o755);
    assert!(f
        .prepare()
        .unwrap_err()
        .to_string()
        .contains("temporary home"));
    assert!(!f.home.join(JOURNAL).exists());
    assert_eq!(fs::read(f.home.join(OPENBOX)).unwrap(), b"personal xml\n");
}
fn real(exe: &Path, home: &Path, args: &[&str]) {
    let output = Command::new(exe)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", home)
        .env("QT_QPA_PLATFORM", "offscreen")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/dev/null")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
#[ignore = "Set DOROSHELL_TEST_RUST_THEME and DOROSHELL_TEST_RC2_THEME to the two independently built helpers"]
fn released_helpers_round_trip_with_personal_state() {
    let f = Fixture::new();
    let cp = f.cpp.join("bin/doroshell-theme");
    let rs = f.rust.join("bin/doroshell-theme");
    for (envkey, where_) in [
        ("DOROSHELL_TEST_RUST_THEME", &rs),
        ("DOROSHELL_TEST_RC2_THEME", &cp),
    ] {
        fs::create_dir_all(where_.parent().unwrap()).unwrap();
        fs::copy(env::var_os(envkey).expect(envkey), where_).unwrap();
        fs::set_permissions(where_, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let xml=b"<openbox_config><theme><name>Original &amp; Personal</name></theme><keyboard/></openbox_config>\n";
    put(&f.home, OPENBOX, xml, 0o640);
    put(&f.home, LXQT, b"[General]\r\nimportant=1\r\n", 0o640);
    real(&cp, &f.home, &["--apply", "heretic"]);
    real(&rs, &f.home, &["--apply", "heretic"]);
    real(&rs, &f.home, &["--apply", "polar"]);
    let mut lx = fs::read(f.home.join(LXQT)).unwrap();
    lx.extend_from_slice(b"\n[Personal]\nkeep=important\n");
    put(&f.home, LXQT, lx, 0o640);
    // This is the exact field a real live Rust apply writes. The environment stays
    // offline so this also exercises a downgrade with an unavailable XFConf daemon.
    let mut source = json_file(&f.home, RECEIPT);
    source["xfwm4"] = json!({"before":"Personal Xfwm","after":"DoroShell"});
    write_json(&f.home, RECEIPT, &source);
    put(&f.home, xfconf::FILE, XML, 0o640);
    let installed = raw(&f.home, RECEIPT);
    let initial_lx = raw(&f.home, LXQT);
    f.prepare().unwrap();
    f.prepare().unwrap();
    f.cancel().unwrap();
    assert_eq!(raw(&f.home, RECEIPT), installed);
    assert_eq!(raw(&f.home, LXQT), initial_lx);
    assert_eq!(fs::read(f.home.join(OPENBOX)).unwrap(), xml);
    f.prepare().unwrap();
    f.finish().unwrap();
    assert!(!f.home.join(ASSET).exists());
    assert!(fs::read_to_string(f.home.join(xfconf::FILE))
        .unwrap()
        .contains("Personal Xfwm"));
    assert!(json_file(&f.home, RECEIPT)["edits"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["key"] == "name" && e["after"] == "polar"));
    real(&cp, &f.home, &["--apply", "polar"]);
    real(&cp, &f.home, &["--restore"]);
    let lx = fs::read_to_string(f.home.join(LXQT)).unwrap();
    assert!(lx.contains("important=1") && lx.contains("keep=important"));
    assert_eq!(raw(&f.home, LXQT)["mode"], 0o640);
    assert_eq!(fs::read(f.home.join(OPENBOX)).unwrap(), xml);
    assert_eq!(raw(&f.home, OPENBOX)["mode"], 0o640);
}
