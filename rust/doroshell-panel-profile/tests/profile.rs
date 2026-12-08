// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::files::{absent, atomic, bytes, present, read, write, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
};
const TOOL: &str = env!("CARGO_BIN_EXE_doroshell-panel-profile");
const PROFILE: &str = ".config/doroshell/panel.conf";
const AUTO: &str = ".config/autostart/lxqt-panel.desktop";
const RECORD: &str = ".local/state/doroshell-native/panel.json";
const STOCK:&str="[General]\npanels=panel1\n[panel1]\nplugins=fancymenu,quicklaunch,taskbar,extra,notifier,clock,edge\niconSize=32\n[taskbar]\ntype=taskbar\ncloseOnMiddleClick=true\n[notifier]\ntype=statusnotifier\nhideList=Bell\n[clock]\ntype=worldclock\ncustomFormat=HH:mm\n[edge]\ntype=showdesktop\n[extra]\n; My unrelated widget\nfont=personal\n";
const PRIOR: &[u8] = b"[Desktop Entry]\nType=Application\nExec=lxqt-panel\nX-Personal=value\n";
struct Home {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    system: PathBuf,
    binary: PathBuf,
    stock: String,
}
impl Home {
    fn new() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let home = tmp.path().join("test café % home");
        let system = tmp.path().join("defaults");
        let runtime = tmp.path().join("private runtime");
        let binary = runtime.join("bin/lxqt-panel");
        fs::create_dir_all(binary.parent().unwrap())?;
        fs::copy("/usr/bin/echo", &binary)?;
        atomic(
            &runtime.join("share/doroshell-panel/patches/0016-network-chooser.patch"),
            b"fixture",
            0o644,
        )?;
        let apps = home.join(".local/share/applications");
        for id in [
            "lxqt-comfort.desktop",
            "doroshell-network.desktop",
            "fixture.desktop",
        ] {
            atomic(&apps.join(id),b"[Desktop Entry]\nType=Application\nName=Fixture\nExec=/usr/bin/true\nStartupWMClass=Fixture\n",0o644)?;
        }
        let stock=format!("{STOCK}[quicklaunch]\ntype=quicklaunch\napps\\size=1\napps\\1\\desktop={}/fixture.desktop\n",apps.display());
        atomic(&system.join("lxqt/panel.conf"), stock.as_bytes(), 0o644)?;
        atomic(&home.join(AUTO), PRIOR, 0o640)?;
        Ok(Self {
            _tmp: tmp,
            home,
            system,
            binary,
            stock,
        })
    }
    fn run(&self, args: &[&str], ok: bool) -> Output {
        let mut c = Command::new(TOOL);
        c.args(args)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_DIRS", &self.system);
        for k in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "DBUS_SESSION_BUS_ADDRESS",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
        ] {
            c.env_remove(k);
        }
        if args.contains(&"--plan") || args.contains(&"--apply") {
            c.arg("--binary").arg(&self.binary);
        }
        let r = c.output().unwrap();
        assert_eq!(
            r.status.success(),
            ok,
            "{args:?}: {}",
            String::from_utf8_lossy(&r.stderr)
        );
        r
    }
    fn state(&self, key: &str) -> Result<Value> {
        read(&self.home.join(key))
    }
    fn contents(&self, key: &str) -> Result<String> {
        Ok(fs::read_to_string(self.home.join(key))?)
    }
    fn save(&self, key: &str, data: &str) -> Result<()> {
        atomic(&self.home.join(key), data.as_bytes(), 0o600)
    }
}
#[test]
fn effective_profile_retains_pins_tray_clock_and_custom_values() -> Result<()> {
    let f = Home::new()?;
    f.run(&["--plan"], true);
    for name in [PROFILE, RECORD, ".local/state/doroshell/native-panel.lock"] {
        assert_eq!(f.state(name)?, absent());
    }
    f.run(&["--apply"], true);
    let first = f.contents(PROFILE)?;
    assert!(first.contains(
        "plugins=doroshellStart, doroshellTasks, extra, notifier, doroshellLegacyTray, clock, edge"
    ));
    for expected in [
        "iconSize=32",
        "closeOnMiddleClick=true",
        "doroshellPinned=",
        "hideList=Bell",
        "doroshellCollapseNew=false",
        "doroshellPopup=true",
        "doroshellNetworkButton=true",
        "doroshellTwoLine=true",
        "customFormat=HH:mm",
        "; My unrelated widget\nfont=personal",
    ] {
        assert!(first.contains(expected), "{expected}");
    }
    let receipt = f.contents(RECORD)?;
    let launch = f.contents(AUTO)?;
    assert!(launch.contains("X-Personal=value"));
    let out = f.run(&["--launch"], true);
    assert_eq!(
        String::from_utf8(out.stdout)?.trim(),
        format!("--config {}", f.home.join(PROFILE).display())
    );
    f.run(&["--apply"], true);
    assert_eq!(f.contents(RECORD)?, receipt);
    assert_eq!(f.contents(PROFILE)?, first);
    let edit = first + "\n; user moved a pin\n";
    f.save(PROFILE, &edit)?;
    f.run(&["--apply"], true);
    f.run(&["--undo"], false);
    assert_eq!(f.contents(AUTO)?, launch);
    f.run(&["--undo", "--keep-panel-edits"], true);
    assert_eq!(f.state(AUTO)?, present(PRIOR, 0o640));
    assert_eq!(f.state(PROFILE)?, absent());
    let mut copies = fs::read_dir(f.home.join(".local/state/doroshell-native"))?
        .collect::<std::io::Result<Vec<_>>>()?;
    copies.retain(|c| c.file_name().to_string_lossy().starts_with("panel-edited-"));
    assert_eq!(copies.len(), 1);
    assert_eq!(read(&copies[0].path())?, present(edit.as_bytes(), 0o600));
    Ok(())
}
#[test]
fn interrupted_apply_and_undo_reconcile_only_recorded_states() -> Result<()> {
    let f = Home::new()?;
    f.run(&["--apply"], true);
    let installed: Value = serde_json::from_str(&f.contents(RECORD)?)?;
    for phase in ["applying", "undoing"] {
        for mask in 0..4 {
            let mut pending = installed.clone();
            pending["phase"] = json!(phase);
            f.save(RECORD, &serde_json::to_string(&pending)?)?;
            for (i, key) in [PROFILE, AUTO].into_iter().enumerate() {
                write(
                    &f.home.join(key),
                    &pending["files"][key][if mask & (1 << i) == 0 {
                        "original"
                    } else {
                        "after"
                    }],
                )?;
            }
            f.run(&["--apply"], false);
            f.run(&["--recover"], true);
            for key in [PROFILE, AUTO] {
                assert_eq!(
                    f.state(key)?,
                    installed["files"][key][if phase == "applying" {
                        "after"
                    } else {
                        "original"
                    }]
                );
            }
            if phase == "undoing" {
                assert_eq!(f.state(RECORD)?, absent());
            }
        }
    }
    let mut bad = installed;
    bad["phase"] = json!("applying");
    f.save(RECORD, &serde_json::to_string(&bad)?)?;
    f.save(AUTO, "personal change")?;
    f.run(&["--recover"], false);
    assert_eq!(f.state(PROFILE)?, absent());
    Ok(())
}
#[test]
fn multi_panel_bridge_and_user_overrides_remain_scoped() -> Result<()> {
    let f = Home::new()?;
    let user = ".config/lxqt/panel.conf";
    f.save(
        user,
        "[taskbar]\ncloseOnMiddleClick=false\n[custom]\n; private\nvalue=intact\n",
    )?;
    f.run(&["--apply"], true);
    assert!(f.contents(PROFILE)?.contains("closeOnMiddleClick=false"));
    f.run(&["--undo"], true);
    let other="[panel1]\n; Preserve this whole panel\nplugins=systemtray\nposition=Top\n[systemtray]\ntype=tray\n";
    let multi = f
        .stock
        .replace("panels=panel1", "panels=panel2,panel1")
        .replace("[panel1]", "[panel2]")
        + other;
    f.save(user, &multi)?;
    f.run(&["--apply"], false);
    f.run(&["--apply", "--panel", "panel3"], false);
    f.run(&["--apply", "--panel", "panel2"], true);
    let cfg = f.contents(PROFILE)?;
    assert!(cfg.contains(other));
    assert!(!cfg.contains("doroshellLegacyTray"));
    f.run(&["--apply", "--panel", "panel1"], false);
    f.run(&["--undo"], true);
    assert_eq!(f.contents(user)?, multi);
    let custom = f
        .stock
        .replace(r"apps\size=1", "apps\\size=1\napps\\1\\command=personal");
    f.save(user, &custom)?;
    f.run(&["--apply"], true);
    assert!(f
        .contents(PROFILE)?
        .contains("plugins=doroshellStart, quicklaunch,"));
    f.run(&["--undo"], true);
    Ok(())
}
#[test]
fn rejects_foreign_ownership_symlinks_and_ambiguous_sections() -> Result<()> {
    let f = Home::new()?;
    let user = ".config/lxqt/panel.conf";
    for invalid in [
        f.stock.replace("taskbar,extra", "taskbar,extra,extra"),
        f.stock.replace("type=taskbar", "type=dockbarx"),
        format!("{}[extra]\nfoo=bar\n", f.stock),
    ] {
        f.save(user, &invalid)?;
        f.run(&["--apply"], false);
        assert_eq!(f.state(RECORD)?, absent());
        assert_eq!(f.state(AUTO)?, present(PRIOR, 0o640));
    }
    f.save(user, &f.stock)?;
    let old = ".local/state/doroshell/native-panel.json";
    f.save(old, "owned")?;
    f.run(&["--apply"], false);
    f.run(&["--undo"], false);
    fs::remove_file(f.home.join(old))?;
    let link = f.home.join(PROFILE);
    fs::create_dir_all(link.parent().unwrap())?;
    std::os::unix::fs::symlink(f.home.join(user), &link)?;
    f.run(&["--apply"], false);
    assert!(link.is_symlink());
    assert_eq!(bytes(&f.state(user)?)?, f.stock.as_bytes());
    Ok(())
}
