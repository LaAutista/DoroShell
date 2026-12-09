// SPDX-License-Identifier: GPL-2.0-or-later
use crate::edits::{rc2_value, read_value, set_value};
use crate::palette::{edits, edits_with, Edit, PRESETS, WM_THEME};
use crate::{b64, unb64, Res};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const RECEIPT: &str = ".local/state/doroshell/theme.json";
const PENDING: &str = ".local/state/doroshell/theme-native-pending.json";
const LOCK: &str = ".local/state/doroshell/theme.lock";
const FILE_LIMIT: usize = 16 * 1024 * 1024;
const PENDING_LIMIT: usize = 64 * 1024 * 1024;
const INVENTORY: &str = "Unexpected inventory in theme record.";

/// The window manager's selected theme, kept outside the file transaction.
pub trait Wm {
    /// `Err` means the setting cannot be reached; `Ok(None)` that it is unset.
    fn get(&self) -> Res<Option<String>>;
    fn set(&self, theme: Option<&str>) -> Res<()>;
}

pub const NO_XFCONF: &str = "xfconf-query is not available";
const OTHER_SESSION: &str = "the Xfconf service on this session bus belongs to another home";

impl Xfconf {
    fn query(args: &[&str]) -> Res<std::process::Output> {
        Command::new("xfconf-query")
            .args(["-c", "xfwm4", "-p", "/general/theme"])
            .args(args)
            // The "does not exist" answer below is matched in the untranslated form.
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .map_err(|_| NO_XFCONF.to_string())
    }
}
/// The configuration directory of the process that owns org.xfce.Xfconf on this session bus.
pub(crate) fn daemon_config(name: &str) -> Option<PathBuf> {
    let out = Command::new("gdbus")
        .args(["call", "--session", "--dest", "org.freedesktop.DBus", "--object-path", "/org/freedesktop/DBus"])
        .args(["--method", "org.freedesktop.DBus.GetConnectionUnixProcessID", name])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let pid: String = String::from_utf8_lossy(&out.stdout).chars().filter(char::is_ascii_digit).skip(2).collect(); // "(uint32 N,)"
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    config_dir(environ.split(|b| *b == 0).filter_map(|v| std::str::from_utf8(v).ok()))
}

/// The panel reads its stylesheet only at start, so a theme change restarts it in this home's LXQt session.
pub fn restart_panel(home: &str) {
    let clean = |p: &Path| p.components().collect::<PathBuf>();
    if daemon_config("org.lxqt.session").map(|p| clean(&p)) != Some(clean(&Path::new(home).join(".config"))) {
        return;
    }
    for method in ["stopModule", "startModule"] {
        let _ = Command::new("gdbus")
            .args(["call", "--session", "--dest", "org.lxqt.session", "--object-path", "/LXQtSession"])
            .args(["--method", &format!("org.lxqt.session.{method}"), "lxqt-panel.desktop"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .status();
        std::thread::sleep(std::time::Duration::from_millis(800));
    }
}

pub fn config_dir<'a>(environ: impl Iterator<Item = &'a str>) -> Option<PathBuf> {
    let (mut home, mut config) = (None, None);
    for entry in environ {
        match entry.split_once('=') {
            Some(("HOME", v)) => home = Some(v),
            Some(("XDG_CONFIG_HOME", v)) if !v.is_empty() => config = Some(v),
            _ => {}
        }
    }
    config.map(PathBuf::from).or_else(|| home.map(|h| Path::new(h).join(".config")))
}

pub struct Xfconf(pub String);
impl Wm for Xfconf {
    fn get(&self) -> Res<Option<String>> {
        let out = Self::query(&[])?;
        // The query above started the daemon if needed; a bus from another profile must not be changed.
        let clean = |p: &Path| p.components().collect::<PathBuf>();
        if daemon_config("org.xfce.Xfconf").map(|p| clean(&p)) != Some(clean(&Path::new(&self.0).join(".config"))) {
            return Err(OTHER_SESSION.into());
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_end().to_string();
        if out.status.success() {
            Ok(Some(text(&out.stdout)))
        } else if text(&out.stderr).contains("does not exist") {
            Ok(None)
        } else {
            Err(format!("xfconf-query failed: {}", text(&out.stderr)))
        }
    }
    fn set(&self, theme: Option<&str>) -> Res<()> {
        let out = match theme {
            Some(name) => Self::query(&["-n", "-t", "string", "-s", name])?,
            None => Self::query(&["-r"])?,
        };
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("Could not select the Xfwm4 theme: {}", String::from_utf8_lossy(&out.stderr).trim_end()))
        }
    }
}

