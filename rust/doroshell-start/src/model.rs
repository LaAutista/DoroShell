// SPDX-License-Identifier: GPL-2.0-or-later
//! Application catalog, ranked search, and the saved pin / recent-program files.
use gio::prelude::*;
use serde_json::{json, Map, Value};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

#[derive(Clone, Default)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub filename: String,
    pub executable: String,
    pub wm_class: String,
    pub description: String,
    pub categories: Vec<String>,
    /// Normalized name, executable, keywords, description: the search fields, in rank order.
    pub fields: Vec<String>,
    pub tokens: Vec<Vec<String>>,
    pub icon: Option<PathBuf>,
    /// D-Bus activatable or its executable exists: only such entries become default pins.
    pub startable: bool,
}
pub type Catalog = Vec<Entry>;

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}
fn xdg(variable: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(variable).map(PathBuf::from) {
        Some(path) if path.is_absolute() => path,
        _ => home().join(fallback),
    }
}
pub fn config_home() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config")
}
pub fn data_home() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share")
}
pub fn config_path(name: &str) -> PathBuf {
    config_home().join("lxqt-comfort").join(name)
}
pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Case-, accent- and width-insensitive form with single spaces.
pub fn normalized(text: &str) -> String {
    use gio::glib::{self, Unichar};
    let folded = glib::casefold(glib::normalize(text, glib::NormalizeMode::All));
    // Folding can produce new composed characters, so decompose again before dropping marks.
    let plain: String = glib::normalize(folded, glib::NormalizeMode::All).chars().filter(|c| !c.is_mark()).collect();
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn index(entry: &mut Entry, keywords: &str) {
    entry.fields.clear();
    entry.tokens.clear();
    for text in [entry.name.as_str(), entry.executable.as_str(), keywords, entry.description.as_str()] {
        let field = normalized(text);
        entry.tokens.push(field.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).map(String::from).collect());
        entry.fields.push(field);
    }
}

/// Icon theme LXQt is using, from lxqt.conf.
fn icon_theme() -> String {
    std::fs::read_to_string(config_home().join("lxqt/lxqt.conf"))
        .ok()
        .and_then(|text| text.lines().find_map(|line| line.strip_prefix("icon_theme=").map(|v| v.trim().to_string())))
        .filter(|theme| !theme.is_empty())
        .unwrap_or_else(|| "hicolor".into())
}

/// File for a themed icon name, in the LXQt icon theme.
pub fn themed_icon(name: &str) -> Option<PathBuf> {
    thread_local!(static THEME: String = icon_theme());
    THEME.with(|theme| freedesktop_icons::lookup(name).with_size(32).with_theme(theme).with_cache().find())
}

fn icon_path(icon: &gio::Icon) -> Option<PathBuf> {
    if let Some(file) = icon.downcast_ref::<gio::FileIcon>() {
        return file.file().path();
    }
    icon.downcast_ref::<gio::ThemedIcon>()?.names().iter().find_map(|name| themed_icon(name))
}

pub fn load_catalog() -> Catalog {
    let text = |value: Option<gio::glib::GString>| value.map(|s| s.to_string()).unwrap_or_default();
    let mut result: Catalog = gio::AppInfo::all()
        .into_iter()
        .filter(|info| info.should_show())
        .filter_map(|info| {
            let app = info.clone().downcast::<gio_unix::DesktopAppInfo>().ok()?;
            let id = text(info.id());
            if id.is_empty() || id == "lxqt-comfort.desktop" || app.is_hidden() {
                return None;
            }
            let executable = info.executable().map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
            let mut entry = Entry {
                name: info.display_name().to_string(),
                filename: app.filename().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
                wm_class: text(app.startup_wm_class()),
                description: text(info.description()),
                categories: text(app.categories()).split(';').filter(|c| !c.is_empty()).map(String::from).collect(),
                icon: info.icon().and_then(|icon| icon_path(&icon)),
                startable: app.boolean("DBusActivatable") || gio::glib::find_program_in_path(&executable).is_some(),
                executable,
                id,
                ..Entry::default()
            };
            let keywords: Vec<String> = app.keywords().iter().map(|k| k.to_string()).collect();
            index(&mut entry, &keywords.join(" "));
            Some(entry)
        })
        .collect();
    result.sort_by(|a, b| (&a.fields[0], &a.id).cmp(&(&b.fields[0], &b.id)));
    result
}

