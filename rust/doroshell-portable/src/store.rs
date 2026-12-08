// SPDX-License-Identifier: GPL-2.0-or-later
//! The local Start settings directory: guarded reads, atomic writes, and a journalled import with one rollback point.
use crate::json::{decode, encode, Json, Res};
use crate::portable::{export_values, import_values, validate_local, Values, FILES, LIMIT};
use base64::Engine;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};

const UNDO: &str = "portable-settings-undo.json";
const PENDING: &str = ".portable-settings-pending.json";
const UNDO_LIMIT: usize = LIMIT * 10;
const JOURNAL_LIMIT: usize = LIMIT * 44;

/// A file's exact contents and permission bits; `bytes` is `None` when the file does not exist.
#[derive(Clone, Debug)]
pub struct State {
    pub bytes: Option<Vec<u8>>,
    pub mode: u32,
}
impl State {
    fn absent() -> State {
        State { bytes: None, mode: 0o600 }
    }
    fn private(bytes: Vec<u8>) -> State {
        State { bytes: Some(bytes), mode: 0o600 }
    }
}
impl PartialEq for State {
    fn eq(&self, other: &State) -> bool {
        self.bytes == other.bytes && (self.bytes.is_none() || self.mode == other.mode)
    }
}
#[derive(Clone, Debug)]
pub struct Change {
    pub before: State,
    pub after: State,
}
pub type Changes = BTreeMap<String, Change>;

fn cap(name: &str) -> usize {
    if name == UNDO { UNDO_LIMIT } else { LIMIT }
}

/// Make a path absolute against the working directory and resolve `.`, `..` and repeated slashes by text alone.
pub fn absolute(name: &str) -> Res<String> {
    let full = if name.starts_with('/') {
        name.to_string()
    } else {
        let here = std::env::current_dir().map_err(|_| "Cannot determine the working directory.")?;
        format!("{}/{name}", here.to_str().ok_or("Cannot determine the working directory.")?)
    };
    let mut parts = Vec::new();
    for part in full.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            _ => parts.push(part),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn safe(path: &str) -> Res<()> {
    if !path.starts_with('/') || absolute(path)? != path {
        return Err("Settings path must be absolute and normalized.".into());
    }
    for ancestor in std::path::Path::new(path).ancestors() {
        if fs::symlink_metadata(ancestor).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err("Symbolic links are not supported for settings files.".into());
        }
    }
    Ok(())
}

pub fn read(file: &str, cap: usize) -> Res<State> {
    safe(file)?;
    // O_NONBLOCK: a FIFO placed at the path must not hang the open.
    let opened = fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(file);
    let handle = match opened {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(State::absent()),
        Err(_) => return Err(format!("Cannot open {file}")),
    };
    let before = handle.metadata().map_err(|_| format!("Cannot read {file}"))?;
    if !before.is_file() || before.mode() & 0o7000 != 0 || before.len() > cap as u64 {
        return Err("Unsupported or oversized settings file.".into());
    }
    let mut data = Vec::new();
    let complete = (&handle).take(cap as u64 + 1).read_to_end(&mut data).is_ok() && data.len() as u64 == before.len();
    let unchanged = handle.metadata().is_ok_and(|after| after.mtime() == before.mtime() && after.mtime_nsec() == before.mtime_nsec());
    if !complete || !unchanged {
        return Err("Concurrent settings edit.".into());
    }
    Ok(State { bytes: Some(data), mode: before.mode() & 0o777 })
}

