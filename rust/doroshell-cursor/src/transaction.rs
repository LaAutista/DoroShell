// SPDX-License-Identifier: GPL-2.0-or-later
//! Install, re-apply and restore the cursor theme with a journal, so an interrupted run can be finished or undone.
use crate::{art, generate::{generate, ALIASES}};
use base64::{engine::general_purpose::STANDARD, Engine};
use rustix::fs::OFlags;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
};

const ROOT: &str = ".icons/DoroShell-Loading/";
const SESSION: &str = ".config/lxqt/session.conf";
const PARENT_THEME: &str = ".icons/default/index.theme";
const XRESOURCES: &str = ".Xresources";
const RECEIPT: &str = ".local/state/lxqt-comfort/cursor-install.json";
const THEME: &str = "DoroShell-Loading";

pub enum Art {
    Spinner,
    Bundled(&'static [u8]),
    File(PathBuf),
}

/// A file's bytes and permission bits; `data` None means the file does not exist.
#[derive(Clone)]
struct State {
    data: Option<Vec<u8>>,
    mode: u32,
}
impl State {
    fn new(data: Vec<u8>) -> Self {
        State { data: Some(data), mode: 0o644 }
    }
}
impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data && (self.data.is_none() || self.mode == other.mode)
    }
}

pub fn sha256(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hash(state: &State) -> Value {
    state.data.as_deref().map_or(Value::Null, |data| Value::String(sha256(data)))
}

/// Resolve `.` and `..` without touching the disk, as QDir::cleanPath does.
pub fn clean(path: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in Path::new(path).components() {
        match part {
            Component::ParentDir if matches!(out.components().next_back(), Some(Component::Normal(_))) => drop(out.pop()),
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

fn path(home: &Path, relative: &str) -> Result<PathBuf, String> {
    let owned = fs::metadata(home).is_ok_and(|m| m.uid() == rustix::process::getuid().as_raw());
    if !home.is_absolute() || !fs::canonicalize(home).is_ok_and(|real| real == home) || !owned {
        return Err("Use an existing, canonical home owned by your account.".into());
    }
    let mut p = home.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err("Invalid cursor file path.".into());
        }
        p.push(part);
        if fs::symlink_metadata(&p).is_ok_and(|m| m.is_symlink()) {
            return Err(format!("Refusing a symlink: {}", p.display()));
        }
    }
    Ok(p)
}

fn read(home: &Path, relative: &str) -> Result<State, String> {
    let p = path(home, relative)?;
    let mut file = match OpenOptions::new().read(true).custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32).open(&p) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(State { data: None, mode: 0o644 }),
        Err(_) => return Err(format!("Cannot read {}", p.display())),
    };
    let cap: u64 = if relative == RECEIPT { 240 } else { 64 } * 1024 * 1024;
    let before = file.metadata().ok().filter(|m| m.is_file() && m.uid() == rustix::process::getuid().as_raw() && m.mode() & 0o7000 == 0 && m.len() <= cap);
    let before = before.ok_or_else(|| format!("Unsupported cursor file: {}", p.display()))?;
    let mut bytes = Vec::new();
    let complete = (&mut file).take(cap + 1).read_to_end(&mut bytes).is_ok() && bytes.len() as u64 == before.len();
    if !complete || !file.metadata().is_ok_and(|after| (after.mtime(), after.mtime_nsec()) == (before.mtime(), before.mtime_nsec())) {
        return Err(format!("Cursor file changed while reading: {}", p.display()));
    }
    Ok(State { data: Some(bytes), mode: before.mode() & 0o777 })
}

/// Replace `expected` with `wanted` atomically; refuse if the file is no longer what this run read.
fn write(home: &Path, relative: &str, expected: &State, wanted: &State) -> Result<(), String> {
    if read(home, relative)? != *expected {
        return Err(format!("Cursor file changed during apply: {relative}"));
    }
    if expected == wanted {
        return Ok(());
    }
    let p = path(home, relative)?;
    let Some(data) = &wanted.data else {
        return fs::remove_file(&p).map_err(|_| format!("Cannot remove {}", p.display()));
    };
    let (directory, name) = (p.parent().unwrap(), p.file_name().unwrap().to_string_lossy());
    fs::create_dir_all(directory).map_err(|_| "Cannot create cursor directory.")?;
    let temporary = directory.join(format!(".{name}.doroshell-{}.tmp", std::process::id()));
    fs::remove_file(&temporary).ok();
    let save = || -> Result<(), String> {
        let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary).map_err(|e| e.to_string())?;
        file.set_permissions(fs::Permissions::from_mode(wanted.mode)).and_then(|_| file.write_all(data)).and_then(|_| file.sync_all()).map_err(|e| e.to_string())?;
        if read(home, relative)? != *expected {
            return Err("changed".into());
        }
        fs::rename(&temporary, &p).map_err(|e| e.to_string())
    };
    save().map_err(|_| {
        fs::remove_file(&temporary).ok();
        format!("Could not save {}", p.display())
    })
}

