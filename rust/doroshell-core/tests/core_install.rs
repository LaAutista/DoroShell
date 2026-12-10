// SPDX-License-Identifier: GPL-2.0-or-later
//! The real core and setup CLIs share a private installation prefix. Panel,
//! cursor and theme helpers record their calls here; their own crates test
//! actual panel, cursor and colour rendering.
use doroshell_setup::files::*;
use serde_json::{json, Value};
use std::{
    env, fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};
use tempfile::TempDir;
const D: &str = ".local/state/doroshell-native";
const CORE: &str = ".local/state/doroshell-native/core.json";
const PREF: &str = ".config/doroshell/input-preferences.json";
const KEY: &str = ".config/lxqt/globalkeyshortcuts.conf";
const RC: &str = ".config/openbox/rc.xml";
const WM: &str = ".config/lxqt/session.conf";
const PANEL: &str = ".config/doroshell/panel.conf";
const THEME: &str = ".local/state/doroshell/theme.json";
const SHOT: &str = ".local/share/applications/doroshell-screenshot.desktop";
const MENU: &str = ".local/share/applications/lxqt-comfort.desktop";
const UPDATE: &str = ".local/bin/doroshell-update";
const DESKTOP: &str = ".config/autostart/lxqt-desktop.desktop";
const INPUT: &str = ".local/share/applications/lxqt-config-input.desktop";

