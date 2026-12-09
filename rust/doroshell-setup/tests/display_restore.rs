// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::files::{self, absent, atomic, desktop_quote, present, read, Result};
use serde_json::{json, Value};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;
const LOGIN: &str = ".config/autostart/doroshell-display-restore.desktop";
const DESKTOP: &str = ".config/autostart/lxqt-desktop.desktop";
const RECEIPT: &str = ".local/state/doroshell-native/desktop.json";
const PREFS: &str = ".config/doroshell/display.json";
const LXQT: &str = ".config/lxqt/session.conf";
const ORIGINAL_PREFS: &[u8] = b"{ \"vsync\":0, \"rates\":{}, \"scale\":200, \"personal\":true }\n";
const ORIGINAL_LXQT:&[u8]=b"[General]\nscreen_scale_factors=DP-0=2;\nwindow_manager=personal\n[Environment]\nQT_FONT_DPI=192\nWINIT_X11_SCALE_FACTOR=2\nGDK_SCALE=2\nGDK_DPI_SCALE=0.5\nGTK_CSD=0\n";
struct Fx {
    _tmp: TempDir,
    home: PathBuf,
    bin: PathBuf,
}
impl Fx {
    fn new() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("home");
        let bin = tmp.path().join("current, Café %=build").join("bin");
        fs::create_dir_all(&home)?;
        fs::create_dir_all(&bin)?;
        fs::hard_link(
            env!("CARGO_BIN_EXE_doroshell-setup"),
            bin.join("doroshell-setup"),
        )?;
        for n in [
            "doroshell-desktop",
            "pcmanfm-qt",
            "doroshell-video-worker",
            "doroshell-display",
            "doroshell-start",
            "doroshell-network",
            "doroshell-settings",
        ] {
            atomic(&bin.join(n), b"#!/bin/sh\nexit 0\n", 0o755)?;
        }
        atomic(&home.join(PREFS), ORIGINAL_PREFS, 0o640)?;
        atomic(&home.join(LXQT), ORIGINAL_LXQT, 0o640)?;
        Ok(Self {
            _tmp: tmp,
            home,
            bin,
        })
    }
    fn run(&self, bin: &str, args: &[&str], ok: bool) -> Result<()> {
        let out = Command::new(self.bin.join(bin))
            .args(args)
            .arg("--home")
            .arg(&self.home)
            .env_clear()
            .env("PATH", "/usr/bin")
            .env("LANG", "C.UTF-8")
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .output()?;
        assert_eq!(
            out.status.success(),
            ok,
            "{bin} {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }
    fn setup(&self, args: &[&str], ok: bool) -> Result<()> {
        self.run("doroshell-setup", args, ok)
    }
    fn prefs(&self) -> Result<()> {
        assert_eq!(
            read(&self.home.join(PREFS))?,
            present(ORIGINAL_PREFS, 0o640)
        );
        assert_eq!(read(&self.home.join(LXQT))?, present(ORIGINAL_LXQT, 0o640));
        Ok(())
    }
    fn journal(&self) -> Result<Value> {
        Ok(serde_json::from_slice(&fs::read(self.home.join(RECEIPT))?)?)
    }
    fn verify_entry(&self) -> Result<()> {
        let s = fs::read_to_string(self.home.join(LOGIN))?;
        let cmd = format!(
            "Exec=/usr/bin/nice -n 0 -- {} restore",
            desktop_quote(self.bin.join("doroshell-display").to_str().unwrap())?
        );
        assert_eq!(
            s.lines()
                .filter(|l| l.starts_with("Exec="))
                .collect::<Vec<_>>(),
            vec![cmd]
        );
        assert!(s.lines().any(|l| l == "OnlyShowIn=LXQt;"));
        Ok(())
    }
}
#[test]
fn fresh_native_desktop_registers_a_quoted_restore_and_preserves_saved_choices() -> Result<()> {
    let h = Fx::new()?;
    h.setup(&["--scope", "menu-entries", "--apply"], true)?;
    assert_eq!(read(&h.home.join(LOGIN))?, absent());
    h.setup(&["--desktop", "--plan"], true)?;
    assert_eq!(read(&h.home.join(LOGIN))?, absent());
    h.setup(&["--desktop", "--apply"], true)?;
    h.verify_entry()?;
    h.prefs()?;
    let j = h.journal()?;
    assert_eq!(j["files"].as_object().unwrap().len(), 2);
    assert!(j["files"].get(PREFS).is_none());
    h.setup(&["--desktop", "--apply"], true)?;
    assert_eq!(h.journal()?, j);
    h.setup(&["--restore-rc2-display"], true)?;
    assert_eq!(read(&h.home.join(LOGIN))?, absent());
    let old = h.journal()?;
    assert_eq!(
        old["files"].as_object().unwrap().keys().collect::<Vec<_>>(),
        vec![DESKTOP]
    );
    h.prefs()?;
    let old_raw = read(&h.home.join(RECEIPT))?;
    h.setup(&["--desktop", "--apply"], true)?;
    h.verify_entry()?;
    h.setup(&["--restore-rc2-display"], true)?;
    assert_eq!(read(&h.home.join(RECEIPT))?, old_raw);
    h.setup(&["--desktop", "--apply"], true)?;
    h.setup(&["--desktop", "--undo"], true)?;
    for n in [RECEIPT, LOGIN, DESKTOP] {
        assert_eq!(read(&h.home.join(n))?, absent());
    }
    h.prefs()
}
#[test]
fn owned_entry_conflict_refuses_the_whole_operation_and_preserves_user_files() -> Result<()> {
    let h = Fx::new()?;
    let personal = b"[Desktop Entry]\nName=Personal\nExec=/usr/bin/true\n";
    atomic(&h.home.join(LOGIN), personal, 0o640)?;
    h.setup(&["--desktop", "--apply"], false)?;
    assert_eq!(read(&h.home.join(RECEIPT))?, absent());
    assert_eq!(read(&h.home.join(DESKTOP))?, absent());
    assert_eq!(read(&h.home.join(LOGIN))?, present(personal, 0o640));
    fs::remove_file(h.home.join(LOGIN))?;
    h.setup(&["--desktop", "--apply"], true)?;
    let managed = read(&h.home.join(LOGIN))?;
    let desktop = read(&h.home.join(DESKTOP))?;
    let journal = read(&h.home.join(RECEIPT))?;
    atomic(&h.home.join(LOGIN), personal, 0o640)?;
    for args in [vec!["--desktop", "--undo"], vec!["--restore-rc2-display"]] {
        h.setup(&args, false)?;
        assert_eq!(read(&h.home.join(RECEIPT))?, journal);
        assert_eq!(read(&h.home.join(DESKTOP))?, desktop);
    }
    files::write(&h.home.join(LOGIN), &managed)?;
    h.setup(&["--desktop", "--undo"], true)?;
    // If the same launch command pre-existed, its bytes/mode are the original owner's.
    files::write(&h.home.join(LOGIN), &managed)?;
    h.setup(&["--desktop", "--apply"], true)?;
    h.setup(&["--desktop", "--undo"], true)?;
    assert_eq!(read(&h.home.join(LOGIN))?, managed);
    h.prefs()
}
#[test]
fn interrupted_native_conversion_and_downgrade_recover_from_either_file_state() -> Result<()> {
    let h = Fx::new()?;
    h.setup(&["--desktop", "--apply"], true)?;
    h.setup(&["--restore-rc2-display"], true)?;
    let rc2 = read(&h.home.join(RECEIPT))?;
    h.setup(&["--desktop", "--apply"], true)?;
    let installed = h.journal()?;
    assert_eq!(installed["legacy"], rc2);
    for (phase, subcommand) in [
        ("applying", "--recover"),
        ("restoring-rc2", "--restore-rc2-display"),
    ] {
        let mut j = installed.clone();
        j["phase"] = json!(phase);
        atomic(&h.home.join(RECEIPT), &serde_json::to_vec(&j)?, 0o600)?;
        files::write(&h.home.join(LOGIN), &absent())?;
        let args = if phase == "applying" {
            vec!["--desktop", subcommand]
        } else {
            vec![subcommand]
        };
        h.setup(&args, true)?;
        if phase == "applying" {
            h.verify_entry()?;
        } else {
            assert_eq!(read(&h.home.join(RECEIPT))?, rc2);
        }
    }
    h.prefs()
}

#[test]
#[ignore = "requires RC2 binaries plus the Rust core; uses only temporary homes"]
fn real_rc2_display_only_update_and_rollback() -> Result<()> {
    let old =
        PathBuf::from(env::var_os("DOROSHELL_TEST_RC2_BIN").ok_or("Set DOROSHELL_TEST_RC2_BIN")?);
    let new_core = PathBuf::from(
        env::var_os("DOROSHELL_TEST_RUST_CORE").ok_or("Set DOROSHELL_TEST_RUST_CORE")?,
    );
    let h = Fx::new()?;
    let swap = |src: &Path, dst: &str| -> Result<()> {
        let next = h.bin.join("swap");
        fs::copy(src, &next)?;
        fs::rename(next, h.bin.join(dst))?;
        Ok(())
    };
    swap(&old.join("doroshell-setup"), "doroshell-setup")?;
    swap(&old.join("doroshell-core"), "doroshell-core")?;
    h.run("doroshell-core", &["--apply", "--modules", "display"], true)?;
    let old_record = read(&h.home.join(RECEIPT))?;
    assert_eq!(read(&h.home.join(LOGIN))?, absent());
    swap(
        Path::new(env!("CARGO_BIN_EXE_doroshell-setup")),
        "doroshell-setup",
    )?;
    swap(&new_core, "doroshell-core")?;
    h.run("doroshell-core", &["--refresh"], true)?;
    h.verify_entry()?;
    h.setup(&["--restore-rc2-display"], true)?;
    assert_eq!(read(&h.home.join(RECEIPT))?, old_record);
    swap(&old.join("doroshell-setup"), "doroshell-setup")?;
    swap(&old.join("doroshell-core"), "doroshell-core")?;
    h.run("doroshell-core", &["--refresh"], true)?;
    h.run("doroshell-core", &["--remove"], true)?;
    for n in [RECEIPT, LOGIN, DESKTOP] {
        assert_eq!(read(&h.home.join(n))?, absent());
    }
    h.prefs()
}

#[test]
#[ignore = "requires Xvfb, gio and doroshell-display; uses a private X server, bus and simulated NVIDIA driver"]
fn gio_launch_reapplies_saved_vsync_in_private_x11() -> Result<()> {
    let h = Fx::new()?;
    let helper = env::var_os("DOROSHELL_TEST_DISPLAY").ok_or("Set DOROSHELL_TEST_DISPLAY")?;
    fs::copy(helper, h.bin.join("doroshell-display"))?;
    h.setup(&["--desktop", "--apply"], true)?;
    let xvfb = env::var_os("DOROSHELL_TEST_XVFB").unwrap_or_else(|| "Xvfb".into());
    let fake = h.bin.join("nvidia-settings");
    atomic(
        &fake,
        br#"#!/bin/sh
case "$*" in
  '-t -q [screen:0]/SyncToVBlank') cat "$HOME/driver";;
  '-a [screen:0]/SyncToVBlank=0') echo 0 > "$HOME/driver";;
  *) exit 1;;