fn lock(home: &Path) -> Result<File, String> {
    let p = path(home, ".local/state/doroshell/cursor.lock")?;
    fs::create_dir_all(p.parent().unwrap()).map_err(|_| "Cannot create cursor state directory.")?;
    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    let file = OpenOptions::new().read(true).write(true).create(true).mode(0o600).custom_flags(flags).open(&p).ok();
    let file = file.filter(|f| f.metadata().is_ok_and(|m| m.is_file() && m.uid() == rustix::process::getuid().as_raw()) && f.try_lock().is_ok());
    file.ok_or_else(|| "Cursor operation is busy or lock is invalid.".into())
}

fn names() -> BTreeSet<String> {
    let mut paths: BTreeSet<String> = [format!("{ROOT}index.theme"), SESSION.into(), PARENT_THEME.into(), XRESOURCES.into()].into();
    for (name, aliases) in ALIASES {
        paths.extend([name].iter().chain(aliases).map(|n| format!("{ROOT}cursors/{n}")));
    }
    paths
}

struct Backup {
    before: State,
    installed: Value,
    /// Digest and mode the file had when an apply started, kept until that apply finishes.
    pending: Option<(Value, Option<u32>)>,
}

/// An integer mode, as QJsonValue::toInt reads it.
fn mode(value: Option<&Value>) -> Option<u32> {
    let number = value?.as_f64()?;
    (number.fract() == 0.0 && (0.0..=511.0).contains(&number)).then_some(number as u32)
}

fn digest_or_null(value: &Value) -> bool {
    value.is_null() || value.as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn validate(record: &Map<String, Value>) -> Result<Backup, String> {
    let bad = || "Invalid cursor receipt.".to_string();
    let permissions = mode(record.get("mode")).ok_or_else(bad)?;
    let bytes = record.get("before").filter(|v| v.is_null() || v.is_string()).ok_or_else(bad)?;
    let installed = record.get("installed").filter(|v| digest_or_null(v)).ok_or_else(bad)?.clone();
    let pending = match (record.get("pending_from"), record.get("pending_mode")) {
        (None, None) => None,
        (Some(from), Some(prior)) if from.is_null() && prior.is_null() => Some((Value::Null, None)),
        (Some(from), Some(prior)) if from.is_string() && digest_or_null(from) => Some((from.clone(), Some(mode(Some(prior)).ok_or_else(bad)?))),
        _ => return Err(bad()),
    };
    let data = match bytes.as_str() {
        Some(text) => Some(STANDARD.decode(text).ok().filter(|d| d.len() <= 64 * 1024 * 1024).ok_or("Invalid cursor backup data.")?),
        None => None,
    };
    Ok(Backup { before: State { data, mode: permissions }, installed, pending })
}

/// Compact JSON with sorted keys and integral numbers, byte-for-byte what QJsonDocument writes.
fn compact(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut items: Vec<_> = map.iter().collect();
            items.sort_by_key(|(key, _)| key.as_str());
            format!("{{{}}}", items.iter().map(|(key, item)| format!("{}:{}", Value::from(key.as_str()), compact(item))).collect::<Vec<_>>().join(","))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(compact).collect::<Vec<_>>().join(",")),
        Value::Number(n) if n.is_f64() && n.as_f64().is_some_and(|f| f.fract() == 0.0 && f.abs() < 9e15) => format!("{}", n.as_f64().unwrap() as i64),
        other => other.to_string(),
    }
}

fn text(data: &Option<Vec<u8>>, what: &str) -> Result<String, String> {
    String::from_utf8(data.clone().unwrap_or_default()).map_err(|_| format!("Invalid UTF-8 {what}."))
}

fn set_ini(data: &Option<Vec<u8>>, section: &str, key: &str, value: &str) -> Result<Vec<u8>, String> {
    let content = text(data, "settings")?;
    let lines: Vec<&str> = content.split('\n').collect();
    let (mut inside, mut seen, mut written) = (false, false, false);
    let mut output = String::new();
    let item = format!("{key}={value}\n");
    for (i, raw) in lines.iter().enumerate() {
        let stripped = raw.trim();
        if stripped.starts_with('[') && stripped.ends_with(']') {
            if inside && !written {
                output += &item;
                written = true;
            }
            inside = stripped == format!("[{section}]");
            if inside && seen {
                return Err("Duplicate cursor settings section.".into());
            }
            seen |= inside;
        } else if inside && stripped.split_once('=').is_some_and(|(name, _)| name.trim() == key) {
            if written {
                return Err("Duplicate cursor setting.".into());
            }
            output += &item;
            written = true;
            continue;
        }
        if i < lines.len() - 1 || !raw.is_empty() {
            output += raw;
            output.push('\n');
        }
    }
    if !seen {
        if !output.is_empty() && !output.ends_with("\n\n") {
            output.push('\n');
        }
        output += &format!("[{section}]\n");
    }
    if !written {
        output += &item;
    }
    Ok(output.into_bytes())
}