#[derive(Clone, Debug)]
pub struct State {
    pub bytes: Option<Vec<u8>>,
    pub mode: u32,
}
impl Default for State {
    fn default() -> Self {
        State { bytes: None, mode: 0o644 }
    }
}
impl PartialEq for State {
    fn eq(&self, b: &State) -> bool {
        self.bytes == b.bytes && (self.bytes.is_none() || self.mode == b.mode)
    }
}
impl State {
    pub fn json(&self) -> Value {
        json!({"data": self.bytes.as_deref().map(b64), "mode": self.mode})
    }
    fn parse(v: &Value) -> Res<State> {
        let mode = v.get("mode").and_then(Value::as_f64).filter(|m| m.fract() == 0.0 && (0.0..=511.0).contains(m));
        match (mode, v.get("data")) {
            (Some(mode), Some(Value::Null)) => Ok(State { bytes: None, mode: mode as u32 }),
            (Some(mode), Some(Value::String(data))) => {
                Ok(State { bytes: Some(unb64(data).ok_or("Invalid theme backup encoding.")?), mode: mode as u32 })
            }
            _ => Err("Invalid theme backup.".into()),
        }
    }
}

fn path(home: &str, rel: &str) -> Res<String> {
    let link = |p: &str| fs::symlink_metadata(p).is_ok_and(|m| m.is_symlink());
    if !home.starts_with('/') || link(home) {
        return Err("Unsafe home directory.".into());
    }
    let mut next = home.to_string();
    for part in rel.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err("Invalid theme path.".into());
        }
        next = format!("{next}/{part}");
        if link(&next) {
            return Err(format!("Refusing a symbolic link: {next}"));
        }
    }
    Ok(next)
}

pub(crate) fn read(home: &str, rel: &str) -> Res<State> {
    let name = path(home, rel)?;
    let mut f = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&name) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(_) => return Err(format!("Cannot read {name}")),
    };
    let limit = if rel == PENDING { PENDING_LIMIT } else { FILE_LIMIT };
    let st = f.metadata().map_err(|_| format!("Unsupported theme file: {name}"))?;
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    if !st.is_file() || st.uid() != uid || st.mode() & 0o7000 != 0 || st.len() > limit as u64 {
        return Err(format!("Unsupported theme file: {name}"));
    }
    let mut bytes = Vec::new();
    let done = (&mut f).take(limit as u64 + 1).read_to_end(&mut bytes).is_ok();
    let stable = f.metadata().is_ok_and(|after| (after.mtime(), after.mtime_nsec()) == (st.mtime(), st.mtime_nsec()));
    if !done || bytes.len() as u64 != st.len() || !stable {
        return Err(format!("Concurrent change: {name}"));
    }
    Ok(State { bytes: Some(bytes), mode: st.mode() & 0o777 })
}

pub(crate) fn write(home: &str, rel: &str, from: &State, to: &State) -> Res<()> {
    let name = path(home, rel)?;
    if read(home, rel)? != *from {
        return Err(format!("Concurrent theme edit: {name}"));
    }
    if from == to {
        return Ok(());
    }
    let Some(bytes) = &to.bytes else {
        return fs::remove_file(&name).map_err(|_| format!("Cannot remove {name}"));
    };
    let parent = name.rsplit_once('/').map_or("/", |p| p.0);
    fs::create_dir_all(parent).map_err(|_| "Cannot create theme directory.")?;
    // Same directory, so the rename is atomic; create_new refuses a planted link.
    let temp = format!("{name}.doroshell-{}.tmp", std::process::id());
    let _ = fs::remove_file(&temp);
    let commit = || -> std::io::Result<bool> {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        f.set_permissions(fs::Permissions::from_mode(to.mode))?;
        f.write_all(bytes)?;
        f.sync_all()?;
        if read(home, rel).ok().as_ref() != Some(from) {
            return Ok(false);
        }
        fs::rename(&temp, &name)?;
        Ok(true)
    };
    if !matches!(commit(), Ok(true)) {
        let _ = fs::remove_file(&temp);
        return Err(format!("Could not commit theme file: {name}"));
    }
    Ok(())
}