esac
"#,
        0o755,
    )?;
    let run = h.home.join("run");
    fs::create_dir(&run)?;
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
    atomic(&h.home.join("driver"), b"1\n", 0o600)?;
    let envpath = env::join_paths([h.bin.as_path(), Path::new("/usr/bin")])?;
    let out=Command::new("dbus-run-session").args(["--","bash","-eu","-c",r#"
export LIBGL_ALWAYS_SOFTWARE=1 XAUTHORITY="$XDG_RUNTIME_DIR/xauth"
if [[ -f /usr/share/glvnd/egl_vendor.d/50_mesa.json ]]; then export __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json; fi
touch "$XAUTHORITY"; chmod 600 "$XAUTHORITY"
cookie=$(mcookie)
xauth -f "$XAUTHORITY" add :0 MIT-MAGIC-COOKIE-1 "$cookie"
exec 3< <("$XVFB" -auth "$XAUTHORITY" -displayfd 1 -noreset -screen 0 800x600x24 -nolisten tcp -extension GLX)
pid=$!
trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true' EXIT
read -r number <&3
export DISPLAY=":$number" XDG_CURRENT_DESKTOP=LXQt
xauth -f "$XAUTHORITY" add "$DISPLAY" MIT-MAGIC-COOKIE-1 "$cookie"
gio launch "$HOME/.config/autostart/doroshell-display-restore.desktop"
for i in {1..100}; do if [[ $(cat "$HOME/driver") == 0 ]]; then exit 0; fi; sleep .05; done
exit 1
"#]).env_clear().env("PATH",envpath).env("HOME",&h.home).env("XDG_CONFIG_HOME",h.home.join(".config"))
        .env("XDG_RUNTIME_DIR",run).env("XDG_SESSION_TYPE","x11").env("LANG","C.UTF-8").env("XVFB",xvfb).output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(h.home.join("driver"))?, b"0\n");
    h.prefs()
}