fn set_xresources(data: &Option<Vec<u8>>) -> Result<Vec<u8>, String> {
    let mut content = text(data, "Xresources")?;
    let desired = format!("Xcursor.theme: {THEME}");
    let mut found = false;
    let lines: Vec<String> = content
        .split('\n')
        .map(|line| match line.strip_prefix("Xcursor.theme").map(|rest| rest.trim_start_matches([' ', '\t'])) {
            Some(rest) if rest.starts_with(':') => {
                found = true;
                // A carriage return and what follows stay, as with the C++ pattern [^\r\n]*.
                format!("{desired}{}", line.find('\r').map_or("", |at| &line[at..]))
            }
            _ => line.to_string(),
        })
        .collect();
    if found {
        content = lines.join("\n");
    } else {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content += &format!("{desired}\n");
    }
    Ok(content.into_bytes())
}

fn base_name_ok(name: &str) -> bool {
    let word = |c: char| c.is_alphabetic() || c.is_numeric() || "_+ -".contains(c);
    name != THEME && name.chars().count() <= 128 && name.chars().next().is_some_and(word) && name.chars().all(|c| word(c) || c == '.')
}

/// Plan (neither flag), apply or restore. Returns the lines to print.
pub fn change(home: &Path, image: &Art, base: &str, pink: bool, apply: bool, restore: bool) -> Result<Vec<String>, String> {
    let allowed = names();
    let _lock = if apply || restore { Some(lock(home)?) } else { None };
    let original = read(home, RECEIPT)?;
    let mut manifest = Map::new();
    if let Some(data) = &original.data {
        manifest = serde_json::from_slice::<Value>(data).ok().and_then(|v| v.as_object().cloned()).filter(|o| !o.is_empty()).ok_or("Invalid cursor receipt.")?;
        for (name, record) in &manifest {
            validate(record.as_object().filter(|_| allowed.contains(name)).ok_or("Unexpected cursor receipt path.")?)?;
        }
        // The pink pointer is optional, so its files may be absent from a receipt.
        let optional: Vec<String> = ALIASES[2].1.iter().chain(&["default"]).map(|n| format!("{ROOT}cursors/{n}")).collect();
        if allowed.iter().any(|n| !optional.contains(n) && !manifest.contains_key(n)) {
            return Err("Incomplete cursor receipt.".into());
        }
    }
    if restore && manifest.is_empty() {
        return Ok(vec!["No managed cursor theme.".into()]);
    }
    let base_name = clean(base).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !restore && !base_name_ok(&base_name) {
        return Err("Invalid inherited cursor theme name.".into());
    }
    let (mut current, mut target) = (BTreeMap::new(), BTreeMap::new());
    for name in &allowed {
        if !restore || manifest.contains_key(name) {
            current.insert(name.clone(), read(home, name)?);
        }
    }
    if !restore {
        let bytes = match image {
            Art::Spinner => None,
            Art::Bundled(bytes) => Some(bytes.to_vec()),
            Art::File(file) => Some(art::read_file(file)?),
        };
        let cursors = generate(bytes.as_deref(), base, pink)?;
        for (name, aliases) in ALIASES {
            for alias in [name].iter().chain(aliases).filter(|_| cursors.contains_key(name)) {
                target.insert(format!("{ROOT}cursors/{alias}"), State::new(cursors[name].clone()));
            }
        }
        target.insert(format!("{ROOT}index.theme"), State::new(format!("[Icon Theme]\nName=DoroShell Loading\nComment=Personal animated loading cursors\nInherits={base_name}\n").into_bytes()));
        target.insert(SESSION.into(), State::new(set_ini(&current[SESSION].data, "Mouse", "cursor_theme", THEME)?));
        target.insert(PARENT_THEME.into(), State::new(set_ini(&current[PARENT_THEME].data, "Icon Theme", "Inherits", THEME)?));
        target.insert(XRESOURCES.into(), State::new(set_xresources(&current[XRESOURCES].data)?));
    }
    for (name, record) in &manifest {
        let backup = validate(record.as_object().unwrap())?;
        let now = &current[name];
        let digest = hash(now);
        let installed = backup.installed == digest && (digest.is_null() || now.mode == backup.before.mode);
        let pending_before = backup.pending.is_some_and(|(from, prior)| from == digest && (digest.is_null() || Some(now.mode) == prior));
        if !installed && !pending_before && !(restore && *now == backup.before) {
            return Err(format!("Edited managed cursor file: {name}"));
        }
        target.entry(name.clone()).or_insert(backup.before);
    }
    let (mut pending, mut finished, mut touched) = (manifest.clone(), Map::new(), Vec::new());
    for (name, wanted) in &mut target {
        let now = &current[name];
        let mut record = manifest.get(name).and_then(Value::as_object).cloned().unwrap_or_default();
        if record.is_empty() {
            record.insert("before".into(), now.data.as_deref().map_or(Value::Null, |d| STANDARD.encode(d).into()));
            record.insert("mode".into(), now.mode.into());
        }
        wanted.mode = mode(record.get("mode")).unwrap_or(0);
        if now != wanted {
            touched.push(name.clone());
        }
        record.insert("installed".into(), hash(wanted));
        record.remove("pending_from");
        record.remove("pending_mode");
        finished.insert(name.clone(), record.clone().into());
        record.insert("pending_from".into(), hash(now));
        record.insert("pending_mode".into(), if now.data.is_some() { now.mode.into() } else { Value::Null });
        pending.insert(name.clone(), record.into());
    }
    let matches = || vec!["Cursor already matches.".to_string()];
    if !restore && !apply {
        return Ok(if touched.is_empty() { matches() } else { touched });
    }
    let finished = compact(&finished.into());
    if !restore && touched.is_empty() && finished == compact(&manifest.into()) {
        return Ok(matches());
    }
    let mut journal = original.clone();
    if !restore {
        journal = State { data: Some(compact(&pending.into()).into_bytes()), mode: 0o600 };
        if journal.data.as_ref().unwrap().len() > 240 * 1024 * 1024 {
            return Err("Cursor receipt exceeds size limit.".into());
        }
        write(home, RECEIPT, &original, &journal)?;
    }
    for (name, wanted) in &target {
        write(home, name, &current[name], wanted)?;
    }
    for (name, wanted) in &target {
        if read(home, name)? != *wanted {
            return Err(format!("Cursor changed during finalization: {name}"));
        }
    }
    let done = if restore { State { data: None, mode: 0o600 } } else { State { data: Some(finished.into_bytes()), mode: 0o600 } };
    write(home, RECEIPT, &journal, &done)?;
    Ok(if touched.is_empty() { vec!["Cursor settings saved.".into()] } else { touched })
}