pub(crate) fn lock(home: &str) -> Res<File> {
    let name = path(home, LOCK)?;
    fs::create_dir_all(name.rsplit_once('/').map_or("/", |p| p.0))
        .map_err(|_| "Cannot create the theme state directory.")?;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&name)
        .map_err(|_| "Could not open theme lock.")?;
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let valid = f.metadata().is_ok_and(|st| st.is_file() && st.uid() == uid);
    if !valid || f.try_lock().is_err() {
        return Err("Theme settings are busy or the lock file is invalid.".into());
    }
    Ok(f)
}

pub type States = BTreeMap<String, State>;

pub fn serialize(states: &States) -> Value {
    Value::Object(states.iter().map(|(name, state)| (name.clone(), state.json())).collect())
}

fn parse_states(v: Option<&Value>, names: &BTreeSet<String>) -> Res<States> {
    let empty = Map::new();
    let o = v.and_then(Value::as_object).unwrap_or(&empty);
    if o.keys().cloned().collect::<BTreeSet<_>>() != *names {
        return Err(INVENTORY.into());
    }
    o.iter().map(|(name, state)| Ok((name.clone(), State::parse(state)?))).collect()
}

fn object(bytes: &[u8]) -> Res<Map<String, Value>> {
    match serde_json::from_slice(bytes) {
        Ok(Value::Object(o)) => Ok(o),
        _ => Err("Invalid theme receipt.".into()),
    }
}

fn is(v: Option<&Value>, number: f64) -> bool {
    v.and_then(Value::as_f64) == Some(number)
}

fn preset_from(receipt: &Map<String, Value>) -> Res<String> {
    for e in receipt.get("edits").and_then(Value::as_array).into_iter().flatten() {
        let field = |name: &str| e.get(name).and_then(Value::as_str);
        if field("file") == Some(".config/doroshell/theme.conf") && field("key") == Some("name") && field("section") == Some("Theme") {
            return Ok(field("after").unwrap_or_default().to_string());
        }
    }
    Err("Missing theme selection in receipt.".into())
}

pub fn paths(list: &[Edit]) -> BTreeSet<String> {
    list.iter().map(|e| e.path.clone()).collect()
}

pub fn entries(list: &[Edit], backup: &States) -> Res<Value> {
    let mut all = Vec::new();
    for e in list {
        let before = read_value(e, backup[&e.path].bytes.as_deref())?;
        let mut record = json!({"after": e.desired, "before": before, "file": e.path, "kind": e.kind});
        if e.kind == "ini" {
            record["key"] = json!(e.key);
            record["section"] = json!(e.section);
        }
        all.push(record);
    }
    Ok(Value::Array(all))
}

pub fn image(list: &[Edit], mut backup: States, legacy: bool) -> Res<States> {
    for e in list {
        let state = backup.get_mut(&e.path).ok_or(INVENTORY)?;
        state.bytes = if legacy {
            rc2_value(e, state.bytes.as_deref(), &e.desired)?
        } else {
            set_value(e, state.bytes.as_deref(), Some(&e.desired))?
        };
    }
    Ok(backup)
}

struct Plan {
    result: States,
    manifest: State,
    /// The theme Xfwm4 should end on; `None` leaves the setting alone.
    wm: Option<Option<String>>,
    /// Whether this change involves the WM theme at all (for the "skipped" report).
    wm_wanted: bool,
}

/// A receipt written by the C++ version manages Openbox rather than Xfwm4.
fn legacy_receipt(receipt: &Map<String, Value>) -> bool {
    receipt.get("backup").is_some_and(|b| b.get(".config/openbox/rc.xml").is_some())
}