/// Desktop IDs matching every query term, best first.
pub fn search_apps(apps: &[Entry], text: &str) -> Vec<String> {
    let query = normalized(text);
    if query.is_empty() {
        return Vec::new();
    }
    let mut terms: Vec<&str> = Vec::new();
    for term in query.split(' ') {
        if !terms.contains(&term) {
            terms.push(term);
        }
    }
    let mut hits = Vec::new();
    'apps: for e in apps {
        let (mut score, mut all_name) = (0, true);
        for term in &terms {
            // The first field containing the term decides its rank: exact token, token prefix, substring.
            let Some(i) = e.fields.iter().position(|field| field.contains(term)) else { continue 'apps };
            let tokens = &e.tokens[i];
            let kind = if tokens.iter().any(|t| t == term) {
                0
            } else if tokens.iter().any(|t| t.starts_with(term)) {
                1
            } else {
                2
            };
            let best = i * 3 + kind;
            all_name &= best < 2;
            score += best;
        }
        let name = &e.fields[0];
        let tier = if &query == name {
            0
        } else if Some(query.as_str()) == e.fields[1].rsplit('/').next() {
            1
        } else if name.starts_with(&query) {
            2
        } else if all_name {
            3
        } else {
            4
        };
        hits.push((tier, score, name, &e.id));
    }
    hits.sort();
    hits.into_iter().map(|hit| hit.3.clone()).collect()
}

pub fn default_pins(apps: &[Entry]) -> Vec<String> {
    let slots: [(&[&str], &[&str]); 6] = [
        (&["qterminal.desktop", "org.kde.konsole.desktop", "org.gnome.Terminal.desktop", "xfce4-terminal.desktop", "xterm.desktop"], &["x-scheme-handler/terminal"]),
        (&["firefox.desktop", "org.mozilla.firefox.desktop"], &["x-scheme-handler/https"]),
        (&["org.kde.dolphin.desktop"], &["inode/directory"]),
        (&["org.kde.kate.desktop"], &["text/plain"]),
        (&["vlc.desktop", "org.videolan.VLC.desktop"], &["video/mp4", "audio/mpeg"]),
        (&["doroshell-settings.desktop", "lxqt-config.desktop"], &[]),
    ];
    let mut result: Vec<String> = Vec::new();
    for (ids, types) in slots {
        let mut ids: Vec<String> = ids.iter().map(|id| id.to_string()).collect();
        ids.extend(types.iter().filter_map(|t| gio::AppInfo::default_for_type(t, false)?.id()).map(|id| id.to_string()));
        if let Some(id) = ids.iter().find(|id| apps.iter().any(|e| &&e.id == id && e.startable)) {
            if !result.contains(id) {
                result.push(id.clone());
            }
        }
    }
    result
}

/// The one catalog entry a window belongs to, from its desktop-file hints or else its WM_CLASS.
pub fn identify_app(apps: &[Entry], names: &[String], classes: &[String]) -> Option<String> {
    let bare = |id: &str| id.strip_suffix(".desktop").unwrap_or(id).to_string();
    let only = |matches: Vec<&String>| (matches.len() == 1).then(|| matches[0].clone());
    for name in names {
        let matches: Vec<&String> = apps.iter().filter(|e| name == &e.id || name == &bare(&e.id) || name == &e.filename).map(|e| &e.id).collect();
        if !matches.is_empty() {
            return only(matches);
        }
    }
    for level in 0..3 {
        let matches: Vec<&String> = apps
            .iter()
            .filter(|e| {
                let id = bare(&e.id);
                let candidates = match level {
                    0 => vec![e.wm_class.clone()],
                    1 => vec![id],
                    _ => vec![e.executable.rsplit('/').next().unwrap_or("").to_string(), id.rsplit('.').next().unwrap_or("").to_string()],
                };
                classes.iter().any(|c| !c.is_empty() && candidates.iter().any(|x| x.to_lowercase() == c.to_lowercase()))
            })
            .map(|e| &e.id)
            .collect();
        if !matches.is_empty() {
            return only(matches);
        }
    }
    None
}

const MAX_BYTES: usize = 128 * 1024;

