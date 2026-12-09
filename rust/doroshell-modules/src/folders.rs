// SPDX-License-Identifier: GPL-2.0-or-later
use crate::edit::{ini, set_ini, text, Edit, Key};
use crate::options::{groups, ini_edit, percent_decode, Data, MIME, SHORTCUT};
use doroshell_setup::files::{absent, bytes, path, read, Result};
use serde_json::{json, Value};
use std::{collections::BTreeMap, env, fmt::Write, path::Path};

const APPLICATIONS: &str = "Default Applications";
const DIRECTORY: &str = "inode/directory";
const HANDLERS: &str = "org.kde.dolphin.desktop;pcmanfm-qt.desktop;";
const HOME_KEY: &str = "Meta%2BE.1";

pub fn personal_link(home: &Path, name: &str) -> bool {
    home.join(name)
        .ancestors()
        .take_while(|p| *p != home)
        .any(Path::is_symlink)
}

pub fn has_directory_choice(home: &Path) -> Result<bool> {
    for receipt in [
        ".local/state/doroshell/dolphin.json",
        ".local/state/doroshell-native/modules/dolphin.json",
    ] {
        if personal_link(home, receipt) || path(home, receipt)?.try_exists()? {
            return Ok(true);
        }
    }
    let mut names = vec!["mimeapps.list".to_string(), "lxqt-mimeapps.list".to_string()];
    let desktops = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    for desktop in desktops.split(':') {
        if !desktop.is_empty()
            && desktop.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            names.push(format!("{}-mimeapps.list", desktop.to_ascii_lowercase()));
        }
    }
    names.sort_unstable();
    names.dedup();
    let mut candidates = vec![String::from(".local/share/applications/defaults.list")];
    for name in names {
        candidates.push(format!(".config/{name}"));
        candidates.push(format!(".local/share/applications/{name}"));
    }
    for file in candidates {
        if personal_link(home, &file) {
            return Ok(true);
        }
        let raw = read(&path(home, &file)?)?;
        let data = bytes(&raw)?;
        let s = text(Some(&data))?;
        if ini(s, APPLICATIONS, DIRECTORY)?.is_some()
            || ini(s, "Removed Associations", DIRECTORY)?.is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn edits(home: &Path, options: &Value, base: &Data) -> Result<Vec<Edit>> {
    let mut edits = Vec::new();
    if options["directory_default"] == true && base.contains_key(MIME) {
        edits.push(ini_edit(MIME, APPLICATIONS, DIRECTORY, json!(HANDLERS)));
    }
    // LXQt's Exec is a QSettings string list. A file URI keeps the home a single argument,
    // including names containing commas, quotes, or bytes outside UTF-8.
    let mut command = String::from("gio, open, file://");
    for &b in home.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            command.push(b as char);
        } else {
            write!(command, "%{b:02X}")?;
        }
    }
    let Some(keys) = base.get(SHORTCUT) else {
        return Ok(edits);
    };
    let s = text(keys.as_deref())?;
    let mut personal_home_key = false;
    for g in groups(s)? {
        let decoded = chord(g);
        let chord = decoded.as_str();
        personal_home_key |= matches!(chord, "meta+e" | "super+e" | "win+e" | "mod4+e");
        if matches!(
            chord,
            "control+alt+e" | "alt+control+e" | "ctrl+alt+e" | "alt+ctrl+e"
        )
            && ini(s, g, "Exec")? == Some("pcmanfm-qt")
            && ini(s, g, "path")?.is_none()
            && ini(s, g, "Enabled")?.is_none_or(|enabled| enabled == "true")
        {
            edits.push(ini_edit(SHORTCUT, g, "Exec", json!(command)));
            if ini(s, g, "Comment")? == Some("PCManFM-Qt") {
                edits.push(ini_edit(SHORTCUT, g, "Comment", json!("Open home folder")));
            }
        }
    }
    if !personal_home_key {
        for (key, value) in [
            ("Comment", "Open home folder"),
            ("Enabled", "true"),
            ("Exec", &command),
        ] {
            edits.push(ini_edit(SHORTCUT, HOME_KEY, key, json!(value)));
        }
    }
    Ok(edits)
}

// Undo a default only while its action still matches. lxqt-globalkeysd renumbers
// its sections on save, so use the chord and action to identify a unique binding.
pub fn restore(file: &str, current: &Value, entry: &Value, edits: &[Edit]) -> Result<Value> {
    if current == &absent() {
        return Ok(current.clone());
    }
    if current == &entry["installed"] {
        return Ok(entry["original"].clone());
    }
    let baseline = crate::data(&entry["effective"])?;
    let baseline = text(baseline.as_deref())?;
    let live = bytes(current)?;
    let live = text(Some(&live))?;
    let sections = groups(live)?;
    let mut result = live.to_owned();
    let mut managed: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for edit in edits.iter().filter(|e| e.file == file) {
        if let (Key::Ini(group, key), Some(value)) = (&edit.key, edit.desired.as_str()) {
            managed.entry(group).or_default().push((key, value));
        }
    }
    for (original, fields) in managed {
        let action = if file == SHORTCUT { "Exec" } else { DIRECTORY };
        let expected = fields.iter().find(|(k, _)| *k == action).map(|(_, v)| *v);
        let mut matches = Vec::new();
        for &name in &sections {
            let same = name == original || (file == SHORTCUT && chord(name) == chord(original));
            if same && ini(live, name, action)? == expected {
                matches.push(name);
            }
        }
        let [name] = matches[..] else {
            continue;
        };
        let mut restored = result.clone();
        let mut all_owned = true;
        for (key, value) in fields {
            if ini(live, name, key)? == Some(value) {
                restored = set_ini(&restored, name, key, ini(baseline, original, key)?)?;
            } else {
                all_owned = false;
            }
        }
        if !groups(baseline)?.contains(&original) {
            let empty = remove_empty_section(&mut restored, name);
            if original == HOME_KEY && (!all_owned || !empty) {
                // Keep the complete shortcut when the user added or changed a field.
                continue;
            }
        }
        result = restored;
    }
    Ok(crate::state(Some(result.as_bytes()), current))
}

fn chord(section: &str) -> String {
    let mut name = percent_decode(section).to_ascii_lowercase();
    if let Some(index) = name.find('.') {
        name.truncate(index);
    }
    name
}

fn remove_empty_section(s: &mut String, group: &str) -> bool {
    let header = format!("[{group}]");
    let mut lines = s.split_inclusive('\n');
    let mut pos = 0;
    for line in lines.by_ref() {
        if line.trim() == header {
            if lines
                .take_while(|line| !line.trim_start().starts_with('['))
                .any(|line| !line.trim().is_empty())
            {
                return false;
            }
            let eol = if line.ends_with("\r\n") { "\r\n" } else { "\n" };
            let start = if s[..pos].ends_with(&eol.repeat(2)) {
                pos - eol.len()
            } else {
                pos
            };
            s.replace_range(start..pos + line.len(), "");
            return true;
        }
        pos += line.len();
    }
    false
}
