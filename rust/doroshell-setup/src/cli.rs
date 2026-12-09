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
            Some("installed" | "applying" | "undoing" | "restoring-rc2")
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
fn legacy(j: &Value) -> Result<Value> {
    let archived = &j["legacy"];
    validate(archived)?;
    if archived["mode"] != 0o600 {
        return Err("Unsafe legacy receipt".into());
    }
    let old: Value = serde_json::from_slice(&bytes(archived)?)?;
    validate_files(&old)?;
    if old["phase"] != "installed" || old.as_object().map(|o| o.len()) != Some(3) {
        return Err("Invalid archived legacy receipt".into());
    }
    Ok(old)
}
pub(crate) fn is_legacy(j: &Value, scope: &str) -> Result<bool> {
    let old: BTreeSet<_> = old_names(scope).into_iter().collect();
    Ok(!old.is_empty() && old == keys(j)?)
}
pub(crate) fn load(file: &Path, scope: &str) -> Result<(Value, Value)> {
    let disk = read_limit(file, 16 * 1024 * 1024)?;
    if disk == absent() {
        return Ok((disk, Value::Null));
    }
    if disk["mode"] != 0o600 {
        return Err("Unsafe native launcher receipt permissions".into());
    }
    let j: Value = serde_json::from_slice(&bytes(&disk)?)?;
    validate_scope(scope, &j)?;
    Ok((disk, j))
}
pub(crate) fn validate_scope(scope: &str, j: &Value) -> Result<()> {
    validate_files(j)?;
    let mut expected: BTreeSet<_> = entries(scope)?.iter().map(Entry::key).collect();
    let old = is_legacy(&j, scope)?;
    if j.get("legacy").is_some() {
        if !is_legacy(&legacy(&j)?, scope)? {
            return Err("Unexpected legacy launcher inventory".into());
        }
        expected.extend(old_names(scope));
    }
    let inventory = keys(j)?;
    // Receipts made before the per-home Xfwm4 executable selected bare xfwm4.
    if !inventory.contains(WM_LAUNCHER)
        && j["files"][SESSION]["after"].is_object()
        && session_used_bare_xfwm4(&j["files"][SESSION]["after"])?
    {
        expected.remove(WM_LAUNCHER);
    }
    if (!old && inventory != expected)
        || (old && j.get("legacy").is_some())
        || (j.get("legacy_single_desktop").is_some()
            && (scope != "wm" || j["legacy_single_desktop"] != true))
        || j.as_object().map(|v| v.len())
            != Some(
                3 + usize::from(j.get("legacy").is_some())
                    + usize::from(j.get("legacy_single_desktop").is_some()),
            )
        || j["phase"] == "restoring-rc2" && j.get("legacy").is_none()
    {
        return Err("Invalid launcher journal inventory".into());
    }
    for (key, row) in j["files"].as_object().unwrap() {
        if matches!(
            key.as_str(),
            UPDATE_COMMAND | REMOVE_COMMAND | crate::appearance_upgrade::ENTRY
        ) && row["original"] != absent()
        {
            return Err("A newly registered launcher must have been absent originally".into());
        }
        if row["after"] == absent()
            && scope != crate::appearance_upgrade::SCOPE
            && !(j.get("legacy").is_some() && matches!(key.as_str(), OLD_RC | OLD_SNAP))
        {
            return Err("Missing target launcher".into());
        }
    }
    Ok(())
}
pub(crate) fn check(
    home: &Path,
    files: &Value,
    from: &str,
    to: &str,
    workspace: bool,
) -> Result<()> {
    check_files(home, files, from, to, workspace, false)
}
fn release_ok(home: &Path, files: &Value, workspace: bool) -> Result<()> {
    check_files(home, files, "after", "after", workspace, true)
}
fn check_files(
    home: &Path,
    files: &Value,
    from: &str,
    to: &str,
    workspace: bool,
    releasing: bool,
) -> Result<()> {
    for (k, r) in files.as_object().ok_or("Missing launcher inventory")? {
        let current = read(&path(home, k)?)?;
        if let Err(error) = transition(k, &current, &r[from], &r[to], workspace, r) {
            // xfconfd flushes later. Undo is safe if the disk already holds
            // either receipt endpoint and the owning daemon confirms our values.
            if !releasing
                || k != crate::xfconf::FILE
                || current["mode"] != r["after"]["mode"]
                || transition(k, &current, &r["after"], &r["original"], workspace, r).is_err()
                || !crate::deferred::live_values_applied(home, workspace)?
            {
                return Err(error);
            }
        }
    }
    Ok(())
}
pub(crate) fn finish(home: &Path, file: &Path, j: &mut Value) -> Result<()> {
    let phase = j["phase"].as_str().ok_or("Missing launcher phase")?;
    let workspace = j["legacy_single_desktop"] == true;
    let downgrade = phase == "restoring-rc2";
    let undo = phase == "undoing";
    let old = if downgrade { legacy(j)? } else { Value::Null };
    let mut endpoints = BTreeMap::new();
    for (k, r) in j["files"].as_object().unwrap() {
        let before = if undo || downgrade {
            &r["after"]
        } else {
            &r["previous"]
        };
        let target = if downgrade {
            old["files"].get(k).map_or(&r["original"], |s| &s["after"])
        } else if undo {
            &r["original"]
        } else {
            &r["after"]
        };
        let f = path(home, k)?;
        transition(k, &read(&f)?, before, target, workspace, r)?;
        endpoints.insert(k.clone(), (f, before.clone(), target.clone()));
    }
    if undo || downgrade {
        if let Some((_, before, target)) = endpoints.get(crate::xfconf::FILE) {
            crate::deferred::schedule(home, before, target, workspace)?;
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
        let dest = transition(k, &current, before, target, workspace, &j["files"][k])?;
        if dest != current {
            if matches!(
                k.as_str(),
                UPDATE_COMMAND | REMOVE_COMMAND | crate::appearance_upgrade::ENTRY
            ) && current == absent()
                && dest != absent()
            {
                create_new(f, &dest)?;
            } else {
                write(f, &dest)?;
            }
        }
    }
    for (k, (f, _, target)) in &endpoints {
        transition(k, &read(f)?, target, target, workspace, &j["files"][k])?;
    }
    if downgrade {
        return write(file, &j["legacy"]);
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
fn switch_files(
    home: &Path,
    bin: &Path,
    scope: &str,
    op: &str,
    claim_workspace: bool,
) -> Result<()> {
    if !matches!(scope, "desktop" | "display-restore")
        || !bin.join("../.doroshell-folder-defaults-v1").try_exists()?
    {
        return switch_launcher_files(home, bin, scope, op, claim_workspace);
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
    let releasing = matches!(op, "undo" | "restore-rc2")
        || op == "recover"
            && matches!(journal["phase"].as_str(), Some("undoing" | "restoring-rc2"));
    let owned = path(home, &format!("{STATE}/modules/file-manager.json"))?.try_exists()?;
    if op == "apply" && !owned {
        folder("--plan")?;
    }
    if !journal.is_null() && owned && releasing {
        if journal["phase"] == "installed" {
            release_ok(home, &journal["files"], false)?;
        }
        folder("--recover")?;
        folder("--undo")?;
    }
    switch_launcher_files(home, bin, scope, op, claim_workspace)?;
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
pub(crate) fn switch_launcher_files(
    home: &Path,
    bin: &Path,
    scope: &str,
    op: &str,
    claim_workspace: bool,
) -> Result<()> {
    let items = entries(scope)?;
    if matches!(op, "apply" | "plan")
        && ((scope == "desktop" && receipt(home, "display-restore")?.try_exists()?)
            || (scope == "display-restore"
                && load(&receipt(home, "desktop")?, "desktop")?.1["files"]
                    .get(DISPLAY_LOGIN)
                    .is_some()))
    {
        return Err(
            "The display login entry already belongs to the other desktop installation".into(),
        );
    }
    let file = receipt(home, scope)?;
    let (raw, mut j) = load(&file, scope)?;
    let previous_workspace = j["legacy_single_desktop"] == true;
    let workspace = previous_workspace || claim_workspace;
    let extending = claim_workspace && !previous_workspace && !j.is_null();
    if claim_workspace && path(home, &format!("{STATE}/modules/single-desktop.json"))?.is_file() {
        return Err("Workspace count already has a native owner".into());
    }
    if extending {
        let disk = read_limit(&receipt(home, "migration")?, 64 * 1024 * 1024)?;
        if disk == absent() || serde_json::from_slice::<Value>(&bytes(&disk)?)?["wm"] != true {
            return Err("An independent window manager scope already exists".into());
        }
    }
    if !j.is_null() && j["phase"] != "installed" {
        if op != "recover" && op != "restore-rc2" {
            return Err("Native launcher transaction interrupted. Run --recover.".into());
        }
        finish(home, &file, &mut j)?;
        if op == "recover" {
            return Ok(());
        }
        return switch_launcher_files(home, bin, scope, op, claim_workspace);
    }
    if op == "recover" {
        return Ok(());
    }
    if op == "restore-rc2" {
        if j.is_null() || is_legacy(&j, scope)? {
            return Ok(());
        }
        if scope == "desktop" && j.get("legacy").is_none() {
            // A desktop acquired after the predecessor was selected still
            // needs a one-file receipt for its original refresh and removal.
            let old =
                json!({"version":1,"phase":"installed","files":{DESKTOP:j["files"][DESKTOP]}});
            j["legacy"] = present(&serde_json::to_vec(&old)?, 0o600);
        }
        if j.get("legacy").is_some() {
            release_ok(home, &j["files"], workspace)?;
            j["phase"] = json!("restoring-rc2");
            save(&file, &j)?;
            return finish(home, &file, &mut j);
        }
        if matches!(scope, "snap" | "session") {
            release_ok(home, &j["files"], workspace)?;
            crate::reapply::prepare(home, scope, &raw)?;
            return switch_launcher_files(home, bin, scope, "undo", false);
        }
        // A freshly acquired Rust scope owns no legacy bindings to resurrect.
        // Standalone migrated installs own only their wm scope.
        if scope == "wm" {
            let disk = read_limit(&receipt(home, "migration")?, 64 * 1024 * 1024)?;
            if disk != absent() {
                let migration: Value = serde_json::from_slice(&bytes(&disk)?)?;
                if migration["wm"] == true {
                    return switch_launcher_files(home, bin, scope, "undo", false);
                }
            }
        }
        return Ok(());
    }
    if op == "undo" {
        if j.is_null() {
            return Ok(());
        }
        release_ok(home, &j["files"], workspace)?;
        j["phase"] = json!("undoing");
        save(&file, &j)?;
        return finish(home, &file, &mut j);
    }
    if !j.is_null() {
        check(home, &j["files"], "after", "after", previous_workspace)?;
    }
    let converting = !j.is_null() && is_legacy(&j, scope)?;
    if matches!(scope, "wm" | "session" | "snap") && (j.is_null() || converting) {
        for other in ["wm", "session", "snap"] {
            if other != scope && !load(&receipt(home, other)?, other)?.1.is_null() {
                return Err(
                    format!("Window manager settings are already managed by {other}").into(),
                );
            }
        }
    }
    let mut rows = j["files"].as_object().cloned().unwrap_or_default();
    let mut changed = converting || extending;
    if converting && scope != "desktop" {
        for k in [OLD_RC, OLD_SNAP] {
            let r = &mut rows[k];
            r["previous"] = r["after"].clone();
            r["after"] = r["original"].clone();
        }
    }
    for entry in items {
        let k = entry.key();
        let current = read(&path(home, &k)?)?;
        let acquiring = extending && k == crate::xfconf::FILE;
        let original = if j.is_null() && k == crate::xfconf::FILE {
            crate::deferred::baseline(home, &current)?
        } else if acquiring {
            let old = &rows[&k];
            transition(&k, &current, &old["after"], &old["original"], false, old)?
        } else {
            rows.get(&k).map_or(&current, |r| &r["original"]).clone()
        };
        let target = desired(entry, home, bin, &original, workspace)?;
        if !rows.contains_key(&k)
            && current != absent()
            && current != target
            && !custom_allowed(entry.name)
        {
            return Err(format!("Existing launcher is owned outside native setup: {k}").into());
        }
        // Preserve edits to other XFConf and LXQt session keys when re-applying.
        let previous = if acquiring {
            desired(entry, home, bin, &original, false)?
        } else if matches!(entry.name, SESSION | crate::xfconf::FILE | KEYS) {
            rows.get(&k).map_or(&current, |r| &r["after"]).clone()
        } else {
            current.clone()
        };
        let row = json!({"original":original,"previous":previous,"after":target});
        let dest = transition(&k, &current, &previous, &target, workspace, &row)?;
        changed |= current != dest;
        println!("{} {k}", if current == dest { "Keep" } else { "Register" });
        rows.insert(k, row);
    }
    if op == "plan" || (!changed && !j.is_null()) {
        return Ok(());
    }
    let mut next = json!({"version":1,"phase":"applying","files":rows});
    if workspace {
        next["legacy_single_desktop"] = json!(true);
    }
    if converting {
        next["legacy"] = raw;
    } else if let Some(old) = j.get("legacy") {
        next["legacy"] = old.clone();
    }
    save(&file, &next)?;
    finish(home, &file, &mut next)
}
/// Keep Rust additions outside the RC2 migration journal, which older helpers validate strictly.
pub fn migration_registration(home: &Path, bin: &Path, scope: &str, op: &str) -> Result<()> {
    if !matches!(
        scope,
        "display-restore" | "migration-update" | "migration-remove"
    ) {
        return Err("Unknown migration registration".into());
    }
    home_ok(home)?;
    let _lock = if matches!(op, "plan" | "check-undo") {
        None
    } else {
        Some(QtLock::acquire(&path(
            home,
            &format!("{STATE}/setup.lock"),
        )?)?)
    };
    if op == "check-undo" {
        let (_, j) = load(&receipt(home, scope)?, scope)?;
        if !j.is_null() {
            check(home, &j["files"], "after", "after", false)?;
        }
        return Ok(());
    }
    if !matches!(op, "plan" | "apply" | "undo" | "recover") {
        return Err("Unknown migration registration operation".into());
    }
    switch_files(home, bin, scope, op, false)
}

fn switch(home: &Path, bin: &Path, scope: &str, op: &str, claim_workspace: bool) -> Result<()> {
    if matches!(scope, "snap" | "session" | "wm")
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
    // RC2's updater may call this new helper through the previous generation's
    // transaction. Preserve the optional module that layers a workspace setting
    // over our session receipt even when that updater does not know about XFConf.
    if !matches!(scope, "session" | "snap" | "wm")
        || !matches!(op, "apply" | "recover" | "restore-rc2")
        || !path(home, &format!("{STATE}/modules/single-desktop.json"))?.is_file()
        || std::fs::read(bin.join("../.doroshell-rust-modules-v1"))
            .ok()
            .as_deref()
            != Some(b"1\n")
    {
        return switch_files(home, bin, scope, op, claim_workspace);
    }
    let (_, j) = load(&receipt(home, scope)?, scope)?;
    // Only switch the module backend alongside an acquired WM scope.
    if j.is_null() && (op != "apply" || scope != "wm")
        || is_legacy_or_empty(&j, scope)? && op == "recover"
    {
        return switch_files(home, bin, scope, op, claim_workspace);
    }
    let dest = if op == "restore-rc2" || j["phase"] == "restoring-rc2" {
        "openbox"
    } else {
        "xfwm4"
    };
    let action = |verb: &str| -> Result<()> {
        let status = Command::new(bin.join("doroshell-modules"))
            .args(["single-desktop", verb, dest, "--home"])
            .arg(home)
            .status()?;
        if !status.success() {
            return Err(format!("Could not {verb} the single-desktop {dest} settings").into());
        }
        Ok(())
    };
    action("--prepare-session")?;
    switch_files(home, bin, scope, op, claim_workspace)?;
    action("--finish-session")
}
fn is_legacy_or_empty(j: &Value, scope: &str) -> Result<bool> {
    if j.is_null() {
        Ok(true)
    } else {
        is_legacy(j, scope)
    }
}
fn wm_login(home: &Path) -> Result<()> {
    // An xfconfd which predates installation may have flushed an older channel
    // at logout. Publish the two selected values to the new session's daemon.
    // Staging and undo preserve settings in the currently running session.
    let mut managed = false;
    let mut workspace = false;
    for s in ["snap", "session", "wm"] {
        let (_, j) = load(&receipt(home, s)?, s)?;
        if j["phase"] == "installed" && j["files"].get(WM_LOGIN).is_some() {
            managed = true;
            workspace = j["legacy_single_desktop"] == true;
            break;
        }
    }
    if !managed {
        return Ok(());
    }
    if !crate::session_bus::peer_uses_home(home, "org.freedesktop.DBus")? {
        return Err("The window manager settings require this home's LXQt session bus".into());
    }
    for (i, &(key, ty, target)) in wm_props(workspace).iter().enumerate() {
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
        println!("doroshell-setup [--home PATH] [--session|--desktop|--input|--scope NAME] [--plan|--apply|--recover|--undo]\n  --packages  list prerequisites\n  --restore-rc2-session  restore the previous release's session registrations");
        return ExitCode::SUCCESS;
    }
    let mut home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let mut scope = None;
    let mut op = None;
    let mut claim_workspace = false;
    let mut target_bin = None;
    let mut target_runtime = None;
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        match a.as_str() {
            "--target-runtime" if target_runtime.is_none() => {
                let Some(p) = iter.next() else {
                    return ExitCode::from(2);
                };
                target_runtime = Some(PathBuf::from(p));
            }
            "--target-bin" if target_bin.is_none() => {
                if let Some(p) = iter.next() {
                    target_bin = Some(PathBuf::from(p));
                } else {
                    return ExitCode::from(2);
                }
            }
            "--legacy-single-desktop" if !claim_workspace => claim_workspace = true,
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
                            | "wm"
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
            | "--restore-rc2-session"
            | "--restore-rc2-display"
            | "--cancel-rc2-session"
            | "--finish-rc2-session"
            | "--prepare-rc2-theme"
            | "--finish-rc2-theme"
            | "--cancel-rc2-theme"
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
    let theme = matches!(
        op,
        "prepare-rc2-theme" | "finish-rc2-theme" | "cancel-rc2-theme"
    );
    if target_runtime.is_some() != theme || theme && scope.is_some() {
        return ExitCode::from(2);
    }
    if target_bin.is_some() != (op == "finish-rc2-session")
        || op == "finish-rc2-session" && scope.is_some()
    {
        return ExitCode::from(2);
    }
    if claim_workspace && (scope != Some("wm") || !matches!(op, "apply" | "plan")) {
        return ExitCode::from(2);
    }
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
        if let Some(target) = target_runtime {
            let rust = bin.parent().ok_or("Missing runtime directory")?;
            return match op {
                "prepare-rc2-theme" => crate::theme_handoff::prepare(&home, rust, &target),
                "cancel-rc2-theme" => crate::theme_handoff::cancel(&home, rust, &target),
                _ => crate::theme_handoff::finish(&home, rust, &target),
            };
        }
        if op == "wm-login" {
            if scope.is_some() || Some(home.as_os_str()) != env::var_os("HOME").as_deref() {
                return Err("Window manager login requires the current home".into());
            }
            return wm_login(&home);
        }
        if let Some(target) = &target_bin {
            return crate::reapply::finish(&home, target);
        }
        let _lock = if op != "plan" {
            Some(QtLock::acquire(&path(
                &home,
                &format!("{STATE}/setup.lock"),
            )?)?)
        } else {
            None
        };
        if op == "cancel-rc2-session" {
            if scope.is_some() {
                return Err("Unexpected scope on downgrade".into());
            }
            return crate::reapply::cancel(&home);
        }
        if op == "wm-restore-login" {
            if scope.is_some() || Some(home.as_os_str()) != env::var_os("HOME").as_deref() {
                return Err("Window manager login requires the current home".into());
            }
            return crate::deferred::login(&home);
        }
        if op == "restore-rc2-display" {
            if scope.is_some() {
                return Err("Unexpected scope on display downgrade".into());
            }
            switch(&home, bin, "desktop", "restore-rc2", false)?;
            switch(&home, bin, "display-restore", "recover", false)?;
            return switch(&home, bin, "display-restore", "undo", false);
        }
        if op == "restore-rc2-session" {
            if scope.is_some() {
                return Err("Unexpected scope on downgrade".into());
            }
            for s in ["wm", "snap", "session"] {
                switch(&home, bin, s, "restore-rc2", false)?;
            }
            return Ok(());
        }
        switch(
            &home,
            bin,
            scope.unwrap_or("launchers"),
            op,
            claim_workspace,
        )
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
