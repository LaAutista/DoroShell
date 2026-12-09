// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::files::{absent, atomic, bytes, read, read_limit, write, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
const RC: &str = ".local/state/doroshell";
const MENU: &str = ".local/state/lxqt-comfort/menu-install.json";
const RECORD: &str = ".local/state/doroshell-native/migration.json";
const WM: &str = ".local/state/doroshell-native/wm.json";
const PREFS: &str = ".config/doroshell/input-preferences.json";
const WATCH: &str = ".config/autostart/doroshell-input.desktop";
const SNAP: &str = ".local/bin/doroshell-snap";
const START: &str = ".local/bin/lxqt-comfort-menu";
const NETWORK: &str = ".local/share/applications/doroshell-network.desktop";
const SETTINGS: &str = ".local/bin/doroshell-settings";
const INPUT_DESKTOP: &str = ".local/share/applications/lxqt-config-input.desktop";
const AUTO: &str = ".config/autostart/lxqt-desktop.desktop";
const WALL: &str = ".local/bin/doroshell-wallpaper-desktop";
const CONFIG: &str = ".config/doroshell/panel.conf";
struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    bin: PathBuf,
    original: BTreeMap<String, Value>,
}
fn hash(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
impl Fixture {
    fn menu() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("rc2 home café");
        let bin = tmp.path().join("first bundle");
        fs::create_dir_all(&bin)?;
        fs::copy(
            env!("CARGO_BIN_EXE_doroshell-migrate"),
            bin.join("doroshell-migrate"),
        )?;
        // Keep ordinary cargo test independent of optimized artifacts. Route execution is exercised by its own CLI test.
        for exe in [
            "doroshell-route",
            "doroshell-start",
            "doroshell-settings",
            "doroshell-network",
            "lxqt-panel",
            "doroshell-screenshot",
            "doroshell-clipboard",
            "doroshell-input-preferences",
            "lxqt-config-input",
            "doroshell-desktop",
            "doroshell-wallpaper",
            "pcmanfm-qt",
            "doroshell-video-worker",
            "doroshell-display",
            "doroshell-maintenance",
        ] {
            fs::copy("/usr/bin/true", bin.join(exe))?;
        }
        let mut f = Self {
            _tmp: tmp,
            home,
            bin,
            original: BTreeMap::new(),
        };
        let mut record = json!({});
        for (key, text, mode) in [
            (START, "old menu", 0o755),
            (SETTINGS, "old settings", 0o755),
            (
                NETWORK,
                "[Desktop Entry]\nName=Network\nExec=/usr/bin/python chooser.py\n",
                0o644,
            ),
        ] {
            f.put(key, text, mode)?;
            record[key] = json!({"installed":hash(text.as_bytes()),"installed_mode":mode});
        }
        f.put(MENU, &record.to_string(), 0o600)?;
        Ok(f)
    }
    fn put(&mut self, key: &str, text: &str, mode: u32) -> Result<()> {
        let target = self.home.join(key);
        atomic(&target, text.as_bytes(), mode)?;
        self.original.insert(key.into(), read(&target)?);
        Ok(())
    }
    fn module(&mut self, module: &str, entries: &[(&str, &str, u32)]) -> Result<()> {
        let mut edits = Vec::new();
        let mut backup = json!({});
        for &(name, text, mode) in entries {
            self.put(name, text, mode)?;
            edits.push(json!({"file":name,"kind":"file","after":self.original[name]["data"]}));
            backup[name] = json!({"mode":mode});
        }
        self.put(
            &format!("{RC}/{module}.json"),
            &json!({"edits":edits,"backup":backup}).to_string(),
            0o600,
        )
    }
    fn full() -> Result<Self> {
        let mut f = Self::menu()?;
        let panel = ".local/bin/doroshell-native-panel";
        f.put(panel, "old panel", 0o755)?;
        f.put(CONFIG, "[quicklaunch]\n; personal pins\n", 0o600)?;
        f.put(
            &format!("{RC}/native-panel.json"),
            &json!({(panel):{"after":hash(b"old panel")},(CONFIG):{"after":hash(b"old config")}})
                .to_string(),
            0o600,
        )?;
        f.module("snapping", &[(SNAP, "RC2 snap", 0o755)])?;
        f.module(
            "screenshots",
            &[(".local/bin/doroshell-screenshot", "screenshot", 0o755)],
        )?;
        f.module(
            "clipboard",
            &[(".local/bin/doroshell-clipboard", "clipboard", 0o755)],
        )?;
        f.module(
            "maintenance",
            &[
                (
                    ".local/bin/doroshell-update",
                    "['--channel', 'stable']",
                    0o755,
                ),
                (".local/bin/doroshell-remove", "remove", 0o755),
            ],
        )?;
        f.module(
            "input-settings",
            &[
                (".local/bin/doroshell-config-input", "input", 0o755),
                (
                    INPUT_DESKTOP,
                    "[Desktop Entry]\nExec=/usr/bin/python config-input\n",
                    0o644,
                ),
                (
                    ".config/autostart/doroshell-input-defaults.desktop",
                    "[Desktop Entry]\nExec=python settings.py\n",
                    0o600,
                ),
            ],
        )?;
        f.module(
            "wallpaper",
            &[
                (
                    WALL,
                    "subprocess.run(['systemctl', '--user', 'start', 'plasma-dolphin.service'])",
                    0o755,
                ),
                (".local/bin/doroshell-wallpaper", "controller", 0o755),
                (
                    AUTO,
                    "[Desktop Entry]\nExec=/fixture/wallpaper-desktop\nTryExec=/usr/bin/python\n",
                    0o600,
                ),
            ],
        )?;
        f.put(PREFS, r#"{"all_mice":false,"startup":"installed"}"#, 0o600)?;
        let legacy_watch=format!("[Desktop Entry]\nType=Application\nName=DoroShell input preferences\nExec=\"/usr/bin/python\" \"{}/.local/share/doroshell/toolkit/input_preferences.py\" --login\nOnlyShowIn=LXQt;\n",f.home.display());
        f.put(WATCH, &legacy_watch, 0o600)?;
        // Fake the scoped setup boundary to test ownership and recovery independently of the session helper implementation.
        let setup = r#"#!/bin/sh
[ "$1" = --scope ] && [ "$2" = wm ] && [ "$4" = --home ] || exit 2
file="$5/.local/state/doroshell-native/wm.json"
case "$3" in
  --plan|--recover) exit 0 ;;
  --apply) [ ! -f "$5/reject-wm" ] || exit 1
           mkdir -p "$(dirname "$file")" && echo "${6:-managed}" > "$file" ;;
  --undo) rm -f -- "$file" ;;
  *) exit 2 ;;
