// SPDX-License-Identifier: GPL-2.0-or-later
// Run the real setup CLI in a private bundle so Cargo tests the subprocess
// boundary even before the production workspace has been staged.
use doroshell_setup::files::{self, Result};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::Path,
    process::{Command, ExitCode},
};

fn seed(home: &Path, name: &str, data: &str, mode: u32) -> Result<()> {
    files::atomic(&home.join(name), data.as_bytes(), mode)
}

fn exercise() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().join("legacy home");
    let bin = tmp.path().join("bin");
    fs::create_dir_all(&bin)?;
    fs::copy(
        env!("CARGO_BIN_EXE_doroshell-migrate"),
        bin.join("doroshell-migrate"),
    )?;
    fs::copy(env::current_exe()?, bin.join("doroshell-setup"))?;
    for tool in [
        "doroshell-route",
        "doroshell-start",
        "doroshell-settings",
        "doroshell-network",
        "doroshell-maintenance",
        "xfwm4",
        "xfconf-query",
    ] {
        fs::copy("/usr/bin/true", bin.join(tool))?;
    }
    let mut menu = json!({});
    for (k, v, m) in [
        (".local/bin/lxqt-comfort-menu", "Old menu", 0o755),
        (".local/bin/doroshell-settings", "Old settings", 0o755),
        (
            ".local/share/applications/doroshell-network.desktop",
            "[Desktop Entry]\nExec=rc2\n",
            0o644,
        ),
    ] {
        seed(&home, k, v, m)?;
        let hash: String = Sha256::digest(v.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        menu[k] = json!({"installed_mode":m,"installed":hash});
    }
    seed(
        &home,
        ".local/state/lxqt-comfort/menu-install.json",
        &menu.to_string(),
        0o600,
    )?;
    let rc = ".config/openbox/rc.xml";
    let legacy = ".local/state/doroshell/single-desktop.json";
    let rc_backup = "<openbox_config><desktops><number>4</number></desktops></openbox_config>";
    seed(&home, rc, &rc_backup.replace(">4<", ">1<"), 0o640)?;
    let snapshot = files::present(rc_backup.as_bytes(), 0o640);
    let receipt = json!({"backup":{(rc):{"data":snapshot["data"],"mode":0o640}},"edits":[{"kind":"desktop","file":rc,"before":"4","after":"1"}]});
    seed(&home, legacy, &receipt.to_string(), 0o600)?;
    let workspace = doroshell_setup::xfconf::FILE;
    let xf="<channel name=\"xfwm4\" version=\"1.0\"><property name=\"general\" type=\"empty\"><property name=\"workspace_count\" type=\"int\" value=\"6\"/><property name=\"frame_opacity\" type=\"int\" value=\"92\"/></property></channel>";
    seed(&home, workspace, xf, 0o640)?;
    let original = files::read(&home.join(rc))?;
    let legacy_receipt = files::read(&home.join(legacy))?;
    let run = |tool: &str, op: &str, success: bool| -> Result<()> {
        let out = Command::new(bin.join(tool))
            .args([op, "--home"])
            .arg(&home)
            .env("HOME", &home)
            .env(
                "PATH",
                env::join_paths([bin.as_path(), Path::new("/usr/bin")])?,
            )
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_DATA_HOME")
            .output()?;
        assert_eq!(
            out.status.success(),
            success,
            "{tool} {op}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    let count = || -> Result<String> {
        Ok(doroshell_setup::xfconf::property(
            &fs::read_to_string(home.join(workspace))?,
            "/general/workspace_count",
        )?
        .unwrap()
        .1)
    };
    run("doroshell-migrate", "--plan", true)?;
    assert_eq!(count()?, "6");
    run("doroshell-migrate", "--apply", true)?;
    assert_eq!(count()?, "1");
    run("doroshell-setup", "--restore-rc2-session", true)?;
    assert_eq!(fs::read_to_string(home.join(workspace))?, xf);
    // Recover from an interrupted downgrade, before an older bundle took over.
    run("doroshell-migrate", "--refresh", true)?;
    assert_eq!(count()?, "1");
    let active = fs::read_to_string(home.join(workspace))?;
    let journal = home.join(".local/state/doroshell-native/migration.json");
    let installed = fs::read(&journal)?;
    let changed = doroshell_setup::xfconf::with_property(
        &active,
        "/general/workspace_count",
        "int",
        Some("3"),
    )?;
    seed(&home, workspace, &changed, 0o640)?;
    run("doroshell-migrate", "--undo", false)?;
    assert_eq!(fs::read(&journal)?, installed);
    assert_eq!(count()?, "3");
    seed(
        &home,
        workspace,
        &active.replace("value=\"92\"", "value=\"87\""),
        0o640,
    )?;
    run("doroshell-migrate", "--undo", true)?;
    assert_eq!(count()?, "6");
    assert!(fs::read_to_string(home.join(workspace))?.contains("value=\"87\""));
    assert_eq!(files::read(&home.join(rc))?, original);
    assert_eq!(files::read(&home.join(legacy))?, legacy_receipt);
    assert!(!home.join(".local/state/doroshell-native/wm.json").exists());
    Ok(())
}

fn main() -> ExitCode {
    if env::current_exe().unwrap().file_name().unwrap() == "doroshell-setup" {
        return doroshell_setup::cli::run();
    }
    match exercise() {
        Ok(()) => {
            println!("Verified the Python workspace choice through both Rust CLIs");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