/// Replace `file` (expected to be `from`) with `to`, atomically, checking again just before the swap.
fn put(file: &str, from: &State, to: &State, cap: usize) -> Res<()> {
    if read(file, cap)? != *from {
        return Err("Settings changed after preview.".into());
    }
    if from == to {
        return Ok(());
    }
    let Some(bytes) = &to.bytes else {
        return fs::remove_file(file).map_err(|_| format!("Cannot remove {file}"));
    };
    if bytes.len() > cap {
        return Err("Settings exceed the size limit.".into());
    }
    let directory = file.rsplit_once('/').map_or("/", |(directory, _)| directory);
    fs::create_dir_all(if directory.is_empty() { "/" } else { directory }).map_err(|_| "Cannot create the settings directory.")?;
    let temporary = format!("{file}.{}.tmp", std::process::id());
    let written = (|| -> std::io::Result<bool> {
        let mut out = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&temporary)?;
        out.set_permissions(fs::Permissions::from_mode(to.mode))?;
        out.write_all(bytes)?;
        out.sync_all()?;
        if read(file, cap).ok().as_ref() != Some(from) {
            return Ok(false);
        }
        fs::rename(&temporary, file)?;
        Ok(true)
    })();
    if !matches!(written, Ok(true)) {
        let _ = fs::remove_file(&temporary);
        return Err(format!("Could not commit {file}"));
    }
    Ok(())
}

/// Exclusive advisory lock shared by every portable operation; released when dropped.
struct Lock(#[allow(dead_code)] fs::File);
impl Lock {
    fn new(base: &str) -> Res<Lock> {
        safe(base)?;
        fs::create_dir_all(base).map_err(|_| "Cannot create the settings directory.")?;
        let file = format!("{base}/.portable-settings.lock");
        safe(&file)?;
        let handle = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&file)
            .map_err(|_| "Cannot open the portable settings lock.")?;
        // SAFETY: getuid has no preconditions and cannot fail.
        let owner = unsafe { libc::getuid() };
        if !handle.metadata().is_ok_and(|m| m.is_file() && m.uid() == owner) || handle.try_lock().is_err() {
            return Err("Portable settings are busy or the lock file is invalid.".into());
        }
        Ok(Lock(handle))
    }
}

fn packed(state: &State) -> Json {
    let data = state.bytes.as_ref().map_or(Json::Null, |bytes| Json::Str(base64::engine::general_purpose::STANDARD.encode(bytes)));
    Json::object([("mode", Json::Int(state.mode as i64)), ("data", data)])
}

fn unpack(v: &Json, cap: usize, legacy: bool) -> Res<State> {
    let mut state = State::absent();
    let mut data = v;
    if !legacy {
        if v.keys() != ["data", "mode"] || !v.at("mode").in_range(0, 0o777) {
            return Err("Invalid rollback record.".into());
        }
        state.mode = v.at("mode").int() as u32;
        data = v.at("data");
    }
    if *data == Json::Null {
        return Ok(state);
    }
    if !data.is_string() {
        return Err("Invalid backup.".into());
    }
    match base64::engine::general_purpose::STANDARD.decode(data.text()) {
        Ok(bytes) if bytes.len() <= cap => state.bytes = Some(bytes),
        _ => return Err("Invalid or oversized rollback data.".into()),
    }
    Ok(state)
}

fn packed_changes(changes: &Changes) -> Json {
    Json::Object(
        changes
            .iter()
            .map(|(name, c)| (name.clone(), Json::object([("before", packed(&c.before)), ("after", packed(&c.after))])))
            .collect(),
    )
}

fn parse_changes(items: &Json, include_undo: bool, legacy: bool) -> Res<Changes> {
    if !items.is_object() || items.keys().is_empty() {
        return Err("Invalid rollback record.".into());
    }
    let mut out = Changes::new();
    for name in items.keys() {
        if !FILES.contains(&name) && !(include_undo && name == UNDO) {
            return Err("Unexpected rollback file.".into());
        }
        let item = items.at(name);
        if item.keys() != ["after", "before"] {
            return Err("Invalid rollback entry.".into());
        }
        let change = Change { before: unpack(item.at("before"), cap(name), legacy)?, after: unpack(item.at("after"), cap(name), legacy)? };
        if !include_undo {
            let Some(after) = &change.after.bytes else {
                return Err("Missing previous import output.".into());
            };
            if let Some(before) = &change.before.bytes {
                validate_local(name, &decode(before, LIMIT)?)?;
            }
            validate_local(name, &decode(after, LIMIT)?)?;
        }
        out.insert(name.to_string(), change);
    }
    Ok(out)
}