fn plan(preset: &str, restore: bool, from: &States, previous: &State, wm_from: Option<&Option<String>>, scale: f32, dark: bool) -> Res<Plan> {
    let wanted = edits_with(preset, false, scale, dark)?;
    let names = paths(&wanted);
    let state = |name: &str| from.get(name).ok_or(INVENTORY);
    let mut backup = States::new();
    for name in &names {
        backup.insert(name.clone(), state(name)?.clone());
    }
    let mut result = from.clone();
    let mut wm_record = None;
    if let Some(bytes) = &previous.bytes {
        if previous.mode != 0o600 {
            return Err("Unexpected permissions on the theme receipt.".into());
        }
        let prior = object(bytes)?;
        if prior.contains_key("version") && !is(prior.get("version"), 1.0) {
            return Err("Unsupported theme receipt version.".into());
        }
        let mut old = edits(&preset_from(&prior)?, legacy_receipt(&prior), 1.0)?;
        // Stylesheets and palettes changed between releases: what an older release installed is what the receipt says it installed.
        let recorded = prior.get("edits").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        for (e, record) in old.iter_mut().zip(recorded).filter(|(e, _)| e.kind != "obtheme") {
            if let Some(after) = record.get("after").and_then(Value::as_str) {
                e.desired = after.to_string();
            }
        }
        let old_names = paths(&old);
        let old_backup = parse_states(prior.get("backup"), &old_names)?;
        if Some(&entries(&old, &old_backup)?) != prior.get("edits") {
            return Err("Theme receipt differs from the supported RC2 or native inventory.".into());
        }
        // Openbox is no longer the window manager: a drifted Openbox file is left as found, not a reason to refuse.
        let mut drifted = BTreeSet::new();
        for e in &old {
            let now = state(&e.path)?;
            let retired = !names.contains(&e.path);
            let intact = now.bytes.is_some()
                && now.mode == old_backup[&e.path].mode
                && match read_value(e, now.bytes.as_deref()) {
                    Ok(value) => value.as_deref() == Some(&e.desired),
                    Err(_) if retired => false,
                    Err(err) => return Err(err),
                };
            if !intact && retired {
                drifted.insert(e.path.clone());
            } else if !intact {
                let key = if e.key.is_empty() { String::new() } else { format!(" / {}", e.key) };
                return Err(format!("Personal edit to a managed file or setting: {}{key}", e.path));
            }
        }
        for name in &names {
            if let Some(saved) = old_backup.get(name) {
                backup.insert(name.clone(), saved.clone());
            }
        }
        wm_record = prior.get("xfwm4").cloned();
        // An unchanged configuration can be restored byte-for-byte, including
        // ownership of absence, delimiters, blank sections, comments and file mode.
        let native = image(&old, old_backup.clone(), false)?;
        let legacy = image(&old, old_backup.clone(), true)?;
        for name in old_names.iter().filter(|n| (restore || !names.contains(*n)) && !drifted.contains(*n)) {
            if from[name] == native[name] || from[name] == legacy[name] {
                result.insert(name.clone(), old_backup[name].clone());
                continue;
            }
            for e in old.iter().filter(|e| e.path == *name) {
                let before = read_value(e, old_backup[name].bytes.as_deref())?;
                let current = result.get_mut(name).ok_or(INVENTORY)?;
                current.bytes = set_value(e, current.bytes.as_deref(), before.as_deref())?;
            }
        }
    } else if restore {
        return Ok(Plan { result, manifest: State::default(), wm: None, wm_wanted: false });
    }
    if restore {
        // Only undo a theme that is still ours; another choice is the user's.
        let ours = |r: &Value| wm_from.is_some_and(|now| now.as_deref() == r.get("after").and_then(Value::as_str));
        let wm = wm_record.as_ref().filter(|r| ours(r)).map(|r| r.get("before").and_then(Value::as_str).map(String::from));
        return Ok(Plan { result, manifest: State::default(), wm, wm_wanted: wm_record.is_some() });
    }
    for e in &wanted {
        let current = result.get_mut(&e.path).ok_or(INVENTORY)?;
        current.bytes = set_value(e, current.bytes.as_deref(), Some(&e.desired))?;
    }
    if wm_record.is_none() {
        wm_record = wm_from.map(|before| json!({"after": WM_THEME, "before": before}));
    }
    let mut manifest = json!({"backup": serialize(&backup), "edits": entries(&wanted, &backup)?, "version": 1});
    if let Some(record) = &wm_record {
        manifest["xfwm4"] = record.clone();
    }
    Ok(Plan {
        result,
        manifest: State { bytes: Some(manifest.to_string().into_bytes()), mode: 0o600 },
        wm: wm_record.map(|_| Some(WM_THEME.to_string())),
        wm_wanted: true,
    })
}