struct Install {
    _tmp: TempDir,
    home: PathBuf,
    bin: PathBuf,
}
impl Install {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home ü");
        let bin = temp.path().join("runtime/bin");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::hard_link(
            env!("CARGO_BIN_EXE_doroshell-core"),
            bin.join("doroshell-core"),
        )
        .unwrap();
        for command in [
            "xfwm4",
            "xfconf-query",
            "doroshell-setup",
            "doroshell-theme",
            "doroshell-panel-profile",
            "doroshell-cursor",
            "doroshell-maintenance",
            "doroshell-settings",
            "doroshell-start",
            "doroshell-screenshot",
            "doroshell-network",
            "doroshell-clipboard",
            "doroshell-desktop",
            "doroshell-config-input",
            "doroshell-input-preferences",
            "pcmanfm-qt",
            "doroshell-video-worker",
            "doroshell-display",
        ] {
            fs::hard_link(env::current_exe().unwrap(), bin.join(command)).unwrap();
        }
        atomic(
            &temp.path().join("system/lxqt/globalkeyshortcuts.conf"),
            b"[Print.1]\nExec=screengrab, -f\n[Alt%2BF1.1]\npath=/panel/fancymenu/show_hide\n",
            0o644,
        )
        .unwrap();
        Self {
            _tmp: temp,
            home,
            bin,
        }
    }
    fn file(&self, n: &str) -> PathBuf {
        self.home.join(n)
    }
    fn get(&self, n: &str) -> Value {
        read(&self.file(n)).unwrap()
    }
    fn put(&self, n: &str, b: &[u8], mode: u32) {
        atomic(&self.file(n), b, mode).unwrap()
    }
    fn json(&self, n: &str) -> Value {
        serde_json::from_slice(&bytes(&self.get(n)).unwrap()).unwrap()
    }
    fn call(&self, prog: &str, args: &[&str], success: bool) {
        let o = Command::new(self.bin.join(prog))
            .env_clear()
            .env(
                "PATH",
                std::env::join_paths([self.bin.as_path(), Path::new("/usr/bin")]).unwrap(),
            )
            .env("HOME", &self.home)
            .env("XDG_CONFIG_DIRS", self._tmp.path().join("system"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            o.status.success(),
            success,
            "{prog} {args:?}: {} {}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }
    fn core(&self, args: &[&str], success: bool) {
        self.call("doroshell-core", args, success);
    }
    fn contents(&self, n: &str) -> String {
        fs::read_to_string(self.file(n)).unwrap()
    }
}
fn fixture(name: &str) -> Result<()> {
    let home = PathBuf::from(env::var_os("HOME").unwrap());
    let a = env::args().skip(1).collect::<Vec<_>>();
    let has = |s: &str| a.iter().any(|x| x == s);
    let file = |n: &str| home.join(n);
    match name {
        "doroshell-panel-profile" => {
            let rec = file(&format!("{D}/panel.json"));
            if let Some(idx) = a.iter().position(|s| s == "--panel") {
                if !matches!(
                    a.get(idx + 1).map(String::as_str),
                    Some("panel1" | "panel2")
                ) {
                    return Err("Unknown panel".into());
                }
            }
            if has("--apply") {
                atomic(&rec, b"{}", 0o600)?;
                atomic(&file(PANEL), b"[panel1]", 0o600)?;
            }
            if has("--undo") {
                write(&file(PANEL), &absent())?;
                write(&rec, &absent())?;
            }
        }
        "doroshell-theme" => {
            let rec = file(THEME);
            if home.join("theme-probe").is_file() {
                use std::io::Write;
                let mut f = fs::OpenOptions::new()
                    .append(true)
                    .open(home.join("theme-probe"))?;
                writeln!(
                    f,
                    "{} {}",
                    a.join(" "),
                    env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default()
                )?;
            }
            if has("--status") {
                let text = fs::read_to_string(&rec).unwrap_or_else(|_| "windows".into());
                let old = serde_json::from_str::<Value>(&text).ok();
                let preset = old
                    .as_ref()
                    .and_then(|v| v["selected"].as_str())
                    .unwrap_or(&text);
                println!("{}", json!({"pending":false,"preset":preset}));
            } else if let Some(i) = a.iter().position(|s| s == "--apply") {
                if home.join("theme-personal-change").is_file() {
                    return Err("Personal theme edit".into());
                }
                atomic(
                    &rec,
                    serde_json::to_vec(&json!({"backup":{},"selected":a[i+1]}))?.as_slice(),
                    0o600,
                )?;
            } else if has("--restore") {
                write(&rec, &absent())?;
            }
        }
        "doroshell-cursor" => {
            let rec = file(".local/state/lxqt-comfort/cursor-install.json");
            if has("--apply") {
                atomic(&rec, b"{}", 0o600)?;
            } else if has("--rollback") {
                write(&rec, &absent())?;
            }
        }
        "doroshell-input-preferences" => {
            if has("--remove-first-login") {
                write(&file(PREF), &absent())?;
            }
        }
        _ => return Err(format!("Unexpected helper invocation {name}").into()),
    }
    Ok(())
}
fn whole_install() {
    let t = Install::new();
    let original = br#"{"version":1,"rules":{},"receipts":{},"all_mice":false}"#;
    t.put(PREF, original, 0o600);
    t.core(&["--plan", "--panel", "wrong"], false);
    t.core(&["--remove", "--panel", "panel2"], false);
    t.core(&["--apply", "--panel", "panel999"], false);
    t.core(&["--refresh"], false);
    t.core(&["--plan"], true);
    assert_eq!(t.get(CORE), absent());
    assert_eq!(t.get(RC), absent());
    fs::rename(t.bin.join("doroshell-config-input"), t.bin.join("held")).unwrap();
    t.core(&["--apply", "--panel", "panel1"], false);
    assert_eq!(t.json(CORE)["active"], true);
    assert!(t.file(DESKTOP).exists());
    assert!(!t.file(RC).exists());
    assert!(t.contents(WM).contains("xfwm4"));
    t.core(&["--apply", "--panel", "panel2"], false);
    assert_eq!(t.json(CORE)["panel"], "panel1");
    fs::rename(t.bin.join("held"), t.bin.join("doroshell-config-input")).unwrap();
    t.core(&["--recover"], true);
    let rec = t.get(CORE);
    t.core(&["--apply"], true);
    assert_eq!(t.get(CORE), rec);
    assert_eq!(t.get(PREF), present(original, 0o600));
    assert!(t.file(UPDATE).is_symlink());
    let dest = t.get(INPUT);
    let old = t
        .contents(INPUT)
        .replace("/doroshell-config-input", "/lxqt-config-input");
    t.put(INPUT, old.as_bytes(), 0o644);
    let mut j = t.json(&format!("{D}/input.json"));
    j["files"][INPUT]["after"] = t.get(INPUT);
    t.put(
        &format!("{D}/input.json"),
        &serde_json::to_vec(&j).unwrap(),
        0o600,
    );
    let desktop = t.get(DESKTOP);
    atomic(
        &t.bin.join("doroshell-display"),
        b"replacement binary",
        0o755,
    )
    .unwrap();
    t.core(&["--refresh"], true);
    assert_ne!(t.get(DESKTOP), desktop);
    assert_eq!(t.get(INPUT), dest);
    let saved = t.get(MENU);
    t.put(MENU, b"# edited", 0o600);
    t.core(&["--remove"], false);
    assert_eq!(t.contents(MENU), "# edited");
    write(&t.file(MENU), &saved).unwrap();
    t.core(&["--recover"], true);
    assert!(!t.file(CORE).exists() && !t.file(UPDATE).is_symlink() && !t.file(WM).exists());
    assert_eq!(t.get(PREF), present(original, 0o600));
}
fn partial_and_dependencies() {
    let t = Install::new();
    let orig = b"[Alt%2BF1.1]\nExec=personal-menu\nEnabled=true\n";
    t.put(KEY, orig, 0o640);
    t.core(&["--apply", "--modules", "screenshots"], true);
    let j = t.get(CORE);
    assert!(
        t.file(SHOT).exists()
            && !t.file(MENU).exists()
            && !t.file(WM).exists()
            && !t.file(UPDATE).is_symlink()
    );
    assert!(
        t.contents(KEY).contains("personal-menu")
            && t.contents(KEY).contains("DoroShell screenshot")
    );
    t.core(&["--apply"], true);
    assert_eq!(j, t.get(CORE));
    t.core(&["--refresh", "--modules", "menu"], true);
    assert!(t.file(MENU).exists());
    let wm = t.file(WM);
    fs::create_dir(&wm).unwrap();
    t.core(&["--refresh", "--modules", "snapping"], false);
    assert_eq!(t.json(CORE)["phase"], "extend");
    t.core(&["--refresh", "--modules", "cursor"], false);
    fs::remove_dir(wm).unwrap();
    t.core(&["--refresh", "--modules", "snapping"], true);
    t.core(&["--apply", "--modules", "theme", "maintenance"], true);
    assert!(t.file(UPDATE).is_symlink());
    t.core(&["--remove"], true);
    assert_eq!(t.get(KEY), present(orig, 0o640));
    assert!(!t.file(WM).exists() && !t.file(RC).exists());
    let t = Install::new();
    t.core(&["--apply", "--modules", "none"], true);
    assert_eq!(t.json(CORE)["steps"], json!([]));
    t.core(&["--apply", "--modules", "clipboard"], true);
    assert!(
        t.file(PANEL).exists()
            && t.file(MENU).exists()
            && !t.file(SHOT).exists()
            && !t.file(WM).exists()
    );
    t.core(&["--remove"], true);
    assert!(!t.file(PANEL).exists());
}
fn independent_and_v1() {
    let t = Install::new();
    t.put(RC, b"<personal/>", 0o640);
    t.call("doroshell-theme", &["--apply", "heretic"], true);
    t.core(&["--apply"], true);
    t.core(&["--remove"], true);
    assert_eq!(t.json(THEME)["selected"], "heretic");
    assert_eq!(t.get(RC), present(b"<personal/>", 0o640));
    let t = Install::new();
    t.call("doroshell-setup", &["--apply"], true);
    t.call("doroshell-setup", &["--session", "--apply"], true);
    let old = json!({"version":1,"next":10,"active":false,"panel":"","phase":"installed","owned":[false,false,false,true,false,false,true,false,false,false],"inputPrefsAbsent":true,"preset":"windows","seed":absent()});
    t.put(CORE, &serde_json::to_vec(&old).unwrap(), 0o600);
    t.core(&["--apply", "--modules", "screenshots"], true);
    assert!(!t.file(&format!("{D}/print-key.json")).exists());
    t.core(&["--remove", "--modules", "snapping"], false);
    t.core(&["--remove"], true);
    assert!(!t.file(KEY).exists() && !t.file(SHOT).exists() && !t.file(WM).exists());
}
fn subset_recovery() {
    let t = Install::new();
    t.core(
        &["--apply", "--modules", "menu", "clipboard", "screenshots"],
        true,
    );
    t.core(&["--remove", "--modules", "clipboard"], true);
    assert!(t.file(MENU).exists() && !t.file(PANEL).exists() && t.file(SHOT).exists());
    let saved = t.get(SHOT);
    t.put(SHOT, b"edited", 0o644);
    t.core(&["--remove", "--modules", "screenshots"], false);
    assert_eq!(t.json(CORE)["phase"], "subset");
    assert_eq!(t.contents(SHOT), "edited");
    t.core(&["--remove", "--modules", "menu"], false);
    write(&t.file(SHOT), &saved).unwrap();
    t.core(&["--recover"], true);
    assert!(t.file(MENU).exists() && !t.file(SHOT).exists());
    t.core(&["--remove"], true);
    let t = Install::new();
    t.core(&["--apply", "--modules", "snapping", "theme"], true);
    t.call("doroshell-theme", &["--apply", "heretic"], true);
    t.core(&["--remove", "--modules", "snapping"], true);
    assert_eq!(t.json(THEME)["selected"], "heretic");
    assert!(!t.file(WM).exists());
    t.core(&["--remove"], true);
    let t = Install::new();
    t.core(&["--apply"], true);
    t.core(&["--remove", "--modules", "theme"], true);
    assert!(t.file(WM).exists());
    assert!(!t.file(THEME).exists());
    t.core(&["--remove", "--modules", "snapping"], true);
    t.core(&["--remove", "--modules", "core"], true);
    assert_eq!(t.json(CORE)["steps"], json!([]));
    t.core(&["--remove"], true);
    assert_eq!(t.get(CORE), absent());
}
fn malformed_and_existing() {
    let t = Install::new();
    t.core(&["--apply", "--modules", "menu"], true);
    let mut j = t.json(CORE);
    j["steps"] = json!(["menu-entries", "snap"]);
    t.put(CORE, &serde_json::to_vec(&j).unwrap(), 0o600);
    let menu = t.get(MENU);
    t.core(&["--remove"], false);
    assert_eq!(t.get(MENU), menu);
    let t = Install::new();
    fs::create_dir_all(t.file(".local/bin")).unwrap();
    symlink("/bin/true", t.file(UPDATE)).unwrap();
    t.core(&["--apply", "--modules", "maintenance"], false);
    assert_eq!(t.get(CORE), absent());
    assert_eq!(
        fs::read_link(t.file(UPDATE)).unwrap(),
        Path::new("/bin/true")
    );
}
fn openbox_theme_receipt_is_refused() {
    let t = Install::new();
    t.core(&["--apply", "--modules", "theme"], true);
    let old = json!({"backup":{(RC):{}},"selected":"heretic"});
    t.put(THEME, &serde_json::to_vec(&old).unwrap(), 0o600);
    t.put("theme-probe", b"", 0o600);
    t.core(&["--refresh"], false);
    assert_eq!(t.json(THEME), old);
    assert!(t.contents("theme-probe").is_empty());
    // A theme DoroShell does not own is left alone.
    let t = Install::new();
    t.put(THEME, &serde_json::to_vec(&old).unwrap(), 0o600);
    t.core(&["--apply", "--modules", "theme"], true);
    t.put("theme-probe", b"", 0o600);
    t.core(&["--refresh"], true);
    assert!(t.contents("theme-probe").is_empty());
    assert_eq!(t.json(THEME), old);
}
/// Receipts written before Xfwm4 list a placeholder "openbox-default" step.
fn retired_openbox_step() {
    let with_placeholder = |t: &Install, owned: bool| {
        let mut j = t.json(CORE);
        j["steps"]
            .as_array_mut()
            .unwrap()
            .insert(0, json!("openbox-default"));
        j["owned"].as_array_mut().unwrap().insert(0, json!(owned));
        j["next"] = json!(j["next"].as_u64().unwrap() + 1);
        j["seed"] = if owned {
            present(b"<rc2/>", 0o600)
        } else {
            absent()
        };
        t.put(CORE, &serde_json::to_vec(&j).unwrap(), 0o600);
        t.get(CORE)
    };
    let t = Install::new();
    t.put(RC, b"<personal/>", 0o640);
    t.core(&["--apply"], true);
    let saved = with_placeholder(&t, false);
    t.core(&["--refresh"], true);
    t.core(&["--apply"], true);
    assert_eq!(t.get(CORE), saved);
    t.core(&["--remove", "--modules", "snapping"], true);
    let j = t.json(CORE);
    assert!(j.get("seed").is_none() && !j["steps"].to_string().contains("openbox"));
    with_placeholder(&t, false);
    t.core(&["--remove"], true);
    assert_eq!(t.get(CORE), absent());
    // Interrupted while the placeholder was the active step.
    let t = Install::new();
    t.core(&["--apply"], true);
    let mut j = t.json(CORE);
    t.core(&["--remove"], true);
    j["steps"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!("openbox-default"));
    j["owned"].as_array_mut().unwrap().insert(0, json!(false));
    j["seed"] = absent();
    j["next"] = json!(0);
    j["active"] = json!(true);
    j["phase"] = json!("install");
    t.put(CORE, &serde_json::to_vec(&j).unwrap(), 0o600);
    t.core(&["--recover"], true);
    assert_eq!(t.json(CORE)["phase"], "installed");
    assert!(t.file(UPDATE).is_symlink() && t.file(WM).exists());
    t.core(&["--remove"], true);
    assert_eq!(t.get(RC), absent());
    // DoroShell 0.3.0-rc.2 owned rc.xml itself: refuse without touching anything.
    let t = Install::new();
    t.core(&["--apply"], true);
    t.put(RC, b"<rc2/>", 0o600);
    let saved = with_placeholder(&t, true);
    for op in ["--refresh", "--apply", "--remove", "--recover"] {
        t.core(&[op], false);
        assert_eq!(t.get(CORE), saved);
        assert_eq!(t.get(RC), present(b"<rc2/>", 0o600));
    }
}
fn main() -> ExitCode {
    let exe = env::current_exe().unwrap();
    let name = exe.file_name().unwrap().to_str().unwrap();
    if name == "doroshell-setup" {
        return doroshell_setup::cli::run();
    }
    if name.starts_with("doroshell-") {
        return match fixture(name) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    for (label, case) in [
        (
            "complete install, retry, refresh and rollback",
            whole_install as fn(),
        ),
        ("partial install and extension", partial_and_dependencies),
        ("prior ownership and v1 journal", independent_and_v1),
        ("interrupted subset removal and layering", subset_recovery),
        ("tampering and aliases", malformed_and_existing),
        (
            "Openbox-era theme receipt",
            openbox_theme_receipt_is_refused,
        ),
        ("retired Openbox step", retired_openbox_step),
    ] {
        case();
        println!("PASS {label}");
    }
    ExitCode::SUCCESS
}
