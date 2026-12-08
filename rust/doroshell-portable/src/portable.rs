// SPDX-License-Identifier: GPL-2.0-or-later
//! The portable format: what may leave this computer, and how it merges into the local Start files.
use crate::json::{Json, Res};
use std::collections::{BTreeMap, BTreeSet};

pub const LIMIT: usize = 128 * 1024;
pub const FILES: [&str; 3] = ["session-button.json", "recent.json", "folders.json"];
const FORMAT: &str = "DoroShell portable Start settings";
const ACTIONS: [&str; 6] = ["shutdown", "reboot", "logout", "suspend", "hibernate", "lockscreen"];
/// Label, standard-location id, icon.
const FOLDERS: [(&str, &str, &str); 6] = [
    ("Home", "HomeLocation", "user-home"),
    ("Documents", "DocumentsLocation", "folder-documents"),
    ("Downloads", "DownloadLocation", "folder-download"),
    ("Pictures", "PicturesLocation", "folder-pictures"),
    ("Music", "MusicLocation", "folder-music"),
    ("Videos", "MoviesLocation", "folder-videos"),
];
/// Parsed local files by name; a missing file has no entry.
pub type Values = BTreeMap<String, Json>;

fn fail<T>(message: &str) -> Res<T> {
    Err(message.to_string())
}
fn known(id: &str) -> bool {
    FOLDERS.iter().any(|f| f.1 == id)
}
fn keys(value: &Json, mut wanted: Vec<&str>) -> bool {
    wanted.sort();
    value.is_object() && value.keys() == wanted
}
fn sep() -> Json {
    Json::object([("type", Json::str("separator"))])
}
fn choice(id: &str, visible: bool) -> Json {
    Json::object([("standard", Json::str(id)), ("visible", Json::Bool(visible))])
}
fn link(folder: &(&str, &str, &str), visible: bool) -> Json {
    let mut item = choice(folder.1, visible);
    item.set("label", Json::str(folder.0));
    item.set("icon", Json::str(folder.2));
    item
}

fn validate_folders(v: &Json) -> Res<()> {
    let list = v.at("folders");
    if !v.at("version").in_range(1, 2) || !list.is_array() || list.list().len() > 100 {
        return fail("Invalid local folders.");
    }
    let mut seen = BTreeSet::new();
    for item in list.list() {
        if item.has("type") {
            if v.at("version").int() != 2 || *item != sep() {
                return fail("Invalid local separator.");
            }
            continue;
        }
        let label = item.at("label").text();
        if !item.is_object()
            || label.trim().is_empty()
            || label.chars().count() > 100
            || !item.at("visible").is_bool()
            || (item.has("icon") && !item.at("icon").is_string())
        {
            return fail("Invalid local folder link.");
        }
        if item.has("standard") {
            let id = item.at("standard").text();
            if !known(id) || item.has("path") || !seen.insert(id) {
                return fail("Invalid or duplicate standard folder; resolve duplicates in Start.");
            }
        } else {
            let path = item.at("path").text();
            if !path.starts_with('/') || path.contains('\0') {
                return fail("Invalid custom folder path.");
            }
        }
    }
    if let Some(hidden) = v.get("hiddenSystemLinks") {
        if !hidden.is_array() {
            return fail("Invalid hidden links.");
        }
        if !hidden.list().iter().all(Json::is_string) {
            return fail("Invalid hidden link.");
        }
    }
    if let Some(portrait) = v.get("portrait") {
        if !portrait.is_string() || !(portrait.text().is_empty() || portrait.text().starts_with('/')) {
            return fail("Invalid portrait.");
        }
    }
    let crop = v.at("portraitCrop");
    if *crop != Json::Null {
        if !keys(crop, vec!["x", "y", "zoom"]) {
            return fail("Invalid portrait crop.");
        }
        for key in ["x", "y", "zoom"] {
            let (low, high) = if key == "zoom" { (1.0, 4.0) } else { (0.0, 1.0) };
            let number = match crop.at(key) {
                Json::Int(n) => *n as f64,
                Json::Real(n) => *n,
                _ => return fail("Invalid portrait crop."),
            };
            if number < low || number > high {
                return fail("Invalid portrait crop.");
            }
        }
    }
    Ok(())
}

fn recent(v: &Json, portable: bool) -> Res<()> {
    if !v.at("enabled").is_bool()
        || ((portable || v.has("limit")) && !v.at("limit").in_range(1, 50))
        || (v.has("retention_days") && !v.at("retention_days").in_range(0, 365))
    {
        return fail("Invalid recent-program preferences.");
    }
    if portable {
        if !keys(v, vec!["enabled", "limit"]) && !keys(v, vec!["enabled", "limit", "retention_days"]) {
            return fail("Unexpected recent-program fields.");
        }
        return Ok(());
    }
    let items = v.at("items");
    let limit = if v.has("limit") { v.at("limit").int() } else { 20 };
    if (v.has("version") && !v.at("version").in_range(1, 1)) || !items.is_array() || items.list().len() as i64 > limit {
        return fail("Invalid local recent history.");
    }
    if items.list().iter().any(|item| item.text().is_empty() || item.text().chars().count() > 4096) {
        return fail("Invalid history entry.");
    }
    if let Some(stamps) = v.get("launched_at") {
        if !stamps.is_object() || stamps.keys().len() > 50 {
            return fail("Invalid launch timestamps.");
        }
        for key in stamps.keys() {
            if key.is_empty() || key.chars().count() > 4096 || !stamps.at(key).in_range(0, 253402300799) {
                return fail("Invalid launch timestamp.");
            }
        }
    }
    Ok(())
}