#[cfg(test)]
mod tests {
    use super::*;


    #[test]
    fn settings_edits() {
        let ini = |text: &str| String::from_utf8(set_ini(&Some(text.into()), "Mouse", "cursor_theme", "T").unwrap()).unwrap();
        assert_eq!(ini(""), "[Mouse]\ncursor_theme=T\n");
        assert_eq!(ini("[Mouse]\ncursor_theme = base\n[Other]\ncustom=yes\n"), "[Mouse]\ncursor_theme=T\n[Other]\ncustom=yes\n");
        assert_eq!(ini("[Mouse]\nsize=24\n[Other]\na=b"), "[Mouse]\nsize=24\ncursor_theme=T\n[Other]\na=b\n");
        assert_eq!(ini("[Other]\na=b\n"), "[Other]\na=b\n\n[Mouse]\ncursor_theme=T\n");
        assert!(set_ini(&Some("[Mouse]\n[Mouse]\n".into()), "Mouse", "k", "v").is_err());
        assert!(set_ini(&Some("[Mouse]\nk=1\nk=2\n".into()), "Mouse", "k", "v").is_err());
        let x = |text: &str| String::from_utf8(set_xresources(&Some(text.into())).unwrap()).unwrap();
        assert_eq!(x(""), "Xcursor.theme: DoroShell-Loading\n");
        assert_eq!(x("a: b"), "a: b\nXcursor.theme: DoroShell-Loading\n");
        assert_eq!(x("Xcursor.theme \t: old\r\nXcursor.themes: x\n"), "Xcursor.theme: DoroShell-Loading\r\nXcursor.themes: x\n");
    }

    #[test]
    fn receipt_text_and_names() {
        let value: Value = serde_json::from_str(r#"{"b":{"mode":420.0,"before":null},"a":"x\"/"}"#).unwrap();
        assert_eq!(compact(&value), r#"{"a":"x\"/","b":{"before":null,"mode":420}}"#);
        assert!(base_name_ok("breeze_cursors") && base_name_ok("Bibata Modern-1.0") && !base_name_ok(".hidden") && !base_name_ok("a\nb") && !base_name_ok(THEME) && !base_name_ok(""));
        assert_eq!(clean("/usr/share/icons/x/../breeze_cursors/./"), Path::new("/usr/share/icons/breeze_cursors"));
    }
}
