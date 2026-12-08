// SPDX-License-Identifier: GPL-2.0-or-later
//! RC2 does not understand Xfwm4 theme receipts. Compute the two helpers' exact
//! restore and apply in a private home before journaling any real file changes.
use crate::{
    deferred,
    files::{self, Result},
    xfconf,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
const RECEIPT: &str = ".local/state/doroshell/theme.json";
const PENDING: &str = ".local/state/doroshell/theme-native-pending.json";
const LOCK: &str = ".local/state/doroshell/theme.lock";
const JOURNAL: &str = ".local/state/doroshell-native/theme-handoff.json";
const MARKER: &str = ".doroshell-rust-theme-v1";
const PROP: &str = "/general/theme";
const LIMIT: u64 = 16 * 1024 * 1024;
const JOURNAL_LIMIT: u64 = 192 * 1024 * 1024;
const COMMON: [&str; 10] = [
    ".config/doroshell/start-theme.qss",
    ".config/doroshell/start-theme-glass.qss",
    ".config/doroshell/panel-theme.qss",
    ".config/doroshell/panel-theme-glass.qss",
    ".local/share/color-schemes/DoroShell.colors",
    ".local/share/org.kde.syntax-highlighting/themes/doroshell.theme",
    ".config/doroshell/theme.conf",
    ".config/katerc",
    ".config/dolphinrc",
    ".config/lxqt/lxqt.conf",
];
fn inventory(rust: bool) -> BTreeSet<String> {
    let mut set: BTreeSet<String> = COMMON.into_iter().map(str::to_string).collect();
    if !rust {
        set.insert(".config/openbox/rc.xml".into());
        set.insert(".local/share/themes/DoroShell/openbox-3/themerc".into());
        return set;
    }
    let dir = ".local/share/themes/DoroShell/xfwm4";
    set.insert(format!("{dir}/themerc"));
    for state in ["active", "inactive"] {
        for piece in [
            "title-1",
            "title-2",
            "title-3",
            "title-4",
            "title-5",
            "left",
            "right",
            "top-left",
            "top-right",
            "bottom-left",
            "bottom-right",
            "bottom",
        ] {
            set.insert(format!("{dir}/{piece}-{state}.xpm"));
        }
    }
    for button in [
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
        for state in ["active", "inactive", "prelight", "pressed"] {
            set.insert(format!("{dir}/{button}-{state}.xpm"));
        }
    }
    set
}
fn all_paths() -> BTreeSet<String> {
    let mut all = inventory(true);
    all.extend(inventory(false));
    all.insert(RECEIPT.into());
    all
}
fn snapshot(home: &Path, name: &str) -> Result<Value> {
    files::read_limit(&files::path(home, name)?, LIMIT)
}
fn receipt(state: &Value) -> Result<Value> {
    if state["mode"] != 0o600 {
        return Err("Unexpected permissions on the theme receipt".into());
    }
    Ok(serde_json::from_slice(&files::bytes(state)?)?)
}
fn receipt_paths(j: &Value) -> Result<BTreeSet<String>> {
    Ok(j["backup"]
        .as_object()
        .ok_or("Missing theme backup inventory")?
        .keys()
        .cloned()
        .collect())
}
fn preset(j: &Value) -> Result<&str> {
    let mut values = j["edits"]
        .as_array()
        .ok_or("Missing theme edits")?
        .iter()
        .filter(|e| {
            e["file"] == ".config/doroshell/theme.conf"
                && e["section"] == "Theme"
                && e["key"] == "name"
        });
    match (
        values.next().and_then(|e| e["after"].as_str()),
        values.next(),
    ) {
        (Some(p @ ("windows" | "polar" | "heretic" | "spring")), None) => Ok(p),
        _ => Err("Invalid managed theme selection".into()),
    }
}
/// Outer None means this theme did not claim an XFConf value. Inner None
/// means Rust owns the setting and its original user value was absent.
fn original_xfwm(j: &Value) -> Result<Option<Option<&str>>> {
    let Some(w) = j.get("xfwm4") else {
        return Ok(None);
    };
    if w.as_object().is_none_or(|o| o.len() != 2)
        || w["after"] != "DoroShell"
        || w.get("before").is_none()
    {
        return Err("Unrecognized Xfwm4 theme receipt".into());
    }
    match &w["before"] {
        Value::Null => Ok(Some(None)),
        Value::String(s) if !s.contains('\0') => Ok(Some(Some(s))),
        _ => Err("Invalid original Xfwm4 theme".into()),
    }
}
fn binary(bundle: &Path) -> Result<PathBuf> {
    files::path(bundle, "bin/doroshell-theme")
}
fn release(bundle: &Path, rust: bool) -> Result<Value> {
    files::home_ok(bundle)?;
    let marker = files::read_limit(&files::path(bundle, MARKER)?, 32)?;
    if (rust && files::bytes(&marker)? != b"1\n") || (!rust && marker != files::absent()) {
        return Err("Unexpected theme generation for the runtime".into());
    }
    let descriptor = files::read_limit(&files::path(bundle, ".doroshell-release")?, 256)?;
    let text = String::from_utf8(files::bytes(&descriptor)?)?;
    let lines: Vec<_> = text.split_terminator('\n').collect();
    if lines.len() != 3
        || !text.ends_with('\n')
        || lines[0].len() != 40
        || !lines[0]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || !matches!(lines[1], "stable" | "development")
        || lines[2]
            .strip_prefix("build-")
            .is_none_or(|id| id.len() != 6 || !id.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err("Invalid theme runtime release descriptor".into());
    }
    let exe = binary(bundle)?;
    let meta = fs::symlink_metadata(&exe)?;
    if !meta.is_file()
        || meta.uid() != files::uid()
        || meta.permissions().mode() & 0o111 == 0
        || meta.mode() & 0o7000 != 0
        || meta.len() > 128 * 1024 * 1024
    {
        return Err("Invalid theme runtime executable".into());
    }
    let digest = Sha256::digest(fs::read(exe)?)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    Ok(json!({"release":text,"theme_sha256":digest}))
}
fn identify(rust: &Path, cpp: &Path) -> Result<Value> {
    let pair = json!([release(rust, true)?, release(cpp, false)?]);
    if pair[0]["release"] == pair[1]["release"] {
        return Err("Theme handoff requires distinct releases".into());
    }
    Ok(pair)
}
fn helper(exe: &Path, shadow: &Path, args: &[&str]) -> Result<()> {
    let runtime = shadow.join(".runtime");
    fs::create_dir_all(&runtime)?;
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700))?;
    // Both programs are self-contained. An empty environment excludes the
    // caller's display, bus activation, Qt configuration and runtime paths.
    let output = Command::new(exe)
        .args(args)
        .current_dir(shadow)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", shadow)
        .env("XDG_CONFIG_HOME", shadow.join(".config"))
        .env("XDG_DATA_HOME", shadow.join(".local/share"))
        .env("XDG_STATE_HOME", shadow.join(".local/state"))
        .env("XDG_CACHE_HOME", shadow.join(".cache"))
        .env("XDG_RUNTIME_DIR", runtime)
        .env("QT_QPA_PLATFORM", "offscreen")
        .env("LC_ALL", "C.UTF-8")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null")
        .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/dev/null")
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "{} {} failed: {}",
            exe.display(),
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(())
}
fn project(
    rust: &Path,
    cpp: &Path,
    before: &Map<String, Value>,
    source: &Value,
) -> Result<Map<String, Value>> {
    let shadow = tempfile::Builder::new()
        .prefix("doroshell-theme-")
        .tempdir()?;
    for (k, state) in before {
        let mut state = state.clone();
        if k == RECEIPT && original_xfwm(source)?.is_some() {
            // XFConf has a separate conditional restore. Never ask the shadow
            // process to contact the real daemon or confuse a missing bus with an unset value.
            let mut manifest = source.clone();
            manifest.as_object_mut().unwrap().remove("xfwm4");
            state = files::present(&serde_json::to_vec(&manifest)?, 0o600);
        }
        files::write(&files::path(shadow.path(), k)?, &state)?;
    }
    helper(&binary(rust)?, shadow.path(), &["--restore"])?;
    if snapshot(shadow.path(), RECEIPT)? != files::absent()
        || snapshot(shadow.path(), PENDING)? != files::absent()
    {
        return Err("Rust theme restore did not finish".into());
    }
    let selected = preset(source)?;
    helper(&binary(cpp)?, shadow.path(), &["--apply", selected])?;
    let end = receipt(&snapshot(shadow.path(), RECEIPT)?)?;
    if receipt_paths(&end)? != inventory(false)
        || preset(&end)? != selected
        || snapshot(shadow.path(), PENDING)? != files::absent()
    {
        return Err("RC2 did not install the selected theme".into());
    }
    before
        .keys()
        .map(|k| Ok((k.clone(), snapshot(shadow.path(), k)?)))
        .collect()
}
fn text(state: &Value) -> Result<String> {
    Ok(String::from_utf8(files::bytes(state)?)?)
}
fn restore_xml(from: &Value, target: Option<&str>) -> Result<Value> {
    let xml = text(from)?;
    if xfconf::property(&xml, PROP)?.as_ref()
        != Some(&("string".to_owned(), "DoroShell".to_owned()))
        || target == Some("DoroShell")
    {
        return Ok(from.clone());
    }
    Ok(files::present(
        xfconf::with_property(&xml, PROP, "string", target)?.as_bytes(),
        from["mode"].as_u64().unwrap() as u32,
    ))
}
fn plan(
    home: &Path,
    rust: &Path,
    cpp: &Path,
    ids: &Value,
    initial: &Value,
    manifest: &Value,
) -> Result<Value> {
    let mut before = Map::new();
    let mut total = 0;
    for k in all_paths() {
        let value = snapshot(home, &k)?;
        total += value["data"].as_str().map_or(0, str::len);
        if total > 64 * 1024 * 1024 {
            return Err("Theme inputs exceed the backup limit".into());
        }
        before.insert(k, value);
    }
    if before[RECEIPT] != *initial {
        return Err("Theme selection changed while planning".into());
    }
    let after = project(rust, cpp, &before, manifest)?;
    // A transient shadow path must never enter a real file or backup (paths
    // can be encoded inside the receipt). Independent homes must agree exactly.
    if project(rust, cpp, &before, manifest)? != after {
        return Err("Theme output depends on the temporary home".into());
    }
    let mut rows = Map::new();
    for (k, b) in before {
        rows.insert(k.clone(), json!({"before":b,"after":after[&k]}));
    }
    let mut j = json!({"version":1,"releases":ids,"prepared":false,"files":rows});
    if let Some(original) = original_xfwm(manifest)? {
        let before = snapshot(home, xfconf::FILE)?;
        j["xfconf"] = json!({"before":before,"after":restore_xml(&before,original)?});
    }
    Ok(j)
}
fn save(home: &Path, j: &Value) -> Result<()> {
    let data = serde_json::to_vec(j)?;
    if data.len() as u64 > JOURNAL_LIMIT {
        return Err("Theme handoff exceeds the backup limit".into());
    }
    files::atomic(&files::path(home, JOURNAL)?, &data, 0o600)
}
fn validate_row(row: &Value) -> Result<()> {
    if row.as_object().is_none_or(|o| o.len() != 2) {
        return Err("Invalid theme handoff state".into());
    }
    for side in ["before", "after"] {
        files::validate(&row[side])?;
        if files::bytes(&row[side])?.len() as u64 > LIMIT {
            return Err("Oversized theme handoff state".into());
        }
    }
    Ok(())
}
fn load(home: &Path, ids: &Value) -> Result<Option<Value>> {
    let disk = files::read_limit(&files::path(home, JOURNAL)?, JOURNAL_LIMIT)?;
    if disk == files::absent() {
        return Ok(None);
    }
    let j: Value = serde_json::from_slice(&files::bytes(&disk)?)?;
    if disk["mode"] != 0o600
        || j["version"] != 1
        || !j["prepared"].is_boolean()
        || j.get("releases") != Some(ids)
        || j.as_object()
            .is_none_or(|o| o.len() != 4 + usize::from(j.get("xfconf").is_some()))
    {
        return Err("Theme handoff belongs to another release or is invalid".into());
    }
    let rows = j["files"]
        .as_object()
        .ok_or("Missing theme handoff files")?;
    if rows.keys().cloned().collect::<BTreeSet<_>>() != all_paths() {
        return Err("Unexpected handoff file inventory".into());
    }
    for row in rows.values() {
        validate_row(row)?;
    }
    let b = receipt(&rows[RECEIPT]["before"])?;
    let a = receipt(&rows[RECEIPT]["after"])?;
    if receipt_paths(&b)? != inventory(true)
        || receipt_paths(&a)? != inventory(false)
        || preset(&a)? != preset(&b)?
        || a.get("xfwm4").is_some()
    {
        return Err("Invalid theme handoff receipts".into());
    }
    match (original_xfwm(&b)?, j.get("xfconf")) {
        (Some(target), Some(row)) => {
            validate_row(row)?;
            if row["after"] != restore_xml(&row["before"], target)? {
                return Err("Unexpected Xfwm4 theme transition".into());
            }
        }
        (None, None) => {}
        _ => return Err("Invalid Xfwm4 handoff state".into()),
    }
    Ok(Some(j))
}
fn relative_xml(row: &Value, now: &Value, start: &str, end: &str) -> Result<Value> {
    let from = &row[start];
    let to = &row[end];
    if now == from || now == to {
        return Ok(to.clone());
    }
    // Other setup steps edit separate properties in this channel. Keep the
    // caller's current bytes/mode when the saved theme value still agrees.
    if from == to {
        return Ok(now.clone());
    }
    let value = xfconf::property(&text(now)?, PROP)?;
    let target = xfconf::property(&text(to)?, PROP)?;
    if value == target {
        return Ok(now.clone());
    }
    if value != xfconf::property(&text(from)?, PROP)? || now["mode"] != from["mode"] {
        return Err("Xfwm4 theme changed during the handoff".into());
    }
    let xml = xfconf::with_property(
        &text(now)?,
        PROP,
        "string",
        target.as_ref().map(|v| v.1.as_str()),
    )?;
    Ok(files::present(
        xml.as_bytes(),
        now["mode"].as_u64().unwrap_or(0o644) as u32,
    ))
}
fn transition(
    home: &Path,
    name: &str,
    row: &Value,
    start: &str,
    end: &str,
    apply: bool,
) -> Result<()> {
    let now = snapshot(home, name)?;
    let desired = if name == xfconf::FILE {
        relative_xml(row, &now, start, end)?
    } else if now == row[start] || now == row[end] {
        row[end].clone()
    } else {
        return Err(format!("Theme file changed during the runtime switch: {name}").into());
    };
    if apply && now != desired {
        let path = files::path(home, name)?;
        if files::read_limit(&path, LIMIT)? != now {
            return Err(format!("Concurrent edit to {name}").into());
        }
        files::write(&path, &desired)?;
    }
    Ok(())
}
fn apply(home: &Path, j: &Value, forward: bool) -> Result<()> {
    let (from, to) = if forward {
        ("before", "after")
    } else {
        ("after", "before")
    };
    let rows = j["files"].as_object().unwrap();
    let order: Vec<_> = rows
        .iter()
        .filter(|(k, _)| k.as_str() != RECEIPT)
        .map(|(k, v)| (k.as_str(), v))
        .chain(j.get("xfconf").map(|r| (xfconf::FILE, r)))
        .chain([(RECEIPT, &rows[RECEIPT])])
        .collect();
    for &(k, r) in &order {
        transition(home, k, r, from, to, false)?;
    }
    let source = receipt(&rows[RECEIPT]["before"])?;
    if let Some(target) = original_xfwm(&source)? {
        if forward {
            deferred::theme(home, target)?;
        } else {
            deferred::cancel_theme(home, target)?;
        }
    }
    for &(k, r) in &order {
        transition(home, k, r, from, to, true)?;
    }
    for &(k, r) in &order {
        let now = snapshot(home, k)?;
        let desired = if k == xfconf::FILE {
            relative_xml(r, &now, from, to)?
        } else {
            r[to].clone()
        };
        if now != desired {
            return Err(format!("Theme file changed before completing handoff: {k}").into());
        }
    }
    Ok(())
}
fn clear(home: &Path) -> Result<()> {
    files::write(&files::path(home, JOURNAL)?, &files::absent())
}
fn locked(home: &Path) -> Result<files::Lock> {
    let lock = files::Lock::acquire(&files::path(home, LOCK)?)?;
    if files::path(home, PENDING)?.try_exists()? {
        return Err(
            "Finish the pending doroshell-theme operation before switching releases".into(),
        );
    }
    Ok(lock)
}
/// Called under the maintenance transaction before the runtime exchange.
pub fn prepare(home: &Path, rust: &Path, cpp: &Path) -> Result<()> {
    files::home_ok(home)?;
    let mut managed = false;
    for name in [RECEIPT, PENDING, JOURNAL] {
        managed |= files::path(home, name)?.try_exists()?;
    }
    if !managed {
        return Ok(());
    }
    let _lock = locked(home)?;
    let ids = identify(rust, cpp)?;
    let mut j = if let Some(j) = load(home, &ids)? {
        j
    } else {
        let initial = snapshot(home, RECEIPT)?;
        if initial == files::absent() {
            return Ok(());
        }
        let source = receipt(&initial)?;
        let names = receipt_paths(&source)?;
        if names == inventory(false) {
            return Ok(());
        }
        if names != inventory(true) {
            return Err("Unsupported inventory in the Rust theme receipt".into());
        }
        let j = plan(home, rust, cpp, &ids, &initial, &source)?;
        if identify(rust, cpp)? != ids {
            return Err("Theme runtime changed during the handoff".into());
        }
        save(home, &j)?;
        j
    };
    if j["prepared"] == true {
        // Another setup step may legitimately restore Openbox keybindings in
        // rc.xml after this step. Verify the destination's still-managed keys.
        if snapshot(home, RECEIPT)? != j["files"][RECEIPT]["after"] {
            return Err("The prepared RC2 theme receipt changed".into());
        }
        let shadow = tempfile::tempdir()?;
        for k in inventory(false).into_iter().chain([RECEIPT.into()]) {
            files::write(&files::path(shadow.path(), &k)?, &snapshot(home, &k)?)?;
        }
        let target = receipt(&j["files"][RECEIPT]["after"])?;
        return helper(&binary(cpp)?, shadow.path(), &["--plan", preset(&target)?]);
    }
    apply(home, &j, true)?;
    j["prepared"] = json!(true);
    save(home, &j)
}
/// Abort before exchange, after any later session step has been cancelled.
pub fn cancel(home: &Path, rust: &Path, cpp: &Path) -> Result<()> {
    files::home_ok(home)?;
    if !files::path(home, JOURNAL)?.try_exists()? {
        return Ok(());
    }
    let _lock = locked(home)?;
    if let Some(j) = load(home, &identify(rust, cpp)?)? {
        apply(home, &j, false)?;
        clear(home)?;
    }
    Ok(())
}
/// Retire the completed handoff after exchange. The parked Rust release and
/// newly selected C++ release are passed in the same generation order as prepare.
pub fn finish(home: &Path, rust: &Path, cpp: &Path) -> Result<()> {
    files::home_ok(home)?;
    if !files::path(home, JOURNAL)?.try_exists()? {
        return Ok(());
    }
    let _lock = locked(home)?;
    if let Some(j) = load(home, &identify(rust, cpp)?)? {
        if j["prepared"] != true {
            return Err("Cannot finalize an unfinished theme handoff".into());
        }
        let current = snapshot(home, RECEIPT)?;
        if current != files::absent() && current != j["files"][RECEIPT]["after"] {
            let manifest = receipt(&current)?;
            if receipt_paths(&manifest)? != inventory(false) || manifest.get("xfwm4").is_some() {
                return Err("The selected runtime no longer owns the prepared theme receipt".into());
            }
            preset(&manifest)?;
        }
        clear(home)?;
    }
    Ok(())
}