esac
"#;
        atomic(&f.bin.join("doroshell-setup"), setup.as_bytes(), 0o755)?;
        Ok(f)
    }
    fn run(&self, op: &str, ok: bool) -> Result<()> {
        let r = Command::new(self.bin.join("doroshell-migrate"))
            .arg("--home")
            .arg(&self.home)
            .arg(op)
            .env_remove("DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("WAYLAND_DISPLAY")
            .output()?;
        assert_eq!(
            r.status.success(),
            ok,
            "{op}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        Ok(())
    }
    fn raw(&self, key: &str) -> Result<Value> {
        read_limit(&self.home.join(key), 32 * 1024 * 1024)
    }
    fn journal(&self) -> Result<Value> {
        Ok(serde_json::from_slice(&bytes(&self.raw(RECORD)?)?)?)
    }
    fn save(&self, key: &str, v: &Value) -> Result<()> {
        atomic(&self.home.join(key), &serde_json::to_vec(v)?, 0o600)
    }
    fn argv(&self, key: &str) -> Result<Vec<String>> {
        let b = fs::read(self.home.join(key))?;
        let split = b.len() - 8;
        let n = usize::from_str_radix(std::str::from_utf8(&b[split..])?, 16)?;
        Ok(serde_json::from_slice(&b[split - n..split])?)
    }
    fn advance(&mut self) -> Result<()> {
        let next = self._tmp.path().join("second bundle");
        fs::create_dir(&next)?;
        for e in fs::read_dir(&self.bin)? {
            let e = e?;
            fs::copy(e.path(), next.join(e.file_name()))?;
        }
        self.bin = next;
        Ok(())
    }
}
#[test]
fn owned_routes_refresh_and_undo_without_mutating_rc2_or_user_data() -> Result<()> {
    let mut f = Fixture::full()?;
    f.run("--plan", true)?;
    for key in [RECORD, WM, ".local/state/doroshell/deployment.lock"] {
        assert!(!f.home.join(key).exists());
    }
    f.run("--refresh", false)?;
    atomic(&f.home.join(SETTINGS), b"personal", 0o755)?;
    f.run("--apply", false)?;
    assert_eq!(f.raw(START)?, f.original[START]);
    assert_eq!(f.raw(RECORD)?, absent());
    write(&f.home.join(SETTINGS), &f.original[SETTINGS])?;
    f.run("--apply", true)?;
    let first = f.raw(RECORD)?;
    fs::write(f.home.join("reject-wm"), "")?;
    f.run("--refresh", false)?;
    fs::remove_file(f.home.join("reject-wm"))?;
    f.run("--apply", true)?;
    assert_eq!(f.raw(RECORD)?, first);
    assert_eq!(f.argv(SNAP)?, ["/usr/bin/true"]);
    assert_eq!(
        &f.argv(".local/bin/doroshell-update")?[1..],
        ["update", "--channel", "stable"]
    );
    let desktop = f.argv(WALL)?;
    assert_eq!(desktop[1], "--dolphin-service");
    assert_eq!(desktop[2..], vec![hash(&fs::read("/usr/bin/true")?); 3]);
    assert!(!fs::read_to_string(f.home.join(AUTO))?.contains("TryExec="));
    assert!(fs::read_to_string(f.home.join(INPUT_DESKTOP))?
        .contains(".local/bin/doroshell-config-input\""));
    assert!(fs::read_to_string(f.home.join(WATCH))?
        .contains("first bundle/doroshell-input-preferences"));
    assert_eq!(f.raw(PREFS)?, f.original[PREFS]);
    assert_eq!(f.raw(CONFIG)?, f.original[CONFIG]);
    assert_eq!(f.journal()?["wm"], true);
    f.advance()?;
    f.run("--refresh", true)?;
    assert!(fs::read_to_string(f.home.join(NETWORK))?.contains("second bundle/doroshell-network"));
    f.run("--undo", true)?;
    for (key, expected) in &f.original {
        assert_eq!(&f.raw(key)?, expected, "{key}");
    }
    assert_eq!(f.raw(WM)?, absent());
    f.run("--apply", true)?;
    fs::remove_file(f.home.join(WATCH))?;
    f.save(PREFS, &json!({"startup":null,"all_mice":false}))?;
    f.run("--undo", true)?;
    assert_eq!(f.raw(WATCH)?, absent());
    assert_eq!(f.raw(START)?, f.original[START]);
    Ok(())
}
const UPDATE: &str = ".local/bin/doroshell-update";
const REMOVE: &str = ".local/bin/doroshell-remove";
const UPDATE_RECEIPT: &str = ".local/state/doroshell-native/migration-update.json";
const REMOVE_RECEIPT: &str = ".local/state/doroshell-native/migration-remove.json";

#[path = "support/maintenance_commands.rs"]
mod maintenance_commands;

#[test]
fn missing_commands_are_registered_on_migration_and_on_refresh_of_an_older_journal() -> Result<()> {
    let mut f = Fixture::menu()?;
    f.run("--plan", true)?;
    for name in [UPDATE, REMOVE, UPDATE_RECEIPT, REMOVE_RECEIPT] {
        assert_eq!(f.raw(name)?, absent());
    }
    f.run("--apply", true)?;
    let legacy_journal = f.raw(RECORD)?;
    for pass in 0..2 {
        for (name, command, receipt) in [
            (UPDATE, "update", UPDATE_RECEIPT),
            (REMOVE, "remove", REMOVE_RECEIPT),
        ] {
            assert_eq!(
                f.argv(name)?,
                [
                    f.bin.join("doroshell-maintenance").to_str().unwrap(),
                    command
                ]
            );
            assert_eq!(f.raw(name)?["mode"], 0o755);
            let r: Value = serde_json::from_slice(&bytes(&f.raw(receipt)?)?)?;
            assert_eq!(r["files"][name]["original"], absent());
            assert!(f.journal()?["files"].get(name).is_none());
        }
        if pass == 0 {
            f.run("--release-commands", true)?;
            for name in [UPDATE, REMOVE, UPDATE_RECEIPT, REMOVE_RECEIPT] {
                assert_eq!(f.raw(name)?, absent());
            }
            // This is exactly the pre-feature state: the original v1 receipt, no core receipt or commands.
            assert_eq!(f.raw(RECORD)?, legacy_journal);
            assert_eq!(f.raw(".local/state/doroshell-native/core.json")?, absent());
            f.advance()?;
            f.run("--refresh", true)?;
        }
    }
    let recorded = f.raw(UPDATE_RECEIPT)?;
    f.run("--apply", true)?;
    assert_eq!(f.raw(UPDATE_RECEIPT)?, recorded);
    f.run("--undo", true)?;
    for name in [RECORD, UPDATE, REMOVE, UPDATE_RECEIPT, REMOVE_RECEIPT] {
        assert_eq!(f.raw(name)?, absent());
    }
    for (key, original) in &f.original {
        assert_eq!(&f.raw(key)?, original);
    }
    Ok(())
}

#[test]
fn managed_appearance_on_an_already_migrated_home_is_staged_and_undone() -> Result<()> {
    let mut f = Fixture::menu()?;
    fs::copy("/usr/bin/true", f.bin.join("doroshell-setup"))?;
    f.run("--apply", true)?;
    let login = ".config/autostart/doroshell-appearance-upgrade.desktop";
    assert_eq!(f.raw(login)?, absent());
    f.save(
        ".local/state/doroshell/theme.json",
        &json!({"selected":"polar"}),
    )?;
    f.run("--refresh", true)?;
    let queued = f.raw(login)?;
    assert!(String::from_utf8(bytes(&queued)?)?.contains("--appearance-login"));
    f.run("--refresh", true)?;
    assert_eq!(f.raw(login)?, queued);
    f.advance()?;
    f.run("--refresh", true)?;
    assert!(String::from_utf8(bytes(&f.raw(login)?)?)?.contains(f.bin.to_str().unwrap()));
    f.run("--undo", true)?;
    assert_eq!(f.raw(login)?, absent());
    assert_eq!(
        f.raw(".local/state/doroshell-native/appearance-upgrade.json")?,
        absent()
    );
    Ok(())
}

#[test]
#[ignore = "set DOROSHELL_TEST_SETUP to the compiled setup binary"]
fn unchanged_migration_refreshes_the_real_pre_dpi_wm_launcher_and_recovers_its_receipt(
) -> Result<()> {
    use doroshell_setup::files::present;
    const LAUNCHER: &str = ".local/share/doroshell/xfwm-launch/doroshell-xfwm4";
    let f = Fixture::full()?;
    fs::copy(
        std::env::var_os("DOROSHELL_TEST_SETUP").unwrap(),
        f.bin.join("doroshell-setup"),
    )?;
    f.run("--apply", true)?;
    let migration = f.raw(RECORD)?;
    let expected = f.raw(LAUNCHER)?;
    assert!(String::from_utf8(bytes(&expected)?)?.contains("restore-dpi"));
    let old = present(b"#!/bin/sh\nexec xfwm4 --compositor=off\n", 0o755);
    let mut receipt: Value = serde_json::from_slice(&bytes(&f.raw(WM)?)?)?;
    receipt["files"][LAUNCHER]["after"] = old.clone();
    f.save(WM, &receipt)?;
    write(&f.home.join(LAUNCHER), &old)?;
    f.run("--refresh", true)?;
    assert_eq!(f.raw(LAUNCHER)?, expected);
    assert_eq!(f.raw(RECORD)?, migration);

    let mut interrupted: Value = serde_json::from_slice(&bytes(&f.raw(WM)?)?)?;
    interrupted["phase"] = json!("applying");
    f.save(WM, &interrupted)?;
    write(&f.home.join(LAUNCHER), &old)?;
    f.run("--recover", true)?;
    assert_eq!(f.raw(LAUNCHER)?, expected);
    f.run("--undo", true)?;
    assert_eq!(f.raw(LAUNCHER)?, absent());
    Ok(())
}

#[test]
fn personal_commands_are_never_claimed_and_an_edited_owned_command_stops_release() -> Result<()> {
    use std::os::unix::fs::symlink;
    let mut f = Fixture::menu()?;
    symlink("my-missing-updater", f.home.join(UPDATE))?;
    f.run("--apply", true)?;
    assert_eq!(f.raw(UPDATE_RECEIPT)?, absent());
    let owned = f.raw(REMOVE)?;
    atomic(&f.home.join(REMOVE), b"personal replacement", 0o750)?;
    for action in ["--refresh", "--undo", "--release-commands"] {
        f.run(action, false)?;
        assert_eq!(fs::read(f.home.join(REMOVE))?, b"personal replacement");
        assert!(f.home.join(REMOVE_RECEIPT).is_file());
    }
    write(&f.home.join(REMOVE), &owned)?;
    f.run("--undo", true)?;
    assert_eq!(
        fs::read_link(f.home.join(UPDATE))?,
        Path::new("my-missing-updater")
    );
    assert_eq!(f.raw(REMOVE)?, absent());
    fs::remove_file(f.home.join(UPDATE))?;
    f.put(REMOVE, "personal remove", 0o700)?;
    f.run("--apply", true)?;
    assert_eq!(f.raw(REMOVE_RECEIPT)?, absent());
    f.run("--undo", true)?;
    assert_eq!(f.raw(REMOVE)?, f.original[REMOVE]);
    assert_eq!(f.raw(UPDATE)?, absent());
    Ok(())
}

#[test]
fn an_incomplete_rc2_maintenance_receipt_is_never_reinterpreted_as_a_missing_command() -> Result<()>
{
    let mut f = Fixture::menu()?;
    f.module("maintenance", &[(UPDATE, "['--channel', 'stable']", 0o755)])?;
    f.run("--apply", false)?;
    assert_eq!(f.raw(UPDATE)?, f.original[UPDATE]);
    for key in [RECORD, REMOVE, UPDATE_RECEIPT, REMOVE_RECEIPT] {
        assert_eq!(f.raw(key)?, absent());
    }
    Ok(())
}

#[test]
fn interrupted_transactions_reject_conflicts_before_recovery() -> Result<()> {
    let f = Fixture::full()?;
    fs::write(f.home.join("reject-wm"), "failure")?;
    f.run("--apply", false)?;
    assert_eq!(f.journal()?["phase"], "applying");
    assert_eq!(f.raw(START)?, f.original[START]);
    fs::remove_file(f.home.join("reject-wm"))?;
    f.run("--recover", true)?;
    let installed = f.journal()?;
    let mut interrupted = installed.clone();
    interrupted["phase"] = json!("applying");
    f.save(RECORD, &interrupted)?;
    write(&f.home.join(START), &f.original[START])?;
    atomic(&f.home.join(SNAP), b"personal", 0o755)?;
    f.run("--recover", false)?;
    assert_eq!(f.raw(START)?, f.original[START]);
    write(&f.home.join(SNAP), &installed["files"][SNAP]["to"])?;
    f.run("--apply", false)?;
    f.run("--recover", true)?;
    assert_eq!(f.raw(START)?, installed["files"][START]["to"]);
    atomic(&f.home.join(SNAP), b"edit", 0o755)?;
    f.run("--undo", false)?;
    assert_eq!(f.raw(START)?, installed["files"][START]["to"]);
    write(&f.home.join(SNAP), &installed["files"][SNAP]["to"])?;
    f.run("--undo", true)?;
    assert_eq!(f.raw(RECORD)?, absent());
    Ok(())
}
#[test]
fn early_menu_and_retargeted_panel_upgrade_and_undo() -> Result<()> {
    let mut f = Fixture::full()?;
    let mut menu: Value = serde_json::from_slice(&bytes(&f.original[MENU])?)?;
    for key in [START, SETTINGS] {
        menu[key].as_object_mut().unwrap().remove("installed_mode");
    }
    menu.as_object_mut().unwrap().remove(NETWORK);
    f.save(MENU, &menu)?;
    // An orphaned personal entry must never be replaced by the new Wi-Fi launcher.
    f.run("--apply", false)?;
    fs::remove_file(f.home.join(NETWORK))?;
    let panel = ".local/bin/doroshell-native-panel";
    let key = format!("{RC}/native-panel.json");
    let mut manifest: Value = serde_json::from_slice(&bytes(&f.original[&key])?)?;
    let panel_script = |label: &str| {
        let bin = f
            .home
            .join(".local/share/doroshell")
            .join(label)
            .join("runtime/bin/lxqt-panel");
        let config = f.home.join(CONFIG);
        format!(
            "#!/usr/bin/python3\nimport os\nos.execv('{0}',['{0}', '--config', '{1}'])\n",
            bin.display(),
            config.display()
        )
    };
    let old = panel_script("panel-a");
    let selected = panel_script("panel-b");
    for build in ["panel-a", "panel-b"] {
        atomic(
            &f.home.join(format!(
                ".local/share/doroshell/{build}/runtime/bin/lxqt-panel"
            )),
            b"fixture",
            0o755,
        )?;
    }
    manifest[panel]["after"] = json!(hash(old.as_bytes()));
    f.save(&key, &manifest)?;
    atomic(
        &f.home.join(panel),
        selected
            .replace("import os", "import os\n# personal change")
            .as_bytes(),
        0o755,
    )?;
    f.run("--apply", false)?;
    assert_eq!(f.raw(RECORD)?, absent());
    atomic(&f.home.join(panel), selected.as_bytes(), 0o755)?;
    atomic(&f.home.join(START), &bytes(&f.original[START])?, 0o644)?;
    f.run("--plan", false)?;
    write(&f.home.join(START), &f.original[START])?;
    f.run("--apply", true)?;
    assert_eq!(f.raw(CONFIG)?, f.original[CONFIG]);
    assert_eq!(
        f.argv(panel)?[1..],
        ["--config", f.home.join(CONFIG).to_str().unwrap()]
    );
    assert!(fs::read_to_string(f.home.join(NETWORK))?.contains("first bundle/doroshell-network"));
    let network = f.raw(NETWORK)?;
    atomic(&f.home.join(NETWORK), b"personally edited", 0o644)?;
    f.run("--undo", false)?;
    write(&f.home.join(NETWORK), &network)?;
    fs::remove_dir_all(f.home.join(".local/share/doroshell/panel-a"))?;
    f.advance()?;
    f.run("--refresh", true)?;
    assert!(fs::read_to_string(f.home.join(NETWORK))?.contains("second bundle/doroshell-network"));
    f.run("--undo", true)?;
    assert_eq!(f.raw(NETWORK)?, absent());
    assert_eq!(fs::read(f.home.join(panel))?, selected.as_bytes());
    assert_eq!(f.raw(CONFIG)?, f.original[CONFIG]);
    Ok(())
}

#[test]
fn partial_installs_keep_scoped_settings_and_refuse_missing_evidence() -> Result<()> {
    let mut f = Fixture::menu()?;
    f.put(WM, "external", 0o600)?;
    f.run("--apply", true)?;
    assert!(f.journal()?.get("wm").is_none());
    f.run("--undo", true)?;
    assert_eq!(f.raw(WM)?, f.original[WM]);
    let pointer = format!("{RC}/deployment.json");
    f.save(&pointer,&json!({"status":"complete","format":1,"source":"a".repeat(64),"modules":["menu","snapping"],"transaction":"20261207T123456-abcd123456ef"}))?;
    f.run("--plan", false)?;
    assert_eq!(f.raw(RECORD)?, absent());
    assert_eq!(f.raw(START)?, f.original[START]);
    Ok(())
}
#[test]
fn rejects_pending_or_non_private_ownership_receipts() -> Result<()> {
    let f = Fixture::full()?;
    let key = format!("{RC}/native-panel.json");
    let mut rec: Value = serde_json::from_slice(&bytes(&f.original[&key])?)?;
    rec[CONFIG]["pending_after"] = json!("pending");
    f.save(&key, &rec)?;
    f.run("--apply", false)?;
    assert!(!Path::new(&f.home.join(RECORD)).exists());
    write(&f.home.join(&key), &f.original[&key])?;
    atomic(&f.home.join(MENU), &bytes(&f.original[MENU])?, 0o644)?;
    f.run("--plan", false)?;
    assert_eq!(f.raw(START)?, f.original[START]);
    Ok(())
}

const XML: &str = ".config/openbox/rc.xml";
fn workspace_fixture(f: &mut Fixture, record_firstdesk: bool) -> Result<Value> {
    use doroshell_setup::files::present;
    let old="<openbox_config><desktops><number>4</number><firstdesk>3</firstdesk></desktops><theme><name>mine</name></theme></openbox_config>";
    let original = present(old.as_bytes(), 0o640);
    f.put(
        XML,
        &old.replace("<number>4", "<number>1").replace(
            "<firstdesk>3",
            if record_firstdesk {
                "<firstdesk>1"
            } else {
                "<firstdesk>3"
            },
        ),
        0o640,
    )?;
    let mut edits = vec![json!({"file":XML,"kind":"desktop","before":"4","after":"1"})];
    if record_firstdesk {
        edits.push(json!({"file":XML,"kind":"firstdesk","before":"3","after":"1"}));
    }
    let record = json!({"edits":edits,"backup":{(XML):{"mode":0o640,"data":original["data"]}}});
    f.put(
        &format!("{RC}/single-desktop.json"),
        &record.to_string(),
        0o600,
    )?;
    Ok(record)
}
#[test]
fn python_workspace_ownership_is_checked_on_plan_apply_and_recovery() -> Result<()> {
    let mut f = Fixture::full()?;
    let legacy = format!("{RC}/single-desktop.json");
    let record = workspace_fixture(&mut f, true)?;
    let original = fs::read_to_string(f.home.join(XML))?;
    atomic(
        &f.home.join(XML),
        original.replace("<number>1", "<number>2").as_bytes(),
        0o640,
    )?;
    f.run("--plan", false)?;
    atomic(&f.home.join(XML), original.as_bytes(), 0o640)?;
    let mut bad = record.clone();
    bad["edits"][0]["before"] = json!("3");
    f.save(&legacy, &bad)?;
    f.run("--apply", false)?;
    assert_eq!(f.raw(RECORD)?, absent());
    write(&f.home.join(&legacy), &f.original[&legacy])?;
    let native = ".local/state/doroshell-native/modules/single-desktop.json";
    f.save(native, &json!({"other":true}))?;
    f.run("--plan", false)?;
    fs::remove_file(f.home.join(native))?;
    // A compatible RC2 installation can have the workspace choice without RC2 snapping.
    fs::remove_file(f.home.join(format!("{RC}/snapping.json")))?;
    f.run("--plan", true)?;
    f.run("--apply", true)?;
    assert_eq!(
        fs::read_to_string(f.home.join(WM))?.trim(),
        "--legacy-single-desktop"
    );
    let installed = f.journal()?;
    assert!(installed["workspaceEvidence"]
        .as_str()
        .is_some_and(|s| s.len() == 64));
    assert_eq!(f.raw(XML)?, f.original[XML]);
    assert_eq!(f.raw(&legacy)?, f.original[&legacy]);
    assert_eq!(f.raw(SNAP)?, f.original[SNAP]);
    let mut pending = installed;
    pending["phase"] = json!("applying");
    f.save(RECORD, &pending)?;
    write(&f.home.join(START), &f.original[START])?;
    atomic(
        &f.home.join(XML),
        original.replace("<firstdesk>1", "<firstdesk>2").as_bytes(),
        0o640,
    )?;
    f.run("--recover", false)?;
    assert_eq!(f.raw(START)?, f.original[START]);
    atomic(&f.home.join(XML), original.as_bytes(), 0o640)?;
    f.run("--recover", true)?;
    f.run("--undo", true)?;
    assert_eq!(f.raw(RECORD)?, absent());
    assert_eq!(f.raw(WM)?, absent());
    assert_eq!(f.raw(XML)?, f.original[XML]);
    assert_eq!(f.raw(&legacy)?, f.original[&legacy]);
    Ok(())
}
#[test]
fn old_count_only_receipt_preserves_unowned_firstdesk() -> Result<()> {
    let mut f = Fixture::full()?;
    workspace_fixture(&mut f, false)?;
    f.run("--apply", true)?;
    assert_eq!(f.raw(XML)?, f.original[XML]);
    f.run("--undo", true)?;
    Ok(())
}

#[test]
fn verified_wallpaper_migration_registers_display_restore_and_keeps_user_choices() -> Result<()> {
    const LOGIN: &str = ".config/autostart/doroshell-display-restore.desktop";
    const DISPLAY_JOURNAL: &str = ".local/state/doroshell-native/display-restore.json";
    const SAVED: &str = ".config/doroshell/display.json";
    let menu = Fixture::menu()?;
    menu.run("--apply", true)?;
    assert_eq!(menu.raw(LOGIN)?, absent());
    let mut f = Fixture::full()?;
    f.put(
        SAVED,
        "{\"vsync\":0,\"scale\":175,\"personal\":true}\n",
        0o640,
    )?;
    f.run("--apply", true)?;
    let entry = f.raw(LOGIN)?;
    let managed = f.raw(DISPLAY_JOURNAL)?;
    let s = String::from_utf8(bytes(&entry)?)?;
    assert!(s.contains(&format!(
        "Exec={} restore\n",
        doroshell_setup::files::desktop_quote(f.bin.join("doroshell-display").to_str().unwrap())?
    )));
    assert!(s.contains("OnlyShowIn=LXQt;"));
    assert_eq!(f.raw(SAVED)?, f.original[SAVED]);
    // An actual RC2-format migration journal has no display-login file in it.
    assert!(f.journal()?["files"].get(LOGIN).is_none());
    fs::remove_file(f.home.join(LOGIN))?;
    fs::remove_file(f.home.join(DISPLAY_JOURNAL))?;
    f.run("--refresh", true)?;
    assert_eq!(f.raw(LOGIN)?, entry);
    assert_eq!(f.raw(DISPLAY_JOURNAL)?, managed);
    atomic(
        &f.home.join(LOGIN),
        b"[Desktop Entry]\nExec=personal\n",
        0o640,
    )?;
    f.run("--refresh", false)?;
    f.run("--undo", false)?;
    assert_eq!(f.raw(SAVED)?, f.original[SAVED]);
    write(&f.home.join(LOGIN), &entry)?;
    f.run("--undo", true)?;
    assert_eq!(f.raw(LOGIN)?, absent());
    assert_eq!(f.raw(DISPLAY_JOURNAL)?, absent());
    assert_eq!(f.raw(SAVED)?, f.original[SAVED]);
    Ok(())
}
