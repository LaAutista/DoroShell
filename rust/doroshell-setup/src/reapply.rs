// SPDX-License-Identifier: GPL-2.0-or-later
//! Scopes first acquired on Rust have no RC2 receipt to restore. Let the
//! actual selected RC2 executable recreate those scopes after release exchange.
use crate::{cli, config, files::*};
use serde_json::{json, Value};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};
const FILE: &str = ".local/state/doroshell-native/rc2-session-reapply.json";
fn load(home: &Path) -> Result<Option<Value>> {
    let state = read_limit(&path(home, FILE)?, 16 * 1024 * 1024)?;
    if state == absent() {
        return Ok(None);
    }
    let v: Value = serde_json::from_slice(&bytes(&state)?)?;
    if state["mode"] != 0o600
        || v.as_object().map(|o| o.len()) != Some(3)
        || v["version"] != 1
        || !matches!(v["scope"].as_str(), Some("snap" | "session"))
    {
        return Err("Invalid RC2 session registration checkpoint".into());
    }
    validate(&v["receipt"])?;
    if v["receipt"]["mode"] != 0o600 {
        return Err("Unsafe RC2 registration backup".into());
    }
    Ok(Some(v))
}
pub fn prepare(home: &Path, scope: &str, receipt: &Value) -> Result<()> {
    let target = json!({"version":1,"scope":scope,"receipt":receipt});
    if let Some(saved) = load(home)? {
        if saved != target {
            return Err("A different RC2 session registration is pending".into());
        }
        return Ok(());
    }
    atomic(&path(home, FILE)?, &serde_json::to_vec(&target)?, 0o600)
}
pub fn finish(home: &Path, bin: &Path) -> Result<()> {
    if !path(home, FILE)?.try_exists()? {
        return Ok(());
    }
    let _lock = QtLock::acquire(&path(
        home,
        ".local/state/doroshell-native/rc2-session-reapply.lock",
    )?)?;
    let Some(checkpoint) = load(home)? else {
        return Ok(());
    };
    let scope = checkpoint["scope"].as_str().unwrap();
    let record = cli::receipt(home, scope)?;
    let exe = bin.join("doroshell-setup");
    if !bin.is_absolute()
        || bin.canonicalize()? != bin
        || fs::symlink_metadata(&exe)?.is_symlink()
        || !exe.is_file()
        || fs::metadata(&exe)?.permissions().mode() & 0o111 == 0
        || bin.join("../.doroshell-rust-session-v1").try_exists()?
    {
        return Err("Expected the selected RC2 setup executable".into());
    }
    let record_state = read_limit(&record, 16 * 1024 * 1024)?;
    if record_state == checkpoint["receipt"] {
        return Err("Rust session registration is still installed".into());
    }
    if record_state != absent() {
        let (_, j) = cli::load(&record, scope)?;
        if !cli::is_legacy(&j, scope)? {
            return Err("Session selection changed before RC2 registration".into());
        }
    }
    for op in ["--recover", "--apply"] {
        let mut cmd = Command::new(&exe);
        cmd.arg("--home").arg(home);
        if scope == "session" {
            cmd.arg("--session");
        } else {
            cmd.args(["--scope", "snap"]);
        }
        if !cmd.arg(op).status()?.success() {
            return Err("Previous DoroShell could not register the selected shortcuts. Recover the pending release after installing its Openbox prerequisites or resolving the reported conflict.".into());
        }
    }
    let (_, installed) = cli::load(&record, scope)?;
    if installed["phase"] != "installed" || !cli::is_legacy(&installed, scope)? {
        return Err("Previous setup did not register the selected session".into());
    }
    for name in config::old_names(scope) {
        if read(&path(home, &name)?)? != installed["files"][name]["after"] {
            return Err("Previous setup did not register its expected files".into());
        }
    }
    write(&path(home, FILE)?, &absent())
}

/// The previous build was never selected. Reapply the saved Rust scope using
/// its original evidence and reinstate the byte-exact receipt.
pub fn cancel(home: &Path) -> Result<()> {
    let Some(v) = load(home)? else { return Ok(()) };
    let scope = v["scope"].as_str().unwrap();
    let raw = &v["receipt"];
    let file = cli::receipt(home, scope)?;
    let saved: Value = serde_json::from_slice(&bytes(raw)?)?;
    cli::validate_scope(scope, &saved)?;
    if saved["phase"] != "installed"
        || saved["legacy"] != Value::Null
        || saved["files"].get(config::WM_LOGIN).is_none()
    {
        return Err("Invalid saved Rust session registration".into());
    }
    let mut applying = saved.clone();
    applying["phase"] = json!("applying");
    for row in applying["files"].as_object_mut().unwrap().values_mut() {
        row["previous"] = row["original"].clone();
    }
    let mut undoing = saved.clone();
    undoing["phase"] = json!("undoing");
    let (disk, mut current) = cli::load(&file, scope)?;
    if disk != absent() && current != saved && current != applying && current != undoing {
        return Err("Session registration changed while cancelling the downgrade".into());
    }
    if current == undoing {
        cli::finish(home, &file, &mut current)?;
    }
    if disk != *raw {
        cli::check(home, &applying["files"], "previous", "after", false)?;
        cli::save(&file, &applying)?;
        cli::finish(home, &file, &mut applying)?;
        write(&file, raw)?;
    }
    cli::check(home, &saved["files"], "after", "after", false)?;
    write(&path(home, FILE)?, &absent())
}