/// Move every file to its `after` (forward) or `before` state. `exact` refuses files already at the target;
/// otherwise those are accepted, so a half-finished operation can be completed or undone.
fn replay(base: &str, changes: &Changes, forward: bool, exact: bool) -> Res<()> {
    // The rollback record goes last: it is the proof for everything before it.
    let mut order: Vec<&String> = changes.keys().filter(|name| *name != UNDO).collect();
    order.extend(changes.keys().filter(|name| *name == UNDO));
    let mut steps = Vec::new();
    for name in order {
        let actual = read(&format!("{base}/{name}"), cap(name))?;
        let change = &changes[name];
        let (from, to) = if forward { (&change.before, &change.after) } else { (&change.after, &change.before) };
        if actual != *from && (exact || actual != *to) {
            return Err(format!("Settings changed since preview or import. Restore refused: {name}"));
        }
        steps.push((name, actual, to));
    }
    for (name, actual, to) in steps {
        put(&format!("{base}/{name}"), &actual, to, cap(name))?;
    }
    Ok(())
}

/// The changes that undo the import described by a rollback record.
fn restored(record: &[u8]) -> Res<Changes> {
    let doc = decode(record, UNDO_LIMIT)?;
    // The RC2 record had no envelope: file names at the top level and bare base64 strings.
    let legacy = !doc.has("version");
    if !legacy && (doc.keys() != ["changes", "version"] || !doc.at("version").in_range(2, 2)) {
        return Err("Invalid portable rollback record.".into());
    }
    let mut changes = parse_changes(if legacy { &doc } else { doc.at("changes") }, false, legacy)?;
    for change in changes.values_mut() {
        std::mem::swap(&mut change.before, &mut change.after);
    }
    Ok(changes)
}

pub struct Store {
    base: String,
}

impl Store {
    pub fn new(config: &str) -> Res<Store> {
        let base = absolute(&format!("{config}/lxqt-comfort"))?;
        safe(&base)?;
        Ok(Store { base })
    }

    fn snapshot(&self) -> Res<(BTreeMap<&'static str, State>, Values)> {
        let (mut states, mut local) = (BTreeMap::new(), Values::new());
        for name in FILES {
            let state = read(&format!("{}/{name}", self.base), LIMIT)?;
            if let Some(bytes) = &state.bytes {
                let value = decode(bytes, LIMIT)?;
                validate_local(name, &value)?;
                local.insert(name.to_string(), value);
            }
            states.insert(name, state);
        }
        Ok((states, local))
    }

    pub fn export_settings(&self) -> Res<Json> {
        export_values(&self.snapshot()?.1)
    }

    pub fn export_file(&self, name: &str, overwrite: bool) -> Res<()> {
        let out = absolute(name)?;
        if out == self.base || out.starts_with(&format!("{}/", self.base)) {
            return Err("Choose an export destination outside the local Start settings directory.".into());
        }
        let previous = read(&out, LIMIT)?;
        if previous.bytes.is_some() && !overwrite {
            return Err("Choose a new export file or confirm replacement in the dialog.".into());
        }
        put(&out, &previous, &State::private(encode(&self.export_settings()?)), LIMIT)
    }

    /// What importing `v` would change; writes nothing.
    pub fn plan(&self, v: &Json) -> Res<Changes> {
        let (states, local) = self.snapshot()?;
        let after = import_values(&local, v)?;
        let mut changes = Changes::new();
        for name in FILES {
            if local.get(name) == Some(&after[name]) {
                continue;
            }
            let bytes = encode(&after[name]);
            if bytes.len() > LIMIT {
                return Err("Updated preferences exceed the safe size limit.".into());
            }
            changes.insert(name.to_string(), Change { before: states[name].clone(), after: State::private(bytes) });
        }
        Ok(changes)
    }

    fn transaction(&self, changes: &Changes) -> Res<()> {
        let journal_path = format!("{}/{PENDING}", self.base);
        if read(&journal_path, JOURNAL_LIMIT)?.bytes.is_some() {
            return Err("An interrupted change needs recovery. Use Restore last import.".into());
        }
        let journal =
            State::private(encode(&Json::object([("version", Json::Int(1)), ("changes", packed_changes(changes))])));
        for (name, change) in changes {
            if read(&format!("{}/{name}", self.base), cap(name))? != change.before {
                return Err("Settings changed after preview; preview again.".into());
            }
        }
        put(&journal_path, &State::absent(), &journal, JOURNAL_LIMIT)?;
        let done = replay(&self.base, changes, true, true).and_then(|_| put(&journal_path, &journal, &State::absent(), JOURNAL_LIMIT));
        if done.is_err() {
            // Undo only files still holding this operation's bytes; the journal stays until that succeeded.
            replay(&self.base, changes, false, false)?;
            put(&journal_path, &journal, &State::absent(), JOURNAL_LIMIT)?;
        }
        done
    }

