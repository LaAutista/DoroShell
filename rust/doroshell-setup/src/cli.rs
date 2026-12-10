// SPDX-License-Identifier: GPL-2.0-or-later
use crate::config;
#[allow(dead_code)]
#[path = "../../doroshell-check/src/packages.rs"]
mod packages;
use crate::files::*;
use config::*;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const STATE: &str = ".local/state/doroshell-native";
pub(crate) fn receipt(home: &Path, scope: &str) -> Result<PathBuf> {
    path(home, &format!("{STATE}/{scope}.json"))
}
pub(crate) fn save(file: &Path, journal: &Value) -> Result<()> {
    atomic(file, &serde_json::to_vec_pretty(journal)?, 0o600)
}
fn keys(j: &Value) -> Result<BTreeSet<String>> {
    Ok(j["files"]
        .as_object()
        .ok_or("Invalid launcher journal inventory")?
        .keys()
        .cloned()
        .collect())
}
fn validate_files(j: &Value) -> Result<()> {
    if j["version"] != 1
        || !matches!(
            j["phase"].as_str(),
            Some("installed" | "applying" | "undoing")
        )
    {
        return Err("Invalid launcher journal".into());
    }
    for row in j["files"]
        .as_object()
        .ok_or("Missing launcher inventory")?
        .values()
    {
        if row.as_object().map(|v| v.len()) != Some(3) {
            return Err("Invalid launcher backup".into());
        }
        for name in ["original", "previous", "after"] {
            validate(&row[name])?;
        }
    }
    Ok(())
}
// A 0.3.0-rc.2 receipt owns Openbox files. Converting it to Rust already put
// them back and archived the old receipt for a downgrade that no longer exists.
fn retire_openbox(j: &mut Value) -> Result<()> {
    let converted = j
        .as_object_mut()
        .ok_or("Invalid launcher journal")?
        .remove("legacy")
        .is_some();
    let files = j["files"]
        .as_object_mut()
        .ok_or("Missing launcher inventory")?;
    for k in [OLD_RC, OLD_SNAP] {
        if let Some(row) = files.remove(k) {
            if !converted || row["after"] != row["original"] {
                return Err("This receipt belongs to DoroShell 0.3.0-rc.2 on Openbox, which this release no longer supports. Remove that installation with its own remover first.".into());
            }
        }
    }
    Ok(())
}
pub(crate) fn load(file: &Path, scope: &str) -> Result<(Value, Value)> {
    let disk = read_limit(file, 16 * 1024 * 1024)?;
    if disk == absent() {
        return Ok((disk, Value::Null));
    }
    if disk["mode"] != 0o600 {
        return Err("Unsafe native launcher receipt permissions".into());
    }
    let mut j: Value = serde_json::from_slice(&bytes(&disk)?)?;
    retire_openbox(&mut j)?;
    validate_files(&j)?;
    let mut expected: BTreeSet<_> = entries(scope)?.iter().map(Entry::key).collect();
    let inventory = keys(&j)?;
    // Receipts made before the per-home Xfwm4 executable selected bare xfwm4.
    if !inventory.contains(WM_LAUNCHER)
        && j["files"][SESSION]["after"].is_object()
        && session_used_bare_xfwm4(&j["files"][SESSION]["after"])?
    {
        expected.remove(WM_LAUNCHER);
    }
    if inventory != expected || j.as_object().map(|v| v.len()) != Some(3) {
        return Err("Invalid launcher journal inventory".into());
    }
    for (key, row) in j["files"].as_object().unwrap() {
        if key == crate::appearance_upgrade::ENTRY && row["original"] != absent() {
            return Err("A newly registered launcher must have been absent originally".into());
        }
        if row["after"] == absent() && scope != crate::appearance_upgrade::SCOPE {
            return Err("Missing target launcher".into());
        }
    }
    Ok((disk, j))
}
pub(crate) fn check(home: &Path, files: &Value) -> Result<()> {
    check_files(home, files, false)
}
fn release_ok(home: &Path, files: &Value) -> Result<()> {
    check_files(home, files, true)
}
fn check_files(home: &Path, files: &Value, releasing: bool) -> Result<()> {
    for (k, r) in files.as_object().ok_or("Missing launcher inventory")? {
        let current = read(&path(home, k)?)?;
        if let Err(error) = transition(k, &current, &r["after"], &r["after"], r) {
            // xfconfd flushes later. Undo is safe if the disk already holds
            // either receipt endpoint and the owning daemon confirms our values.
            if !releasing
                || k != crate::xfconf::FILE
                || current["mode"] != r["after"]["mode"]
                || transition(k, &current, &r["after"], &r["original"], r).is_err()
                || !crate::deferred::live_values_applied(home)?
            {
                return Err(error);
            }
        }
    }
    Ok(())
}
pub(crate) fn finish(home: &Path, file: &Path, j: &mut Value) -> Result<()> {
    let undo = j["phase"] == "undoing";
    let mut endpoints = BTreeMap::new();
    for (k, r) in j["files"].as_object().unwrap() {
        let (before, target) = if undo {
            (&r["after"], &r["original"])
        } else {
            (&r["previous"], &r["after"])
        };
        let f = path(home, k)?;
        transition(k, &read(&f)?, before, target, r)?;
        endpoints.insert(k.clone(), (f, before.clone(), target.clone()));
    }
    if undo {
        if let Some((_, before, target)) = endpoints.get(crate::xfconf::FILE) {
            crate::deferred::schedule(home, before, target)?;
        }
    }
    // Publish the executable before selecting it and clear the selection
    // before deleting it. A crash between these writes still leaves a WM.
    let mut changes: Vec<_> = endpoints.iter().collect();
    changes.sort_by_key(|(k, (_, _, target))| {
        if *k == WM_LAUNCHER {
            if target["exists"] == true {
                0
            } else {
                2
            }
        } else {
            1
        }
    });
    for (k, (f, before, target)) in changes {
        let _xml_lock = if k == crate::xfconf::FILE {
            Some(Lock::acquire(&path(home, &format!("{STATE}/xfwm4.lock"))?)?)
        } else {
            None
        };
        let current = read(f)?;
        let dest = transition(k, &current, before, target, &j["files"][k])?;
        if dest != current {
            if k == crate::appearance_upgrade::ENTRY && current == absent() && dest != absent() {
                create_new(f, &dest)?;
            } else {
                write(f, &dest)?;
            }
        }
    }
    for (k, (f, _, target)) in &endpoints {
        transition(k, &read(f)?, target, target, &j["files"][k])?;
    }
    if undo {
        return write(file, &absent());
    }
    j["phase"] = json!("installed");
    save(file, j)?;
    if j["files"].get(WM_LOGIN).is_some() {
        crate::deferred::forget_wm(home)?;
    }
    Ok(())
}
fn switch_files(home: &Path, bin: &Path, scope: &str, op: &str) -> Result<()> {
    if scope != "desktop" || !bin.join("../.doroshell-folder-defaults-v1").try_exists()? {
        return switch_launcher_files(home, bin, scope, op);
    }
    let folder = |mode: &str| -> Result<()> {
        let status = Command::new(bin.join("doroshell-modules"))
            .args(["file-manager", mode, "--claim", "desktop", "--home"])
            .arg(home)
            .env("HOME", home)
            .status()?;
        if !status.success() {
            return Err(format!("Could not {mode} the desktop folder preferences").into());
        }
        Ok(())
    };
    let (_, journal) = load(&receipt(home, scope)?, scope)?;
    let releasing = op == "undo" || op == "recover" && journal["phase"] == "undoing";
    let owned = path(home, &format!("{STATE}/modules/file-manager.json"))?.try_exists()?;
    if op == "apply" && !owned {
        folder("--plan")?;
    }
    if !journal.is_null() && owned && releasing {
        if journal["phase"] == "installed" {
            release_ok(home, &journal["files"])?;
        }
        folder("--recover")?;
        folder("--undo")?;
    }
    switch_launcher_files(home, bin, scope, op)?;
    match op {
        "plan" => folder("--plan"),
        "apply" | "recover" if !releasing && receipt(home, scope)?.try_exists()? => {
            if owned {
                folder("--recover")?;
            }
            folder("--apply")
        }
        _ => Ok(()),
    }
}
pub(crate) fn switch_launcher_files(home: &Path, bin: &Path, scope: &str, op: &str) -> Result<()> {
    let items = entries(scope)?;
    let file = receipt(home, scope)?;
    let (_, mut j) = load(&file, scope)?;
    if !j.is_null() && j["phase"] != "installed" {
        if op != "recover" {
            return Err("Native launcher transaction interrupted. Run --recover.".into());
        }
        return finish(home, &file, &mut j);
    }
    if op == "recover" {
        return Ok(());
    }
    if op == "undo" {
        if j.is_null() {
            return Ok(());
        }
        release_ok(home, &j["files"])?;
        j["phase"] = json!("undoing");
        save(&file, &j)?;
        return finish(home, &file, &mut j);
    }
    if !j.is_null() {
        check(home, &j["files"])?;
    }
    if matches!(scope, "session" | "snap") && j.is_null() {
        for other in ["session", "snap"] {
            if other != scope && !load(&receipt(home, other)?, other)?.1.is_null() {
                return Err(
                    format!("Window manager settings are already managed by {other}").into(),
                );
            }
        }
    }
    let mut rows = j["files"].as_object().cloned().unwrap_or_default();
    let mut changed = false;
    for entry in items {
        let k = entry.key();
        let current = read(&path(home, &k)?)?;
        let original = if j.is_null() && k == crate::xfconf::FILE {
            crate::deferred::baseline(home, &current)?
        } else {
            rows.get(&k).map_or(&current, |r| &r["original"]).clone()
        };
        let target = desired(entry, home, bin, &original)?;
        if !rows.contains_key(&k)
            && current != absent()
            && current != target
            && !custom_allowed(entry.name)
        {
            return Err(format!("Existing launcher is owned outside native setup: {k}").into());
        }
        // Preserve edits to other XFConf and LXQt session keys when re-applying.
        let previous = if matches!(entry.name, SESSION | crate::xfconf::FILE | KEYS) {
            rows.get(&k).map_or(&current, |r| &r["after"]).clone()
        } else {
            current.clone()
        };
        let row = json!({"original":original,"previous":previous,"after":target});
        let dest = transition(&k, &current, &previous, &target, &row)?;
        changed |= current != dest;
        println!("{} {k}", if current == dest { "Keep" } else { "Register" });
        rows.insert(k, row);
    }
    if op == "plan" || (!changed && !j.is_null()) {
        return Ok(());
    }
    let mut next = json!({"version":1,"phase":"applying","files":rows});
    save(&file, &next)?;
    finish(home, &file, &mut next)
}
fn switch(home: &Path, bin: &Path, scope: &str, op: &str) -> Result<()> {
    if matches!(scope, "snap" | "session")
        && (op == "apply"
            || (op == "recover" && {
                let (_, j) = load(&receipt(home, scope)?, scope)?;
                j["phase"] == "applying" && j["files"].get(WM_LOGIN).is_some()
            }))
    {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let paths = env::var_os("PATH").unwrap_or_default();
        for cmd in ["xfwm4", "xfconf-query"] {
            let exists = env::split_paths(&paths)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(cmd))
                .any(|p| {
                    p.is_file()
                        && CString::new(p.as_os_str().as_bytes())
                            .is_ok_and(|s| unsafe { libc::access(s.as_ptr(), libc::X_OK) } == 0)
                });
            if !exists {
                return Err(format!("Missing {cmd}. Run the current DoroShell one-click installer to install xfwm4 and xfconf, then retry.").into());
            }
        }
    }
    switch_files(home, bin, scope, op)
}
fn wm_login(home: &Path) -> Result<()> {
    // An xfconfd which predates installation may have flushed an older channel
    // at logout. Publish the two selected values to the new session's daemon.
    // Staging and undo preserve settings in the currently running session.
    let mut managed = false;
    for s in ["snap", "session"] {
        let (_, j) = load(&receipt(home, s)?, s)?;
        if j["phase"] == "installed" && j["files"].get(WM_LOGIN).is_some() {
            managed = true;
            break;
        }
    }
    if !managed {
        return Ok(());
    }
    if !crate::session_bus::peer_uses_home(home, "org.freedesktop.DBus")? {
        return Err("The window manager settings require this home's LXQt session bus".into());
    }
    for (i, &(key, ty, target)) in wm_props(false).iter().enumerate() {
        let out = Command::new("xfconf-query")
            .args(["-c", "xfwm4", "-p", key])
            .output()?;
        // The first read also activates XFConf when needed. Check its actual
        // home before sending a write, even when the bus itself is ours.
        if i == 0 && !crate::session_bus::peer_uses_home(home, "org.xfce.Xfconf")? {
            return Err("Refusing to change another home's XFConf settings".into());
        }
        if out.status.success() && std::str::from_utf8(&out.stdout)?.trim() == target {
            continue;
        }
        let mut cmd = Command::new("xfconf-query");
        cmd.args(["-c", "xfwm4", "-p", key]);
        if !out.status.success() {
            cmd.args(["-n", "-t", ty]);
        }
        if !cmd.args(["-s", target]).status()?.success() {
            return Err(format!("Could not save xfwm4 {key}").into());
        }
    }
    Ok(())
}
pub fn run() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["--packages"] {
        println!("Build and desktop prerequisites on Arch-based LXQt systems:\nsudo pacman -Syu --needed {}",packages::ALL.iter().map(|p|p.0).collect::<Vec<_>>().join(" "));
        return ExitCode::SUCCESS;
    }
    if args == ["--help"] || args == ["-h"] {
        println!("doroshell-setup [--home PATH] [--session|--desktop|--input|--scope NAME] [--plan|--apply|--recover|--undo]\n  --packages  list prerequisites");
        return ExitCode::SUCCESS;
    }
    let mut home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut scope = None;
    let mut op = None;
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        match a.as_str() {
            "--home" => {
                if let Some(h) = iter.next() {
                    home = PathBuf::from(h)
                } else {
                    return ExitCode::from(2);
                }
            }
            "--scope" if scope.is_none() => {
                if let Some(s) = iter.next() {
                    if !matches!(
                        s.as_str(),
                        "menu-entries"
                            | "clipboard-entry"
                            | "screenshot-entry"
                            | "recent"
                            | "snap"
                            | "start-key"
                            | "print-key"
                    ) {
                        return ExitCode::from(2);
                    }
                    scope = Some(s.as_str())
                } else {
                    return ExitCode::from(2);
                }
            }
            "--desktop" | "--input" | "--session" if scope.is_none() => scope = Some(&a[2..]),
            "--plan"
            | "--apply"
            | "--undo"
            | "--recover"
            | "--wm-login"
            | "--appearance-login"
            | "--release-appearance"
            | "--wm-restore-login"
                if op.is_none() =>
            {
                op = Some(&a[2..])
            }
            _ => return ExitCode::from(2),
        }
    }
    let op = op.unwrap_or("plan");
    let run = || -> Result<()> {
        home_ok(&home)?;
        let exe = env::current_exe()?;
        let bin = exe.parent().ok_or("Missing executable directory")?;
        if matches!(op, "appearance-login" | "release-appearance") {
            use crate::appearance_upgrade::{self, Action};
            if scope.is_some()
                || op == "appearance-login"
                    && env::var_os("HOME").as_deref() != Some(home.as_os_str())
            {
                return Err("Unexpected appearance login scope or home".into());
            }
            return appearance_upgrade::run(
                &home,
                bin,
                if op == "appearance-login" {
                    Action::Login
                } else {
                    Action::Release
                },
            );
        }
        if op == "wm-login" {
            if scope.is_some() || Some(home.as_os_str()) != env::var_os("HOME").as_deref() {
                return Err("Window manager login requires the current home".into());
            }
            return wm_login(&home);
        }
        let _lock = if op != "plan" {
            Some(QtLock::acquire(&path(
                &home,
                &format!("{STATE}/setup.lock"),
            )?)?)
        } else {
            None
        };
        if op == "wm-restore-login" {
            if scope.is_some() || Some(home.as_os_str()) != env::var_os("HOME").as_deref() {
                return Err("Window manager login requires the current home".into());
            }
            return crate::deferred::login(&home);
        }
        switch(&home, bin, scope.unwrap_or("launchers"), op)
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