pub fn validate_local(name: &str, v: &Json) -> Res<()> {
    if !v.is_object() {
        return fail("Invalid local settings.");
    }
    if name == FILES[0] {
        if !v.at("version").in_range(1, 1) || !ACTIONS.contains(&v.at("action").text()) {
            return fail("Invalid local session button.");
        }
        Ok(())
    } else if name == FILES[1] {
        recent(v, false)
    } else if name == FILES[2] {
        validate_folders(v)
    } else {
        fail("Invalid local settings file.")
    }
}

pub fn validate_portable(v: &Json) -> Res<()> {
    if !keys(v, vec!["format", "version", "preferences"]) || v.at("format").text() != FORMAT || !v.at("version").in_range(1, 2) {
        return fail("Unsupported portable settings format.");
    }
    let p = v.at("preferences");
    if !keys(p, vec!["primary", "recent", "folders"]) || !ACTIONS.contains(&p.at("primary").text()) {
        return fail("Invalid portable preferences.");
    }
    recent(p.at("recent"), true)?;
    let items = p.at("folders");
    let v2 = v.at("version").int() == 2;
    if !items.is_array() || items.list().len() > 106 || (!v2 && items.list().len() != 6) {
        return fail("Invalid standard folders.");
    }
    let mut seen = BTreeSet::new();
    for item in items.list() {
        if v2 && *item == sep() {
            continue;
        }
        let id = item.at("standard").text();
        if !keys(item, vec!["standard", "visible"]) || !known(id) || !item.at("visible").is_bool() || !seen.insert(id) {
            return fail("Invalid portable folder.");
        }
    }
    if seen.len() != FOLDERS.len() {
        return fail("Missing standard folders.");
    }
    Ok(())
}

pub fn export_values(values: &Values) -> Res<Json> {
    let null = Json::Null;
    let file = |name: &str| values.get(name).unwrap_or(&null);
    let mut list = Vec::new();
    let mut seen = BTreeSet::new();
    for item in file(FILES[2]).at("folders").list() {
        if *item == sep() {
            list.push(sep());
        } else if item.has("standard") {
            let id = item.at("standard").text();
            list.push(choice(id, item.at("visible").flag()));
            seen.insert(id);
        }
    }
    for folder in &FOLDERS {
        if !seen.contains(folder.1) {
            // Missing from an existing list means the user removed it; no list yet means the defaults.
            list.push(choice(folder.1, !values.contains_key(FILES[2])));
        }
    }
    let history = file(FILES[1]);
    let mut r = Json::object([
        ("enabled", history.get("enabled").cloned().unwrap_or(Json::Bool(true))),
        ("limit", history.get("limit").cloned().unwrap_or(Json::Int(20))),
    ]);
    if let Some(days) = history.get("retention_days") {
        r.set("retention_days", days.clone());
    }
    let primary = file(FILES[0]).get("action").cloned().unwrap_or(Json::str("shutdown"));
    let v = Json::object([
        ("format", Json::str(FORMAT)),
        ("version", Json::Int(2)),
        ("preferences", Json::object([("primary", primary), ("recent", r), ("folders", Json::Array(list))])),
    ]);
    validate_portable(&v)?;
    Ok(v)
}