    pub fn apply(&self, changes: &Changes) -> Res<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let _guard = Lock::new(&self.base)?;
        for (name, change) in changes {
            match &change.after.bytes {
                Some(bytes) if FILES.contains(&name.as_str()) && bytes.len() <= LIMIT => validate_local(name, &decode(bytes, LIMIT)?)?,
                _ => return Err("Invalid import plan.".into()),
            }
        }
        let old = read(&format!("{}/{UNDO}", self.base), UNDO_LIMIT)?;
        let record = Json::object([("version", Json::Int(2)), ("changes", packed_changes(changes))]);
        let mut all = changes.clone();
        all.insert(UNDO.to_string(), Change { before: old, after: State::private(encode(&record)) });
        self.transaction(&all)
    }

    pub fn restore(&self) -> Res<()> {
        let _guard = Lock::new(&self.base)?;
        let journal_path = format!("{}/{PENDING}", self.base);
        let unfinished = read(&journal_path, JOURNAL_LIMIT)?;
        if let Some(bytes) = &unfinished.bytes {
            let journal = decode(bytes, JOURNAL_LIMIT)?;
            if unfinished.mode != 0o600 || journal.keys() != ["changes", "version"] || !journal.at("version").in_range(1, 1) {
                return Err("Invalid interrupted transaction.".into());
            }
            let mut changes = parse_changes(journal.at("changes"), true, false)?;
            // The embedded rollback record must independently explain every destination and its exact
            // bytes, so a journal cannot enlarge the set of files that get written.
            let proof = changes.remove(UNDO).ok_or("Interrupted import has no undo record.")?;
            let importing = proof.after.bytes.is_some();
            let record = if importing { &proof.after } else { &proof.before };
            let inverse = restored(record.bytes.as_deref().unwrap_or_default())?;
            if !inverse.keys().eq(changes.keys()) {
                return Err("Inconsistent interrupted transaction.".into());
            }
            for (name, change) in &changes {
                let (imported, original) = if importing { (&change.after, &change.before) } else { (&change.before, &change.after) };
                if *original != inverse[name].after || *imported != inverse[name].before {
                    return Err("Inconsistent interrupted import evidence.".into());
                }
            }
            changes.insert(UNDO.to_string(), proof);
            // A failed import is reverted; a restore cut short by process death is finished.
            replay(&self.base, &changes, !importing, false)?;
            return put(&journal_path, &unfinished, &State::absent(), JOURNAL_LIMIT);
        }
        let old = read(&format!("{}/{UNDO}", self.base), UNDO_LIMIT)?;
        let Some(record) = &old.bytes else {
            return Err("No portable import to restore.".into());
        };
        let mut changes = restored(record)?;
        changes.insert(UNDO.to_string(), Change { before: old.clone(), after: State::absent() });
        self.transaction(&changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::portable::validate_portable;
    use std::path::Path;

    fn write(path: &str, bytes: &[u8], mode: u32) {
        fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    fn bytes(path: &str) -> Vec<u8> {
        read(path, LIMIT).unwrap().bytes.unwrap()
    }
    fn local(path: &str) -> Json {
        decode(&bytes(path), LIMIT).unwrap()
    }
    fn exists(path: &str) -> bool {
        Path::new(path).exists()
    }
    fn with(value: &Json, key: &str, member: Json) -> Json {
        let mut copy = value.clone();
        copy.set(key, member);
        copy
    }

    /// The cases of the C++ portable_test.cpp, in its order.
    #[test]
    fn export_import_restore() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let config = format!("{}/.config", home.display());
        let path = |name: &str| format!("{config}/lxqt-comfort/{name}");
        let store = Store::new(&config).unwrap();
        let baseline = store.export_settings().unwrap();
        validate_portable(&baseline).unwrap();

        let personal = br#"{"version":2,"folders":[{"label":"Private medical","path":"/private/medical","visible":true},{"type":"separator"},{"label":"My docs","standard":"DocumentsLocation","visible":true}],"portrait":"/private/image.png","portraitCrop":{"x":0.5,"y":0.5,"zoom":2},"hiddenSystemLinks":["computer"]}"#;
        let history = br#"{"enabled":true,"items":["private.desktop"],"launched_at":{"private.desktop":89000}}"#;
        write(&path(FILES[2]), personal, 0o644);
        write(&path(FILES[1]), history, 0o640);
        let exported = store.export_settings().unwrap();
        let text = String::from_utf8(encode(&exported)).unwrap();
        assert!(["private", "medical", "portrait", "My docs"].iter().all(|word| !text.contains(word)), "path-free export");

        let mut preferences = exported.at("preferences").clone();
        preferences.set("primary", Json::str("lockscreen"));
        let value = with(&exported, "preferences", preferences);
        let plan = store.plan(&value).unwrap();
        assert!(!exists(&path(FILES[0])), "preview writes nothing");
        store.apply(&plan).unwrap();
        assert_eq!(local(&path(FILES[0])).at("action").text(), "lockscreen");
        assert_eq!(local(&path(FILES[2])).at("portrait").text(), "/private/image.png", "private state preserved");
        assert!(local(&path(FILES[1])).at("launched_at").has("private.desktop"), "private state preserved");
        assert_eq!(read(&path(UNDO), UNDO_LIMIT).unwrap().mode, 0o600, "rollback record is owner-only");
        store.restore().unwrap();
        assert!(!exists(&path(FILES[0])) && !exists(&path(UNDO)), "restored absence");
        let restored = read(&path(FILES[1]), LIMIT).unwrap();
        assert!(restored.bytes.as_deref() == Some(history) && restored.mode == 0o640, "restored bytes and mode");

        let v1 = with(&baseline, "version", Json::Int(1));
        store.apply(&store.plan(&v1).unwrap()).unwrap();
        assert!(local(&path(FILES[2])).at("folders").list()[1].has("type"), "V1 preserves local separators");
        store.restore().unwrap();
        let v2 = with(&v1, "version", Json::Int(2));
        store.apply(&store.plan(&v2).unwrap()).unwrap();
        assert!(local(&path(FILES[2])).at("folders").list().iter().all(|link| !link.has("type")), "V2 replaces separators");

        let current = bytes(&path(FILES[2]));
        write(&path(FILES[2]), &[current.as_slice(), b" "].concat(), 0o600);
        assert!(store.restore().is_err(), "refuse later personal edit");
        write(&path(FILES[2]), &current, 0o600);
        store.restore().unwrap();
        assert_eq!(bytes(&path(FILES[2])), personal);

        let changes = store.plan(&value).unwrap();
        write(&path(FILES[0]), br#"{"version":1,"action":"reboot"}"#, 0o644);
        assert!(store.apply(&changes).is_err(), "stale preview");
        assert!(!exists(&path(UNDO)) && !exists(&path(PENDING)), "a refused import leaves no record");

        let mut recent = v1.at("preferences").at("recent").clone();
        recent.set("limit", Json::Int(1));
        let tiny = with(&v1, "preferences", with(v1.at("preferences"), "recent", recent));
        write(&path(FILES[1]), br#"{"enabled":true,"items":["one","two"]}"#, 0o644);
        assert!(store.plan(&tiny).is_err(), "prevent local history truncation");
        assert!(decode(br#"{"limit":1,"limit":2}"#, LIMIT).is_err(), "duplicate keys");
        assert!(validate_portable(&with(&v1, "version", Json::Real(1.0))).is_err(), "strict version type");

        fs::remove_file(path(FILES[2])).unwrap();
        let missing = format!("{}/missing", home.display());
        std::os::unix::fs::symlink(&missing, path(FILES[2])).unwrap();
        assert!(store.export_settings().is_err(), "symlink refusal");
        assert!(!exists(&missing), "symlink target left alone");
    }

    /// A journal left by a process that died mid-import is rolled back; one left mid-restore is completed.
    #[test]
    fn interrupted_transactions_and_legacy_record() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().canonicalize().unwrap().display().to_string();
        let store = Store::new(&config).unwrap();
        let path = |name: &str| format!("{config}/lxqt-comfort/{name}");
        let saved = |bytes: Option<&[u8]>| packed(&State { bytes: bytes.map(<[u8]>::to_vec), mode: 0o600 });
        for restoring in [false, true] {
            store.apply(&store.plan(&store.export_settings().unwrap()).unwrap()).unwrap();
            let receipt = bytes(&path(UNDO));
            let Json::Object(mut items) = decode(&receipt, UNDO_LIMIT).unwrap().at("changes").clone() else { panic!() };
            if restoring {
                for (_, item) in &mut items {
                    *item = Json::object([("before", item.at("after").clone()), ("after", item.at("before").clone())]);
                }
            }
            let (before, after) = if restoring { (Some(receipt.as_slice()), None) } else { (None, Some(receipt.as_slice())) };
            items.push((UNDO.to_string(), Json::object([("before", saved(before)), ("after", saved(after))])));
            let journal = Json::object([("version", Json::Int(1)), ("changes", Json::Object(items))]);
            write(&path(PENDING), &encode(&journal), 0o600);
            fs::remove_file(path(FILES[1])).unwrap(); // the interruption came after one file had changed
            if !restoring {
                fs::remove_file(path(UNDO)).unwrap();
            }
            store.restore().unwrap();
            assert!(!exists(&path(UNDO)) && !exists(&path(PENDING)), "recover import/restore receipt");
            assert!(FILES.iter().all(|name| !exists(&path(name))), "partial transaction restored");
        }

        let (original, installed) = (b"{\"version\":1,\"action\":\"shutdown\"}\n", b"{\"version\":1,\"action\":\"logout\"}\n");
        let b64 = |bytes: &[u8]| Json::Str(base64::engine::general_purpose::STANDARD.encode(bytes));
        let legacy = Json::object([(FILES[0], Json::object([("before", b64(original)), ("after", b64(installed))]))]);
        write(&path(UNDO), &encode(&legacy), 0o600);
        write(&path(FILES[0]), installed, 0o600);
        store.restore().unwrap();
        assert_eq!(bytes(&path(FILES[0])), original, "RC2 rollback compatibility");
    }

    #[test]
    fn export_file_and_guards() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap().display().to_string();
        let store = Store::new(&format!("{root}/config/")).unwrap();
        let out = format!("{root}/out/prefs.json");
        store.export_file(&format!("{root}/out/../out//prefs.json"), false).unwrap();
        assert_eq!(read(&out, LIMIT).unwrap().mode, 0o600);
        validate_portable(&decode(&bytes(&out), LIMIT).unwrap()).unwrap();
        assert!(store.export_file(&out, false).is_err(), "an existing file needs confirmation");
        store.export_file(&out, true).unwrap();
        assert!(store.export_file(&format!("{root}/config/lxqt-comfort/x.json"), true).is_err(), "not into the settings directory");
        assert!(fs::read_dir(format!("{root}/out")).unwrap().count() == 1, "no temporary file left");
        // Importing an unchanged export changes only what did not exist yet, and a second import nothing.
        let value = decode(&bytes(&out), LIMIT).unwrap();
        store.apply(&store.plan(&value).unwrap()).unwrap();
        assert!(store.plan(&value).unwrap().is_empty());
        // A second process holding the lock makes the operation refuse instead of waiting.
        let _held = Lock::new(&format!("{root}/config/lxqt-comfort")).unwrap();
        assert!(store.restore().is_err(), "busy lock");
        assert!(read(&format!("{root}/big"), 4).is_ok());
        fs::write(format!("{root}/big"), b"12345").unwrap();
        assert!(read(&format!("{root}/big"), 4).is_err(), "oversized file");
        assert!(read(&root, LIMIT).is_err() && read("relative", LIMIT).is_err() && read(&format!("{root}//big"), LIMIT).is_err());
    }
}
