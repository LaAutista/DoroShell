// SPDX-License-Identifier: GPL-2.0-or-later
//! A running xfconfd flushes its cached channel over offline edits at logout.
//! Keep the restore executable independently of the release that is being
//! removed. It restores previously owned settings on the next LXQt login.
use crate::{
    config::{wm_props, WM_LOGIN},
    files::*,
    xfconf,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{env, fs, path::Path, process::Command};
const RECORD: &str = ".local/state/doroshell-native/wm-restore.json";
const RUNNER: &str = ".local/state/doroshell-native/wm-restore-helper";
const START: &str = ".config/autostart/doroshell-restore-window-manager.desktop";
fn args(home: &Path) -> Result<Vec<u8>> {
    let p = path(home, RUNNER)?;
    Ok(format!("[Desktop Entry]\nType=Application\nName=Restore previous window manager settings\nExec={} --wm-restore-login\nOnlyShowIn=LXQt;\n",desktop_program(p.to_str().ok_or("Invalid restore helper path")?)?).into_bytes())
}
fn hash(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|n| format!("{n:02x}"))
        .collect()
}
use crate::session_bus::{call as bus, peer_uses_home};
fn owner(home: &Path) -> Result<bool> {
    if env::var_os("HOME").as_deref() != Some(home.as_os_str())
        || env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none_or(|a| a.is_empty())
    {
        return Ok(false);
    }
    match bus("NameHasOwner", &["org.xfce.Xfconf"]) {
        Ok(answer) if answer == "(true,)" => peer_uses_home(home, "org.xfce.Xfconf"),
        Ok(answer) if answer == "(false,)" => Ok(false),
        Err(_) if crate::session_bus::definitely_offline() => Ok(false),
        Err(e) => Err(e),
        _ => Err("Cannot establish this session's XFConf owner".into()),
    }
}
fn query(key: &str) -> Result<Option<String>> {
    let o = Command::new("xfconf-query")
        .args(["-c", "xfwm4", "-p", key])
        .output()?;
    Ok(if o.status.success() {
        Some(std::str::from_utf8(&o.stdout)?.trim().to_owned())
    } else {
        None
    })
}
pub(super) fn live_values_applied(home: &Path, workspace: bool) -> Result<bool> {
    if !owner(home)? {
        return Ok(false);
    }
    for &(key, _, managed) in wm_props(workspace) {
        if query(key)?.as_deref() != Some(managed) {
            return Ok(false);
        }
    }
    Ok(true)
}
fn load(home: &Path) -> Result<Option<Value>> {
    let disk = read_limit(&path(home, RECORD)?, 32 * 1024)?;
    if disk == absent() {
        return Ok(None);
    }
    let j: Value = serde_json::from_slice(&bytes(&disk)?)?;
    if disk["mode"] != 0o600 {
        return Err("Unsafe deferred restore receipt permissions".into());
    }
    validate_record(&j)?;
    Ok(Some(j))
}
fn validate_record(j: &Value) -> Result<()> {
    let fields = j["properties"]
        .as_object()
        .ok_or("Missing deferred WM properties")?;
    if j["version"] != 1
        || !j["session"].is_string()
        || !j["bus"].is_string()
        || j["sha256"]
            .as_str()
            .is_none_or(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        || fields.is_empty()
    {
        return Err("Invalid deferred window manager restore".into());
    }
    for (key, row) in fields {
        let (ty, installed) = if key == "/general/theme" {
            ("string", "DoroShell")
        } else {
            let Some(&(_, ty, v)) = wm_props(true).iter().find(|(p, _, _)| p == key) else {
                return Err("Unsupported restore property".into());
            };
            (ty, v)
        };
        if row["installed"] != installed {
            return Err("Invalid installed XFConf value".into());
        }
        if !row["original"].is_null() {
            let v = row["original"]
                .as_array()
                .ok_or("Invalid original XFConf value")?;
            if v.len() != 2
                || v[0] != ty
                || v[1].as_str().is_none_or(|s| match ty {
                    "string" => s.contains('\0'),
                    "bool" => !matches!(s, "true" | "false"),
                    _ => s.parse::<i32>().is_err(),
                })
            {
                return Err("Unsupported original XFConf value".into());
            }
        }
    }
    Ok(())
}
fn files_ok(home: &Path, j: &Value) -> Result<()> {
    let entry = read(&path(home, START)?)?;
    if entry != absent() && entry != present(&args(home)?, 0o600) {
        return Err("Preserving edited deferred restore autostart".into());
    }
    let helper = read_limit(&path(home, RUNNER)?, 64 * 1024 * 1024)?;
    if helper != absent() && (helper["mode"] != 0o700 || j["sha256"] != hash(&bytes(&helper)?)) {
        return Err("Preserving edited deferred restore helper".into());
    }
    Ok(())
}
const THEME: &str = "/general/theme";
const LOCK: &str = ".local/state/doroshell-native/wm-restore.lock";
fn checkpoint(home: &Path, j: &Value) -> Result<()> {
    validate_record(j)?;
    atomic(&path(home, RECORD)?, &serde_json::to_vec(j)?, 0o600)
}
fn clear(home: &Path, j: &Value) -> Result<()> {
    files_ok(home, j)?;
    for name in [START, RUNNER, RECORD] {
        write(&path(home, name)?, &absent())?;
    }
    Ok(())
}
pub fn forget_wm(home: &Path) -> Result<()> {
    if !path(home, RECORD)?.try_exists()? {
        return Ok(());
    }
    let _lock = Lock::acquire(&path(home, LOCK)?)?;
    if let Some(mut j) = load(home)? {
        j["properties"]
            .as_object_mut()
            .unwrap()
            .retain(|k, _| k == THEME);
        if j["properties"].as_object().unwrap().is_empty() {
            clear(home, &j)?;
        } else {
            checkpoint(home, &j)?;
        }
    }
    Ok(())
}
pub fn cancel_theme(home: &Path, original: Option<&str>) -> Result<()> {
    if !path(home, RECORD)?.try_exists()? {
        return Ok(());
    }
    let _lock = Lock::acquire(&path(home, LOCK)?)?;
    if let Some(mut j) = load(home)? {
        let Some(row) = j["properties"].get(THEME) else {
            return Ok(());
        };
        if row["original"][1].as_str() != original {
            return Err("A different window manager theme restore is pending".into());
        }
        j["properties"].as_object_mut().unwrap().remove(THEME);
        if j["properties"].as_object().unwrap().is_empty() {
            clear(home, &j)?;
        } else {
            checkpoint(home, &j)?;
        }
    }
    Ok(())
}
fn schedule_fields(home: &Path, fields: serde_json::Map<String, Value>) -> Result<()> {
    let active = owner(home)?;
    if !active && !path(home, RECORD)?.try_exists()? {
        return Ok(());
    }
    let _lock = Lock::acquire(&path(home, LOCK)?)?;
    let existing = load(home)?;
    let mut additions = serde_json::Map::new();
    for (key, row) in fields {
        if let Some(was) = existing.as_ref().and_then(|j| j["properties"].get(&key)) {
            if *was != row {
                return Err(format!("Different deferred XFConf restore already owns {key}").into());
            }
            continue;
        }
        if active
            && row["installed"].as_str() != row["original"][1].as_str()
            && query(&key)?.as_deref() == row["installed"].as_str()
        {
            additions.insert(key, row);
        }
    }
    if existing.is_none() && additions.is_empty() {
        return Ok(());
    }
    let helper = fs::read(env::current_exe()?)?;
    let mut j = if let Some(j) = existing {
        files_ok(home, &j)?;
        j
    } else {
        for name in [START, RUNNER] {
            if path(home, name)?.try_exists()? {
                return Err(format!("Preserving existing {name}").into());
            }
        }
        json!({"version":1,"session":env::var("XDG_SESSION_ID").unwrap_or_default(),"bus":bus("GetId",&[])?,"properties":{},"sha256":hash(&helper)})
    };
    if !additions.is_empty() {
        j["properties"].as_object_mut().unwrap().extend(additions);
        checkpoint(home, &j)?;
    }
    let runner = path(home, RUNNER)?;
    if !runner.try_exists()? {
        if j["sha256"] != hash(&helper) {
            return Err("Recover using the release that scheduled this restore".into());
        }
        atomic(&runner, &helper, 0o700)?;
    }
    let entry = path(home, START)?;
    if !entry.try_exists()? {
        atomic(&entry, &args(home)?, 0o600)?;
    }
    println!("The previous XFConf settings will be restored at the next LXQt login.");
    Ok(())
}
pub fn schedule(home: &Path, before: &Value, target: &Value, workspace: bool) -> Result<()> {
    let xml = String::from_utf8(bytes(target)?)?;
    let prior = String::from_utf8(bytes(before)?)?;
    let mut fields = serde_json::Map::new();
    for &(key, _, installed) in wm_props(workspace) {
        let original = xfconf::property(&xml, key)?;
        if xfconf::property(&prior, key)?
            .as_ref()
            .map(|v| v.1.as_str())
            != Some(installed)
        {
            return Err("Unrecognized installed XFConf value".into());
        }
        fields.insert(
            key.into(),
            json!({"installed":installed,"original":original}),
        );
    }
    schedule_fields(home, fields)
}
pub fn theme(home: &Path, original: Option<&str>) -> Result<()> {
    schedule_fields(
        home,
        [(
            THEME.into(),
            json!({"installed":"DoroShell","original":original.map(|v|("string",v))}),
        )]
        .into_iter()
        .collect(),
    )
}
/// Reinstallation before a pending restore has run must back up the original
/// settings, even if the previous daemon flushed the managed values again.
pub fn baseline(home: &Path, current: &Value) -> Result<Value> {
    let Some(j) = load(home)? else {
        return Ok(current.clone());
    };
    let original = String::from_utf8(bytes(current)?)?;
    let mut xml = original.clone();
    for (key, row) in j["properties"].as_object().unwrap() {
        if key == THEME {
            continue;
        }
        if xfconf::property(&xml, key)?.as_ref().map(|p| p.1.as_str()) == row["installed"].as_str()
        {
            let dest = &row["original"];
            xml = xfconf::with_property(
                &xml,
                key,
                dest[0].as_str().unwrap_or("bool"),
                dest[1].as_str(),
            )?;
        }
    }
    if xml == original {
        return Ok(current.clone());
    }
    Ok(present(
        xml.as_bytes(),
        current["mode"].as_u64().unwrap_or(0o644) as u32,
    ))
}
pub fn login(home: &Path) -> Result<()> {
    if !path(home, RECORD)?.try_exists()? {
        return Ok(());
    }
    let _lock = Lock::acquire(&path(home, LOCK)?)?;
    let Some(j) = load(home)? else { return Ok(()) };
    files_ok(home, &j)?;
    let mut wm_owned = false;
    for s in ["wm", "snap", "session"] {
        let (_, scope) = crate::cli::load(&crate::cli::receipt(home, s)?, s)?;
        if scope["files"].get(WM_LOGIN).is_some() {
            if scope["phase"] != "installed" {
                return Ok(());
            }
            wm_owned = true;
        }
    }
    if !peer_uses_home(home, "org.freedesktop.DBus")? {
        return Ok(());
    }
    let session = env::var("XDG_SESSION_ID").unwrap_or_default();
    if !session.is_empty() && j["session"] == session
        || (session.is_empty() || j["session"] == "") && j["bus"] == bus("GetId", &[])?
    {
        return Ok(());
    }
    // On a new LXQt login the daemon may not have started (e.g. Openbox was
    // restored). An initial read activates it on that login's own bus.
    let _ = query("/general/use_compositing")?;
    if !owner(home)? {
        return Err("The deferred restore is waiting for this home's XFConf daemon".into());
    }
    for (key, row) in j["properties"].as_object().unwrap() {
        if key != THEME && wm_owned {
            continue;
        }
        if key == THEME {
            let disk = read_limit(
                &path(home, ".local/state/doroshell/theme.json")?,
                64 * 1024 * 1024,
            )?;
            if disk != absent()
                && serde_json::from_slice::<Value>(&bytes(&disk)?)?["xfwm4"]["after"] == "DoroShell"
            {
                continue;
            }
        }
        let value = query(key)?;
        let target = &row["original"];
        if value.as_deref() == target[1].as_str() {
            continue;
        }
        if value.as_deref() != row["installed"].as_str() {
            println!("Preserved separately changed XFConf setting {key}");
            continue;
        }
        let mut cmd = Command::new("xfconf-query");
        cmd.args(["-c", "xfwm4", "-p", key]);
        if let Some(v) = target[1].as_str() {
            cmd.args(["-s", v]);
        } else {
            cmd.arg("-r");
        }
        if !cmd.status()?.success()
            || !target.is_null() && query(key)?.as_deref() != target[1].as_str()
        {
            return Err(format!("Could not restore {key} at login").into());
        }
    }
    clear(home, &j)
}