/// The three local files as they would be after importing `portable`; nothing is written.
pub fn import_values(local: &Values, portable: &Json) -> Res<Values> {
    validate_portable(portable)?;
    let start = |name: &str| local.get(name).cloned().unwrap_or(Json::Object(Vec::new()));
    let (mut button, mut history, mut folder) = (start(FILES[0]), start(FILES[1]), start(FILES[2]));
    let p = portable.at("preferences");
    let r = p.at("recent");
    button.set("version", Json::Int(1));
    button.set("action", p.at("primary").clone());
    if history.at("items").list().len() as i64 > r.at("limit").int() {
        return fail("Choose a count at least as large as the existing history, or clear it in Start.");
    }
    for key in ["enabled", "limit", "retention_days"] {
        if let Some(value) = r.get(key) {
            history.set(key, value.clone());
        }
    }
    if !history.has("items") {
        history.set("items", Json::Array(Vec::new()));
    }
    let links: Vec<Json> = match folder.get("folders") {
        Some(existing) => existing.list().to_vec(),
        None => FOLDERS.iter().map(|f| link(f, true)).collect(),
    };
    let standards: BTreeMap<&str, &Json> =
        links.iter().filter(|item| item.has("standard")).map(|item| (item.at("standard").text(), item)).collect();
    let mut replacements = Vec::new();
    for item in p.at("folders").list() {
        if *item == sep() {
            replacements.push(sep());
            continue;
        }
        let id = item.at("standard").text();
        if let Some(existing) = standards.get(id) {
            let mut updated = (*existing).clone();
            updated.set("visible", item.at("visible").clone());
            replacements.push(updated);
        } else if item.at("visible").flag() {
            replacements.extend(FOLDERS.iter().filter(|f| f.1 == id).map(|f| link(f, true)));
        }
    }
    // Custom links keep their slots; standard links (and, from version 2, separators) are refilled in the imported order.
    let v2 = portable.at("version").int() == 2;
    let mut next = replacements.into_iter();
    let mut merged = Vec::new();
    for item in &links {
        if standards.contains_key(item.at("standard").text()) || (v2 && *item == sep()) {
            merged.extend(next.next());
        } else {
            merged.push(item.clone());
        }
    }
    merged.extend(next);
    let separators = merged.contains(&sep());
    folder.set("version", Json::Int(if separators { 2 } else { 1 }));
    folder.set("folders", Json::Array(merged));
    if !folder.has("hiddenSystemLinks") {
        folder.set("hiddenSystemLinks", Json::Array(Vec::new()));
    }
    if !folder.has("portrait") {
        folder.set("portrait", Json::str(""));
    }
    let mut after = Values::new();
    for (name, value) in FILES.iter().zip([button, history, folder]) {
        validate_local(name, &value)?;
        after.insert(name.to_string(), value);
    }
    Ok(after)
}

pub fn summary(value: &Json) -> Res<String> {
    validate_portable(value)?;
    let p = value.at("preferences");
    let r = p.at("recent");
    let days = if r.has("retention_days") { r.at("retention_days").int().to_string() } else { "unchanged".into() };
    let mut lines = vec![
        format!("Primary button: {}", p.at("primary").text()),
        format!("Record recent programs: {}", if r.at("enabled").flag() { "on" } else { "off" }),
        format!("Recent count: {}", r.at("limit").int()),
        format!("Age limit (days): {days}"),
        "Standard folders and separators:".to_string(),
    ];
    for item in p.at("folders").list() {
        if *item == sep() {
            lines.push("— Separator —".into());
        } else {
            let id = item.at("standard").text();
            let shown = if item.at("visible").flag() { "shown" } else { "hidden" };
            lines.push(format!("{} ({shown})", id.strip_suffix("Location").unwrap_or(id)));
        }
    }
    if value.at("version").int() == 1 {
        lines.push("Existing local separators will be preserved.".into());
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::decode;

    /// A file in the layout the earlier versions wrote.
    const V1: &str = r#"{"format": "DoroShell portable Start settings", "version": 1, "preferences": {"primary": "logout", "recent": {"enabled": false, "limit": 5}, "folders": [{"standard": "MusicLocation", "visible": false}, {"standard": "HomeLocation", "visible": true}, {"standard": "DocumentsLocation", "visible": true}, {"standard": "DownloadLocation", "visible": true}, {"standard": "PicturesLocation", "visible": true}, {"standard": "MoviesLocation", "visible": true}]}}"#;

    #[test]
    fn format_rules() {
        let defaults = export_values(&Values::new()).unwrap();
        assert_eq!(summary(&defaults).unwrap().lines().nth(5), Some("Home (shown)"));
        // A file written by the earlier versions, byte for byte in their layout, still validates.
        let v1 = decode(V1.as_bytes(), LIMIT).unwrap();
        let after = import_values(&Values::new(), &v1).unwrap();
        let folders = after[FILES[2]].at("folders").list();
        assert_eq!(folders.len(), 6);
        assert!(folders[0].at("label").text() == "Music" && !folders[0].at("visible").flag(), "imported order and visibility");
        assert_eq!(after[FILES[1]].at("limit"), &Json::Int(5));
        assert!(summary(&v1).unwrap().ends_with("Music (hidden)\nHome (shown)\nDocuments (shown)\nDownload (shown)\nPictures (shown)\nMovies (shown)\nExisting local separators will be preserved."));
        // Strict allowlist: extra keys, a separator in version 1, a missing folder and a real version are refused.
        for (from, to) in [
            (r#""version": 1,"#, r#""version": 1, "extra": 1,"#),
            (r#""limit": 5}"#, r#""limit": 5, "items": []}"#),
            (r#"{"standard": "MusicLocation", "visible": false}"#, r#"{"type": "separator"}"#),
            (r#""visible": false}"#, r#""visible": false, "path": "/x"}"#),
            (r#""version": 1,"#, r#""version": 1.0,"#),
            (r#""limit": 5"#, r#""limit": 51"#),
        ] {
            assert!(V1.contains(from), "{from}");
            assert!(validate_portable(&decode(V1.replacen(from, to, 1).as_bytes(), LIMIT).unwrap()).is_err(), "{to}");
        }
    }
}