/// Bytes of a regular file, or None if it does not exist. Symlinks and oversized files are refused.
fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let opened = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path);
    let file = match opened {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(format!("Cannot read {}", path.display())),
    };
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return Err(format!("Invalid preference file: {}", path.display()));
    }
    let mut data = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut data).map_err(|_| format!("Unable to read {}", path.display()))?;
    if data.len() > MAX_BYTES {
        return Err(format!("Unable to read {}", path.display()));
    }
    Ok(Some(data))
}

/// JSON parsers keep the last of repeated object keys. Refuse them before editing user settings.
fn unique_object_keys(json: &[u8]) -> bool {
    let mut keys: Vec<Vec<String>> = Vec::new();
    let mut i = 0;
    while i < json.len() {
        match json[i] {
            b'{' => keys.push(Vec::new()),
            b'}' => {
                keys.pop();
            }
            b'"' => {
                let start = i;
                i += 1;
                while i < json.len() && json[i] != b'"' {
                    i += if json[i] == b'\\' { 2 } else { 1 };
                }
                let mut next = i + 1;
                while next < json.len() && b" \r\n\t".contains(&json[next]) {
                    next += 1;
                }
                if next < json.len() && json[next] == b':' && i < json.len() {
                    if let (Some(seen), Ok(key)) = (keys.last_mut(), serde_json::from_slice::<String>(&json[start..=i])) {
                        if seen.contains(&key) {
                            return false;
                        }
                        seen.push(key);
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    true
}

/// A JSON number that is a whole value, as Qt's toInt/toInteger read it.
pub fn int(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    value.as_i64().or_else(|| value.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9e15).map(|f| f as i64))
}
fn bounded(value: &Value, low: i64, high: i64) -> bool {
    int(Some(value)).is_some_and(|n| n >= low && n <= high)
}
fn strings(value: Option<&Value>) -> bool {
    value.and_then(Value::as_array).is_some_and(|list| list.iter().all(|x| x.as_str().is_some_and(|s| !s.is_empty() && s.chars().count() <= 4096)))
}
pub fn string_list(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|list| list.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

/// One saved JSON file, with the bytes it had when read so a later save can detect outside edits.
#[derive(Clone)]
pub struct Preference {
    pub path: PathBuf,
    pub original: Vec<u8>,
    pub value: Value,
    pub exists: bool,
    pub error: String,
}

pub fn read_preference(name: &str, initial: Value) -> Preference {
    let mut pref = Preference { path: config_path(name), original: Vec::new(), value: initial, exists: false, error: String::new() };
    let parsed = read_bytes(&pref.path).and_then(|bytes| {
        let Some(bytes) = bytes else { return Ok(()) };
        pref.exists = true;
        pref.value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        pref.original = bytes;
        if !pref.value.is_object() && !pref.value.is_array() {
            return Err("Preference file is not a JSON object or list".into());
        }
        if !unique_object_keys(&pref.original) {
            return Err("Duplicate preference key".into());
        }
        Ok(())
    });
    if let Err(error) = parsed {
        pref.error = error;
    }
    pref
}

/// Qt-style JSON text: four-space indent, sorted keys, final newline.
pub fn to_json(value: &Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut writer = serde_json::Serializer::with_formatter(&mut bytes, serde_json::ser::PrettyFormatter::with_indent(b"    "));
    serde::Serialize::serialize(value, &mut writer).expect("JSON values always serialize");
    bytes.push(b'\n');
    bytes
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<std::fs::File> {
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(file)
}

impl Preference {
    pub fn save(&mut self, next: &Value, backup: bool) -> Result<(), String> {
        if !self.error.is_empty() {
            return Err(self.error.clone());
        }
        let dir = self.path.parent().ok_or("Cannot create preference directory")?;
        std::fs::create_dir_all(dir).map_err(|_| "Cannot create preference directory")?;
        let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).mode(0o600).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(dir.join(".portable-settings.lock"));
        // SAFETY: flock on a descriptor this function owns.
        let lock = lock.ok().filter(|file| unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).ok_or("Preferences are busy")?;
        let current = read_bytes(&self.path)?;
        if current.is_some() != self.exists || current.as_deref().unwrap_or_default() != self.original {
            return Err("Preferences changed elsewhere. Reopen Start.".into());
        }
        let bytes = to_json(next);
        if bytes.len() > MAX_BYTES {
            return Err("Preferences exceed size limit".into());
        }
        if current.is_some() && next == &self.value {
            return Ok(());
        }
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let unique = gio::glib::uuid_string_random();
        if let (true, Some(current)) = (backup, &current) {
            write_new(&dir.join(format!("{name}.backup-{unique}")), current).map_err(|_| "Could not save preference backup")?;
        }
        let temporary = dir.join(format!(".menu-{unique}"));
        let written = write_new(&temporary, &bytes).and_then(|_| {
            // A new file is linked into place so a file created meanwhile is never replaced.
            if current.is_none() {
                std::fs::hard_link(&temporary, &self.path)
            } else {
                std::fs::set_permissions(&temporary, std::fs::Permissions::from_mode(0o600))?;
                std::fs::rename(&temporary, &self.path)
            }
        });
        let _ = std::fs::remove_file(&temporary);
        written.map_err(|_| format!("Could not save {}. Reopen Start if preferences changed.", self.path.display()))?;
        drop(lock);
        self.original = bytes;
        self.exists = true;
        self.value = next.clone();
        Ok(())
    }
}

pub fn read_pins(apps: &[Entry]) -> Preference {
    let mut saved = read_preference("favorites.json", json!(default_pins(apps)));
    if saved.error.is_empty() && !strings(Some(&saved.value)) {
        saved.error = "Invalid favorites list".into();
    }
    saved
}

pub fn read_recent() -> Preference {
    let mut saved = read_preference("recent.json", json!({"enabled": true, "items": []}));
    if !saved.error.is_empty() {
        return saved;
    }
    let empty = Map::new();
    let o = saved.value.as_object().unwrap_or(&empty);
    let limit = int(o.get("limit")).unwrap_or(20);
    let within = |key: &str, low, high| o.get(key).is_none_or(|v| bounded(v, low, high));
    if !o.get("enabled").is_some_and(Value::is_boolean)
        || !strings(o.get("items"))
        || o["items"].as_array().map_or(0, Vec::len) as i64 > limit
        || !within("limit", 1, 50)
        || !within("version", 1, 1)
        || !within("retention_days", 0, 365)
        || o.get("launched_at").is_some_and(|v| !v.is_object())
    {
        saved.error = "Invalid recent-program settings".into();
    } else if let Some(times) = o.get("launched_at").and_then(Value::as_object) {
        if times.len() > 50 || times.iter().any(|(key, stamp)| key.is_empty() || key.chars().count() > 4096 || !bounded(stamp, 0, 253402300799)) {
            saved.error = "Invalid timestamps".into();
        }
    }
    saved
}

fn stamp(o: &Value, id: &str) -> i64 {
    int(o.get("launched_at").and_then(|times| times.get(id))).unwrap_or(-1)
}
fn fresh(o: &Value, id: &str, now: i64, days: i64) -> bool {
    let time = stamp(o, id);
    time >= 0 && now >= time && now - time < days * 86400
}

/// Recorded desktop IDs, newest first, without the ones older than the retention period.
pub fn recent_items(o: &Value, now: i64) -> Vec<String> {
    if o.get("enabled").and_then(Value::as_bool) != Some(true) {
        return Vec::new();
    }
    let days = int(o.get("retention_days")).unwrap_or(0);
    string_list(o.get("items")).into_iter().filter(|id| days == 0 || fresh(o, id, now, days)).collect()
}

/// Change the recent-program file: record `id`, and/or change its settings.
pub fn update_history(id: &str, enabled: Option<bool>, clear: bool, limit: Option<i64>, days: Option<i64>) -> Result<(), String> {
    let mut pref = read_recent();
    if !pref.error.is_empty() {
        return Err(pref.error);
    }
    let before = pref.value.clone();
    let now = now();
    let mut items = recent_items(&before, now);
    let mut o = before.as_object().cloned().unwrap_or_default();
    let mut stamps = o.get("launched_at").and_then(Value::as_object).cloned().unwrap_or_default();
    for (key, value) in [("enabled", enabled.map(Value::from)), ("retention_days", days.map(Value::from)), ("limit", limit.map(Value::from))] {
        if let Some(value) = value {
            o.insert(key.into(), value);
        }
    }
    let on = o.get("enabled").and_then(Value::as_bool) == Some(true);
    let days = int(o.get("retention_days")).unwrap_or(0);
    if days != 0 {
        // Entries without a launch time have an unknown age: they expire rather than get a made-up time.
        items.retain(|key| fresh(&before, key, now, days));
    }
    if !id.is_empty() && on {
        items.retain(|x| x != id);
        items.insert(0, id.to_string());
        stamps.insert(id.to_string(), json!(now));
    }
    if clear || !on {
        items.clear();
    }
    items.truncate(int(o.get("limit")).unwrap_or(20).max(0) as usize);
    o.remove("launched_at");
    if days != 0 {
        let kept: Map<String, Value> = items.iter().filter_map(|key| Some((key.clone(), stamps.get(key)?.clone()))).collect();
        o.insert("launched_at".into(), Value::Object(kept));
    }
    o.insert("items".into(), json!(items));
    let next = Value::Object(o);
    if next != before {
        pref.save(&next, false)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, name: &str, executable: &str, keywords: &str, description: &str) -> Entry {
        let mut e = Entry { id: id.into(), name: name.into(), executable: executable.into(), description: description.into(), ..Entry::default() };
        index(&mut e, keywords);
        e
    }

    #[test]
    fn search_ranks_names_before_other_fields_and_ignores_case_and_accents() {
        let apps = [
            entry("ark.desktop", "Ark", "/usr/bin/ark", "zip;tar", "Archiving Tool"),
            entry("cafe.desktop", "Café Editor", "/usr/bin/true", "words script", ""),
            entry("fire.desktop", "Firefox", "firefox", "web", "Web Browser"),
            entry("karch.desktop", "KArchive", "karch", "", "ark helper"),
            entry("street.desktop", "Straße", "street", "", ""),
            entry("web.desktop", "Web", "epiphany", "", "Browser"),
        ];
        let found = |query: &str| search_apps(&apps, query);
        assert!(found("  ").is_empty());
        assert_eq!(found("CAFE scr"), ["cafe.desktop"]); // terms may match different fields
        assert_eq!(found("cafe\u{301}"), ["cafe.desktop"]); // decomposed accent
        assert_eq!(found("STRASSE"), ["street.desktop"]);
        assert_eq!(found("ark"), ["ark.desktop", "karch.desktop"]); // exact name, then description
        assert_eq!(found("firefox"), ["fire.desktop"]);
        assert_eq!(found("epiphany"), ["web.desktop"]); // executable basename
        assert_eq!(found("web"), ["web.desktop", "fire.desktop"]); // exact name before keyword
        assert_eq!(found("arch"), ["karch.desktop", "ark.desktop"]); // name substring before description prefix
        assert!(found("zzz").is_empty());
    }

    #[test]
    fn windows_identify_one_entry_or_none() {
        let mut apps = vec![Entry { id: "fixture.desktop".into(), filename: "/apps/fixture.desktop".into(), wm_class: "FixtureWM".into(), executable: "/usr/bin/true".into(), ..Entry::default() }];
        let s = |x: &str| vec![x.to_string()];
        assert_eq!(identify_app(&apps, &[], &s("fixturewm")).as_deref(), Some("fixture.desktop"));
        assert_eq!(identify_app(&apps, &s("/apps/fixture.desktop"), &[]).as_deref(), Some("fixture.desktop"));
        assert_eq!(identify_app(&apps, &s("fixture"), &[]).as_deref(), Some("fixture.desktop"));
        assert_eq!(identify_app(&apps, &[], &s("TRUE")).as_deref(), Some("fixture.desktop"));
        assert_eq!(identify_app(&apps, &[], &s("other")), None);
        apps.push(Entry { id: "other.desktop".into(), ..apps[0].clone() });
        assert_eq!(identify_app(&apps, &[], &s("fixturewm")), None); // ambiguous windows are not recorded
    }

    #[test]
    fn duplicate_keys_are_detected() {
        assert!(unique_object_keys(br#"{"a":1,"b":{"a":2},"c":["a","a"]}"#));
        assert!(!unique_object_keys(br#"{"enabled":false,"enabled":true}"#));
        assert!(!unique_object_keys(br#"{"a":1,"a":2}"#));
    }
}
