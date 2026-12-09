// SPDX-License-Identifier: GPL-2.0-or-later
//! Dark applications beyond the theme files: GTK's dark preference and the desktop colour scheme that the
//! settings portal hands to GTK 4, Electron, Flatpak and portal-aware Qt programs. Each value is recorded
//! with what it replaced, so light mode and removal put the user's own choice back.
use crate::edits::set_value;
use crate::palette::Edit;
use crate::transaction::{daemon_config, lock, read, write, State};
use crate::{b64, unb64, Res};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const PREFS: &str = ".config/doroshell/appearance.json";
const GTK: [&str; 2] = [".config/gtk-3.0/settings.ini", ".config/gtk-4.0/settings.ini"];
const SCHEME: &str = "colorScheme";
const DARK: &str = "prefer-dark";

/// The desktop colour scheme (GSettings org.gnome.desktop.interface color-scheme).
pub trait Scheme {
    fn get(&self) -> Res<String>;
    fn set(&self, value: &str) -> Res<()>;
}

pub struct GSettings(pub String);
impl Scheme for GSettings {
    fn get(&self) -> Res<String> {
        let out = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .stdin(Stdio::null())
            .output()
            .map_err(|_| "gsettings is not available".to_string())?;
        if !out.status.success() {
            return Err(format!("gsettings failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string())
    }
    fn set(&self, value: &str) -> Res<()> {
        // Writes go through the dconf service, which saves into its own home: never another login's.
        let _ = Command::new("gdbus")
            .args(["call", "--session", "--dest", "org.freedesktop.DBus", "--object-path", "/org/freedesktop/DBus"])
            .args(["--method", "org.freedesktop.DBus.StartServiceByName", "ca.desrt.dconf", "0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let clean = |p: &Path| p.components().collect::<PathBuf>();
        if daemon_config("ca.desrt.dconf").map(|p| clean(&p)) != Some(clean(&Path::new(&self.0).join(".config"))) {
            return Err("the settings service on this session bus belongs to another home".into());
        }
        let out = Command::new("gsettings")
            .args(["set", "org.gnome.desktop.interface", "color-scheme", value])
            .stdin(Stdio::null())
            .output()
            .map_err(|_| "gsettings is not available".to_string())?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("gsettings failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    }
}

fn prefs(home: &str) -> Res<(State, Map<String, Value>)> {
    let state = read(home, PREFS)?;
    let map = match &state.bytes {
        Some(bytes) => serde_json::from_slice::<Value>(bytes).ok().and_then(|v| v.as_object().cloned()).ok_or("Invalid appearance settings.")?,
        None => Map::new(),
    };
    Ok((state, map))
}

/// Applications are dark unless the user chose light.
pub fn dark_apps(home: &str) -> bool {
    prefs(home).map_or(true, |(_, p)| p.get("apps").and_then(Value::as_str) != Some("light"))
}

pub fn choose(home: &str, dark: bool) -> Res<()> {
    let _lock = lock(home)?;
    let (state, mut map) = prefs(home)?;
    map.insert("apps".into(), json!(if dark { "dark" } else { "light" }));
    save(home, &state, &map)
}

fn save(home: &str, from: &State, map: &Map<String, Value>) -> Res<()> {
    let bytes = serde_json::to_vec_pretty(&Value::Object(map.clone())).map_err(|e| e.to_string())?;
    write(home, PREFS, from, &State { bytes: Some(bytes), mode: from.bytes.as_ref().map_or(0o644, |_| from.mode) })
}

fn gtk_edit(path: &str) -> Edit {
    Edit { path: path.into(), kind: "ini", section: "Settings".into(), key: "gtk-application-prefer-dark-theme".into(), desired: String::new() }
}

/// Make applications dark (`dark`) or give back what dark mode replaced. Returns what changed.
pub fn sync(home: &str, dark: bool, scheme: &dyn Scheme) -> Res<Vec<String>> {
    let _lock = lock(home)?;
    let (prefs_state, mut map) = prefs(home)?;
    let mut changed = Vec::new();
    for path in GTK {
        let now = read(home, path)?;
        let record = map.get(path).cloned();
        let recorded = |key: &str| record.as_ref().and_then(|r| r.get(key)).and_then(Value::as_str).and_then(unb64);
        let ours = record.is_some() && now.bytes == recorded("after");
        if dark {
            let next = State { bytes: set_value(&gtk_edit(path), now.bytes.as_deref(), Some("true"))?, mode: if now.bytes.is_some() { now.mode } else { 0o644 } };
            let (before, mode) = if ours { (recorded("before"), record.as_ref().and_then(|r| r["mode"].as_u64()).unwrap_or(0o644) as u32) } else { (now.bytes.clone(), now.mode) };
            if next != now {
                write(home, path, &now, &next)?;
                changed.push(path.to_string());
            }
            map.insert(path.into(), json!({"before": before.as_deref().map(b64), "mode": mode, "after": next.bytes.as_deref().map(b64)}));
        } else if let Some(r) = &record {
            if ours {
                let mode = r["mode"].as_u64().unwrap_or(0o644) as u32;
                write(home, path, &now, &State { bytes: recorded("before"), mode })?;
                changed.push(path.to_string());
            }
            map.remove(path);
        }
    }
    let record = map.get(SCHEME).cloned();
    match scheme.get() {
        Err(reason) if dark || record.is_some() => changed.push(format!("Desktop colour scheme skipped: {reason}")),
        Err(_) => {}
        Ok(now) => {
            let ours = record.as_ref().is_some_and(|r| r["after"].as_str() == Some(now.as_str()));
            let before = if ours { record.as_ref().and_then(|r| r["before"].as_str()).map(String::from) } else { Some(now.clone()) };
            let wanted = if dark { Some(DARK.to_string()) } else if ours { before.clone() } else { None };
            if let Some(value) = wanted.filter(|w| *w != now) {
                match scheme.set(&value) {
                    Ok(()) => changed.push("Desktop colour scheme".into()),
                    Err(reason) => {
                        changed.push(format!("Desktop colour scheme skipped: {reason}"));
                        return save(home, &prefs_state, &map).map(|_| changed);
                    }
                }
            }
            if dark {
                map.insert(SCHEME.into(), json!({"before": before, "after": DARK}));
            } else {
                map.remove(SCHEME);
            }
        }
    }
    if map.is_empty() && prefs_state.bytes.is_none() {
        return Ok(changed);
    }
    save(home, &prefs_state, &map)?;
    Ok(changed)
}