#[test]
#[ignore = "set DOROSHELL_TEST_MODULES to the compiled doroshell-modules"]
fn fresh_and_migrated_desktops_register_and_release_folder_defaults() -> Result<()> {
    for migrated in [false, true] {
        let h = Fx::new()?;
        let modules = env::var_os("DOROSHELL_TEST_MODULES").ok_or("Set DOROSHELL_TEST_MODULES")?;
        fs::copy(modules, h.bin.join("doroshell-modules"))?;
        let register = |verb: &str| -> Result<()> {
            if migrated {
                doroshell_setup::cli::migration_registration(
                    &h.home,
                    &h.bin,
                    "display-restore",
                    verb,
                )
            } else {
                h.setup(&["--desktop", &format!("--{verb}")], true)
            }
        };
        let mime = h.home.join(".config/mimeapps.list");
        let keys = h.home.join(".config/lxqt/globalkeyshortcuts.conf");
        let saved_keys = b"[Print.8]\nEnabled=true\nExec=screengrab, -f\n";
        atomic(&keys, saved_keys, 0o640)?;
        // Start with an existing desktop receipt on the migrated leg to test repair on update.
        if migrated {
            register("apply")?;
            assert!(!mime.exists());
        }
        fs::write(h.bin.join("../.doroshell-folder-defaults-v1"), b"1\n")?;
        register("plan")?;
        assert!(!mime.exists());
        register("apply")?;
        register("recover")?;
        register("apply")?;
        assert!(fs::read_to_string(&mime)?
            .contains("inode/directory=org.kde.dolphin.desktop;pcmanfm-qt.desktop;"));
        assert_eq!(
            fs::read_to_string(&keys)?.matches("[Meta%2BE.1]").count(),
            1
        );
        register("undo")?;
        assert!(!mime.exists());
        assert_eq!(read(&keys)?, present(saved_keys, 0o640));
    }
    Ok(())
}
