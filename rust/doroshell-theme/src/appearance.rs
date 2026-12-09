// SPDX-License-Identifier: GPL-2.0-or-later
//! Dark applications beyond the theme files: GTK's dark preference and the desktop colour scheme that the
//! settings portal hands to GTK 4, Electron, Flatpak and portal-aware Qt programs. Each value is recorded
//! with what it replaced, so light mode and removal put the user's own choice back.
use crate::edits::{read_value, set_value};
use crate::palette::Edit;
use crate::transaction::{daemon_config, read, write, State};
use crate::{b64, unb64, Res};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const PREFS: &str = ".config/doroshell/appearance.json";
const GTK: [&str; 2] = [".config/gtk-3.0/settings.ini", ".config/gtk-4.0/settings.ini"];
const SCHEME: &str = "colorScheme";
const DARK: &str = "prefer-dark";

/// The desktop colour scheme (GSettings org.gnome.desktop.interface color-scheme). `None` is unset: the default.
pub trait Scheme {
    fn get(&self) -> Res<Option<String>>;
    fn set(&self, value: Option<&str>) -> Res<()>;
}

const KEY: &str = "/org/gnome/desktop/interface/color-scheme";

pub struct GSettings(pub String);
impl Scheme for GSettings {
    fn get(&self) -> Res<Option<String>> {
        // dconf, not gsettings: only dconf tells an unset key from one set to the default.
        let out = Command::new("dconf").args(["read", KEY]).stdin(Stdio::null()).output().map_err(|_| "dconf is not available".to_string())?;
        if !out.status.success() {
            return Err(format!("dconf failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let value = String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string();
        Ok((!value.is_empty()).then_some(value))
    }
    fn set(&self, value: Option<&str>) -> Res<()> {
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
        let mut command = Command::new("gsettings");
        match value {
            Some(value) => command.args(["set", "org.gnome.desktop.interface", "color-scheme", value]),
            None => command.args(["reset", "org.gnome.desktop.interface", "color-scheme"]),
        };
        let out = command.stdin(Stdio::null()).output().map_err(|_| "gsettings is not available".to_string())?;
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

/// Save the application choice. The caller holds the theme lock.
pub fn choose_locked(home: &str, dark: bool) -> Res<()> {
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

/// What dark mode did to one GTK file: the file and mode before, the key's value before, and the file it wrote.
struct Record {
    before: Option<Vec<u8>>,
    mode: u32,
    value: Option<String>,
    after: Option<Vec<u8>>,
}

impl Record {
    fn parse(path: &str, v: &Value) -> Res<Record> {
        let bad = || format!("Invalid application appearance record for {path}.");
        let o = v.as_object().ok_or_else(bad)?;
        // null is an absent file; a missing field or bad text is a damaged record, never "absent".
        let bytes = |key: &str| match o.get(key) {
            Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => unb64(text).map(Some).ok_or_else(bad),
            _ => Err(bad()),
        };
        let before = bytes("before")?;
        let mode = o.get("mode").and_then(Value::as_u64).filter(|m| *m <= 0o7777).ok_or_else(bad)? as u32;
        let value = match o.get("value") {
            Some(Value::Null) => None,
            Some(Value::String(text)) => Some(text.clone()),
            None => read_value(&gtk_edit(path), before.as_deref())?, // written by 0.3.0 before "value" existed
            _ => return Err(bad()),
        };
        Ok(Record { before, mode, value, after: bytes("after")? })
    }
    fn json(&self) -> Value {
        json!({"before": self.before.as_deref().map(b64), "mode": self.mode, "value": self.value, "after": self.after.as_deref().map(b64)})
    }
    /// The file is still exactly what dark mode wrote.
    fn owns(&self, now: &State) -> bool {
        now.bytes == self.after && mode(now) == self.mode
    }
}

fn mode(state: &State) -> u32 {
    if state.bytes.is_some() { state.mode } else { 0o644 }
}

/// Make applications dark (`dark`) or give back what dark mode replaced; the caller holds the theme lock. Returns what changed and whether everything asked for was done
/// (false: the colour scheme could not be read or set).
pub fn sync_locked(home: &str, dark: bool, scheme: &dyn Scheme) -> Res<(Vec<String>, bool)> {
    let (prefs_state, mut map) = prefs(home)?;
    // Everything is read and checked before anything changes.
    let mut writes: Vec<(&str, State, State)> = Vec::new();
    for path in GTK {
        let now = read(home, path)?;
        let old = map.get(path).map(|v| Record::parse(path, v)).transpose()?;
        let edit = gtk_edit(path);
        let current = read_value(&edit, now.bytes.as_deref())?;
        if dark {
            let next = State { bytes: set_value(&edit, now.bytes.as_deref(), Some("true"))?, mode: mode(&now) };
            let record = match old {
                Some(r) if r.owns(&now) => r,
                // Edited since dark mode: the user's file, with the key as it was before dark mode.
                Some(r) => Record { before: set_value(&edit, now.bytes.as_deref(), r.value.as_deref())?, mode: mode(&now), value: r.value, after: next.bytes.clone() },
                None => Record { before: now.bytes.clone(), mode: mode(&now), value: current, after: next.bytes.clone() },
            };
            map.insert(path.into(), record.json());
            if next != now {
                writes.push((path, now, next));
            }
        } else if let Some(r) = old {
            map.remove(path);
            let back = if r.owns(&now) {
                Some(State { bytes: r.before, mode: r.mode })
            } else if current.as_deref() == Some("true") {
                // Edited since: only the key goes back; the user's other changes and mode stay.
                Some(State { bytes: set_value(&edit, now.bytes.as_deref(), r.value.as_deref())?, mode: mode(&now) })
            } else {
                None // the user set the key themselves
            };
            if let Some(back) = back.filter(|back| *back != now) {
                writes.push((path, now, back));
            }
        }
    }
    let recorded = match map.get(SCHEME) {
        Some(v) => Some(v.get("before").filter(|b| b.is_null() || b.is_string()).ok_or("Invalid application appearance record for the colour scheme.")?.as_str().map(String::from)),
        None => None,
    };
    let now = scheme.get();
    let mut complete = true;
    let mut changed = Vec::new();
    let mut scheme_change = None;
    match &now {
        Err(reason) => {
            if dark || recorded.is_some() {
                changed.push(format!("Desktop colour scheme skipped: {reason}"));
                complete = false;
            }
        }
        Ok(now) => {
            let ours = recorded.is_some() && now.as_deref() == Some(DARK);
            if dark {
                let before = if ours { recorded.clone().flatten() } else { now.clone() };
                map.insert(SCHEME.into(), json!({"before": before, "after": DARK}));
                if now.as_deref() != Some(DARK) {
                    scheme_change = Some(Some(DARK.to_string()));
                }
            } else {
                map.remove(SCHEME);
                if ours {
                    scheme_change = Some(recorded.clone().flatten());
                }
            }
        }
    }
    let save_now = |map: &Map<String, Value>| -> Res<()> {
        if map.is_empty() && prefs_state.bytes.is_none() {
            return Ok(());
        }
        save(home, &prefs_state, map)
    };
    // Dark: the records are saved before the files change, so an interrupted run can still be undone.
    // Light: the files go back first, so a failure keeps the records that undo them.
    if dark {
        save_now(&map)?;
    }
    for (path, now, next) in &writes {
        write(home, path, now, next)?;
        changed.push(path.to_string());
    }
    if let Some(value) = scheme_change {
        match scheme.set(value.as_deref()) {
            Ok(()) => changed.push("Desktop colour scheme".into()),
            Err(reason) => {
                changed.push(format!("Desktop colour scheme skipped: {reason}"));
                complete = false;
                if dark {
                    map.remove(SCHEME); // not done: a later run must still do it
                } else if let Some(v) = recorded.clone() {
                    map.insert(SCHEME.into(), json!({"before": v, "after": DARK})); // still ours to undo
                }
            }
        }
    }
    if !dark || !complete {
        let prefs_now = read(home, PREFS)?;
        if prefs_now.bytes.is_some() || !map.is_empty() {
            save(home, &prefs_now, &map)?;
        }
    }
    Ok((changed, complete))
}