/// The theme records live under the home directory, so a relocated configuration cannot be managed.
pub fn layout(home: &str, config_home: Option<&str>) -> Res<()> {
    let clean = |p: &str| std::path::Path::new(p).components().collect::<std::path::PathBuf>();
    match config_home {
        Some(config) if !config.is_empty() && clean(config) != clean(&format!("{home}/.config")) => {
            Err("Theme settings require the standard home configuration directory.".into())
        }
        _ => Ok(()),
    }
}

pub fn status(home: &str) -> Res<Value> {
    let e = Edit {
        path: ".config/doroshell/theme.conf".into(),
        kind: "ini",
        section: "Theme".into(),
        key: "name".into(),
        desired: String::new(),
    };
    let selected = read_value(&e, read(home, &e.path)?.bytes.as_deref())?;
    Ok(json!({
        "managed": read(home, RECEIPT)?.bytes.is_some(),
        "pending": read(home, PENDING)?.bytes.is_some(),
        "preset": selected.unwrap_or_else(|| "windows".into()),
        "apps": if crate::appearance::dark_apps(home) { "dark" } else { "light" },
    }))
}

/// The UI scale saved by doroshell-display (100% when unset or unreadable).
pub fn ui_scale(home: &str) -> f32 {
    let saved = fs::read(format!("{home}/.config/doroshell/display.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let percent = saved.and_then(|v| v.get("scale")?.as_i64()).filter(|p| (100..=300).contains(p) && p % 25 == 0);
    percent.unwrap_or(100) as f32 / 100.0
}

pub fn change(home: &str, preset: &str, preview: bool, restore: bool, wm: &dyn Wm) -> Res<Vec<String>> {
    let _lock = if preview { None } else { Some(lock(home)?) };
    change_locked(home, preset, preview, restore, wm)
}

/// `change` for a caller that already holds the theme lock (a preview needs none).
pub fn change_locked(home: &str, preset: &str, preview: bool, restore: bool, wm: &dyn Wm) -> Res<Vec<String>> {
    let new_names = paths(&edits(preset, false, 1.0)?);
    let old_names = paths(&edits(preset, true, 1.0)?);
    let union: BTreeSet<String> = new_names.union(&old_names).cloned().collect();
    // The installer is mid-way through exchanging releases and owns the receipt until it finishes.
    if !preview && fs::symlink_metadata(format!("{home}/.local/state/doroshell-native/theme-handoff.json")).is_ok() {
        return Err("A DoroShell update is in progress. Finish or recover it before changing the theme.".into());
    }
    let mut journal = read(home, PENDING)?;
    let manifest = read(home, RECEIPT)?;
    let mut original_manifest = manifest.clone();
    let wm_now = wm.get();
    let mut wm_from = wm_now.clone().ok();
    let mut history = Map::new();
    let mut from = States::new();
    // A journal left by the C++ version lists the Openbox inventory only.
    let mut upgrade = false;
    let names = if let Some(bytes) = &journal.bytes {
        history = object(bytes)?;
        let saved = history.get("preset").and_then(Value::as_str).unwrap_or_default().to_string();
        let resumed = history.get("restore").and_then(Value::as_bool);
        if journal.mode != 0o600 || !is(history.get("version"), 1.0) || resumed.is_none() || !PRESETS.contains(&saved.as_str()) {
            return Err("Invalid pending theme transaction.".into());
        }
        if resumed != Some(restore) || saved != preset {
            let how = if resumed == Some(true) { "--restore".to_string() } else { format!("--apply {saved}") };
            return Err(format!("Resume the pending change with doroshell-theme {how}"));
        }
        let files = history.get("files").and_then(Value::as_object);
        let keys: BTreeSet<String> = files.into_iter().flat_map(|o| o.keys().cloned()).collect();
        upgrade = keys == old_names;
        if !upgrade && keys != new_names && keys != union {
            return Err(INVENTORY.into());
        }
        from = parse_states(history.get("files"), &keys)?;
        original_manifest = State::parse(history.get("receipt").unwrap_or(&Value::Null))?;
        if let Some(saved) = history.get("xfwm4") {
            wm_from = Some(saved.get("before").and_then(Value::as_str).map(String::from));
        }
        if upgrade { union } else { keys }
    } else if manifest.bytes.as_deref().and_then(|b| object(b).ok()).is_some_and(|r| legacy_receipt(&r)) {
        union
    } else {
        new_names.clone()
    };
    let mut current = States::new();
    for name in &names {
        current.insert(name.clone(), read(home, name)?);
    }
    let fresh = journal.bytes.is_none();
    if fresh || upgrade {
        for name in &names {
            from.entry(name.clone()).or_insert_with(|| current[name].clone());
        }
        if fresh {
            history.insert("preset".into(), json!(preset));
            history.insert("receipt".into(), manifest.json());
            history.insert("restore".into(), json!(restore));
            history.insert("version".into(), json!(1));
        }
        history.insert("files".into(), serialize(&from));
        if let Some(before) = &wm_from {
            history.insert("xfwm4".into(), json!({"before": before}));
        }
    }
    let target = plan(preset, restore, &from, &original_manifest, wm_from.as_ref(), ui_scale(home), crate::appearance::dark_apps(home))?;
    // Dropping the receipt now would leave a running Xfwm4 on a theme that is about to be deleted, with nothing left to undo it.
    if let (true, true, Err(reason)) = (restore, target.wm_wanted, &wm_now) {
        if reason != NO_XFCONF {
            return Err(format!("The Xfwm4 theme cannot be restored now ({reason}). Nothing was changed; run doroshell-theme --restore inside the desktop session."));
        }
    }
    let size = |s: &State| s.bytes.as_ref().map_or(0, Vec::len);
    if size(&target.manifest) > FILE_LIMIT || target.result.values().any(|s| size(s) > FILE_LIMIT) {
        return Err("Theme output exceeds the supported size limit.".into());
    }
    if manifest != original_manifest && manifest != target.manifest {
        return Err("Theme receipt changed during the transaction.".into());
    }
    // What the interrupted C++ run may already have written to the Openbox files.
    let cxx = if names.len() > new_names.len() && !restore {
        image(&edits(preset, true, 1.0)?, from.clone(), false).unwrap_or_default()
    } else {
        States::new()
    };
    let mut summary = Vec::new();
    for name in &names {
        let now = &current[name];
        if *now != from[name] && *now != target.result[name] && cxx.get(name) != Some(now) {
            return Err(format!("Concurrent theme edit: {name}"));
        }
        if *now != target.result[name] {
            summary.push(name.clone());
        }
    }
    let wm_change = matches!((&wm_now, &target.wm), (Ok(now), Some(wanted)) if now != wanted);
    // Xfwm4 only rereads a theme when its name changes, so a new palette under the same name needs a nudge.
    let reload = !restore
        && !wm_change
        && target.wm.is_some()
        && wm_now.as_ref().ok() == target.wm.as_ref()
        && summary.iter().any(|name| name.contains("/xfwm4/"));
    if wm_change {
        summary.push("Xfwm4 theme".into());
    }
    let skipped = match &wm_now {
        Err(reason) if target.wm_wanted => Some(format!("Xfwm4 theme skipped: {reason}")),
        _ => None,
    };
    if summary.is_empty() && manifest == target.manifest && fresh {
        summary.push("Theme settings already match.".into());
        summary.extend(skipped);
        return Ok(summary);
    }
    if summary.is_empty() {
        summary.push("Theme receipt".into());
    }
    summary.extend(skipped);
    if preview {
        return Ok(summary);
    }
    if fresh || upgrade {
        let data = Value::Object(history).to_string().into_bytes();
        if data.len() > PENDING_LIMIT {
            return Err("Theme transaction exceeds the backup size limit.".into());
        }
        let next = State { bytes: Some(data), mode: 0o600 };
        write(home, PENDING, &journal, &next)?;
        journal = next;
    }
    for name in &names {
        write(home, name, &current[name], &target.result[name])?;
    }
    for name in &names {
        if read(home, name)? != target.result[name] {
            return Err(format!("Theme file changed before completion: {name}"));
        }
    }
    if let (true, Some(wanted)) = (wm_change || reload, &target.wm) {
        if reload {
            wm.set(None)?;
        }
        wm.set(wanted.as_deref())?;
    }
    write(home, RECEIPT, &manifest, &target.manifest)?;
    write(home, PENDING, &journal, &State::default())?;
    Ok(summary)
}
