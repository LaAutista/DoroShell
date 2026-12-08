// SPDX-License-Identifier: GPL-2.0-or-later
//! Saved input choices, per-device restoration receipts and the autostart entry of the session helper.
use gio::glib;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

pub const ENABLED_PROP: &str = "Device Enabled";
pub const EVDEV_PROP: &str = "Device Accel Profile";
pub const LIBINPUT_PROP: &str = "libinput Accel Profile Enabled";
pub const AVAILABLE_PROP: &str = "libinput Accel Profiles Available";
pub const MARKER_PROP: &str = "_DOROSHELL_INPUT_INSTANCE";

#[derive(Debug)]
pub enum Error {
    /// Another DoroShell process holds the preferences lock.
    Busy,
    Fail(String),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Busy => f.write_str("Input preferences are busy."),
            Error::Fail(reason) => f.write_str(reason),
        }
    }
}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Fail(error.to_string())
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub fn fail<T>(reason: impl Into<String>) -> Result<T> {
    Err(Error::Fail(reason.into()))
}

pub fn digest(raw: &[u8]) -> String {
    glib::compute_checksum_for_data(glib::ChecksumType::Sha256, raw).map(Into::into).unwrap_or_default()
}

/// Compact JSON with sorted keys: the bytes Qt's QJsonDocument wrote, which revisions and archive names hash.
pub fn encode(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
            let body: Vec<String> = entries.iter().map(|(k, v)| format!("{}:{}", Value::from(k.as_str()), encode(v))).collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(items) => format!("[{}]", items.iter().map(encode).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

pub fn identity(fields: &[&str]) -> String {
    // RC2 persisted the SHA256 of json.dumps(fields), including spaces and ASCII escaping.
    let mut raw = String::from("[");
    for (i, field) in fields.iter().enumerate() {
        if i > 0 {
            raw += ", ";
        }
        raw.push('"');
        for unit in field.encode_utf16() {
            match unit {
                0x22 => raw += "\\\"",
                0x5c => raw += "\\\\",
                0x08 => raw += "\\b",
                0x0c => raw += "\\f",
                0x0a => raw += "\\n",
                0x0d => raw += "\\r",
                0x09 => raw += "\\t",
                32..=126 => raw.push(unit as u8 as char),
                _ => raw += &format!("\\u{unit:04x}"),
            }
        }
        raw.push('"');
    }
    digest((raw + "]").as_bytes())
}

pub fn value(kind: u32, format: u8, values: Value) -> Value {
    json!({"type": kind, "format": format, "values": values})
}

fn items(property: &Value) -> &[Value] {
    property["values"].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn is(v: &Value, n: i64) -> bool {
    v.as_f64() == Some(n as f64)
}
fn integer(v: &Value, max: i64) -> bool {
    v.as_f64().is_some_and(|f| f >= 0.0 && f <= max as f64 && f.fract() == 0.0)
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn object(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}
fn latin1(property: &Value) -> String {
    items(property).iter().map(|item| item.as_u64().unwrap_or(0) as u8 as char).collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub key: String,
    pub name: String,
    pub node: String,
    pub kind: String,
    pub driver: String,
    pub id: u16,
    pub enabled: bool,
    pub usable_mouse: bool,
    pub props: Map<String, Value>,
}
impl Device {
    /// The property as {type, format, values}, or an empty object when the device does not expose it.
    pub fn get(&self, prop: &str) -> Value {
        self.props.get(prop).cloned().unwrap_or_else(|| json!({}))
    }
    pub fn marker(&self) -> String {
        latin1(&self.get(MARKER_PROP))
    }
    pub fn node_bytes(&self) -> String {
        latin1(&self.get("Device Node"))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Capability {
    pub action: String,
    pub property: String,
    pub values: Value,
}

fn valid_flags(v: &Value) -> bool {
    let a = items(v);
    integer(&v["type"], 0xffff_ffff) && is(&v["format"], 8) && (a.len() == 2 || a.len() == 3) && a.iter().all(|item| integer(item, 1))
}
fn valid_value(name: &str, v: &Value) -> bool {
    let a = items(v);
    if name == LIBINPUT_PROP {
        return valid_flags(v) && a.iter().filter(|item| is(item, 1)).count() == 1;
    }
    (name == EVDEV_PROP || name == ENABLED_PROP)
        && integer(&v["type"], 0xffff_ffff)
        && a.len() == 1
        && is(&v["format"], if name == EVDEV_PROP { 32 } else { 8 })
        && integer(&a[0], if name == EVDEV_PROP { 0xffff_ffff } else { 1 })
}
/// The values that switch the option off: flat profile, evdev profile -1, or a disabled device.
pub fn target(name: &str, current: &Value) -> Value {
    if name == LIBINPUT_PROP {
        return if items(current).len() == 2 { json!([0, 1]) } else { json!([0, 1, 0]) };
    }
    if name == EVDEV_PROP {
        json!([0xffff_ffffu32])
    } else {
        json!([0])
    }
}
/// A profile may only be selected where the driver offers it.
fn offered(wanted: &[Value], available: &[Value]) -> bool {
    wanted.len() == available.len() && wanted.iter().zip(available).all(|(w, a)| !is(w, 1) || is(a, 1))
}

pub fn capability(d: &Device) -> Option<Capability> {
    let (name, action) = match (d.kind.as_str(), d.driver.as_str()) {
        ("touchpad", _) => (ENABLED_PROP, "touchpad"),
        ("mouse", "evdev") => (EVDEV_PROP, "acceleration"),
        ("mouse", "libinput") => {
            let available = d.get(AVAILABLE_PROP);
            let current = d.get(LIBINPUT_PROP);
            if !valid_value(LIBINPUT_PROP, &current) || !valid_flags(&available) || !is(&items(&available)[1], 1) || !offered(items(&current), items(&available)) {
                return None;
            }
            (LIBINPUT_PROP, "acceleration")
        }
        _ => return None,
    };
    let current = d.get(name);
    valid_value(name, &current).then(|| Capability { action: action.into(), property: name.into(), values: target(name, &current) })
}

pub fn other_mouse(devices: &[Device]) -> bool {
    devices.iter().any(|d| d.usable_mouse && d.enabled && d.get(ENABLED_PROP)["values"] == json!([1]))
}

pub trait Backend {
    fn devices(&mut self) -> Result<Vec<Device>>;
    /// Identifies the running X server, so receipts from an earlier server are never replayed.
    fn token(&mut self) -> Result<String>;
    fn mark(&mut self, device: &Device, marker: &str) -> Result<()>;
    fn write(&mut self, device: &Device, prop: &str, target: &Value) -> Result<()>;
}
impl<B: Backend + ?Sized> Backend for &mut B {
    fn devices(&mut self) -> Result<Vec<Device>> {
        (**self).devices()
    }
    fn token(&mut self) -> Result<String> {
        (**self).token()
    }
    fn mark(&mut self, device: &Device, marker: &str) -> Result<()> {
        (**self).mark(device, marker)
    }
    fn write(&mut self, device: &Device, prop: &str, target: &Value) -> Result<()> {
        (**self).write(device, prop, target)
    }
}

/// An exclusive flock, shared with the C++ helpers of an older install. Released on drop.
pub struct Lock(#[allow(dead_code)] fs::File);
impl Lock {
    pub fn new(path: &str, wait: bool) -> Result<Lock> {
        if fs::create_dir_all(Path::new(path).parent().unwrap_or(Path::new("/"))).is_err() {
            return fail("Cannot create input settings directory.");
        }
        let file = fs::OpenOptions::new().read(true).write(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path)?;
        if wait {
            file.lock()?;
        } else {
            match file.try_lock() {
                Ok(()) => {}
                Err(fs::TryLockError::WouldBlock) => return Err(Error::Busy),
                Err(fs::TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        Ok(Lock(file))
    }
}

pub struct Saved {
    /// File bytes; None when no preferences file exists yet.
    pub raw: Option<Vec<u8>>,
    pub data: Value,
}
impl Saved {
    pub fn revision(&self) -> String {
        digest(self.raw.as_deref().unwrap_or_default())
    }
}

#[derive(Default)]
pub struct Edit {
    pub key: String,
    pub rule: Value,
    pub stop: bool,
    pub undo_first_login: bool,
    pub global: Option<bool>,
    pub revision: String,
}
impl Edit {
    fn requested(&self) -> bool {
        !self.key.is_empty() || self.stop || self.global.is_some()
    }
}

fn hex(s: &str, length: usize) -> bool {
    s.len() == length && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn clean_path(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    format!("{}{}", if path.starts_with('/') { "/" } else { "" }, parts.join("/"))
}
fn mode(path: &str) -> Option<u32> {
    fs::metadata(path).ok().map(|m| m.permissions().mode() & 0o777)
}
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('`', "\\`").replace('$', "\\$").replace('%', "%%"))
}
fn valid_rule(r: &Value) -> bool {
    r["name"].is_string() && (r["action"] == "acceleration" || r["action"] == "touchpad") && r["enabled"].is_boolean()
}

pub struct Preferences {
    home: String,
    helper: String,
    path: String,
    startup: String,
    lock: String,
}

impl Preferences {
    /// `helper` is the session helper binary the autostart entry and the watcher start.
    pub fn new(home: &str, helper: &str) -> Result<Preferences> {
        let home = clean_path(home);
        if !home.starts_with('/') || !helper.starts_with('/') {
            return fail("Invalid input helper paths.");
        }
        Ok(Preferences {
            path: format!("{home}/.config/doroshell/input-preferences.json"),
            startup: format!("{home}/.config/autostart/doroshell-input.desktop"),
            lock: format!("{home}/.config/doroshell/input-preferences.lock"),
            helper: helper.into(),
            home,
        })
    }

    fn safe(&self, name: &str) -> Result<()> {
        if !name.starts_with(&format!("{}/", self.home)) || clean_path(name) != name {
            return fail("Preference path escapes HOME.");
        }
        let mut current = Path::new(name);
        loop {
            if current.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
                return fail("Refusing symlinked preference path.");
            }
            if current == Path::new(&self.home) {
                return Ok(());
            }
            current = current.parent().unwrap_or(Path::new(&self.home));
        }
    }

    pub fn watch_lock(&self) -> Result<String> {
        let path = format!("{}/.local/state/doroshell/input-watch.lock", self.home);
        self.safe(&path)?;
        Ok(path)
    }

    pub fn read(&self) -> Result<Saved> {
        self.safe(&self.path)?;
        if !Path::new(&self.path).exists() {
            return Ok(Saved { raw: None, data: json!({"version": 1, "rules": {}, "receipts": {}}) });
        }
        let raw = fs::read(&self.path)?;
        let data: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        let startup = &data["startup"];
        if !data.is_object()
            || !is(&data["version"], 1)
            || !data["rules"].is_object()
            || !data["receipts"].is_object()
            || !(startup.is_null() || ["pending", "installed", "removing"].contains(&text(startup)))
            || !(data.get("all_mice").is_none() || data["all_mice"].is_boolean())
        {
            return fail("Unsupported input preferences; existing file preserved.");
        }
        let (rules, receipts) = (object(&data["rules"]), object(&data["receipts"]));
        for (key, r) in &rules {
            if !hex(key, 64) || !valid_rule(r) || (r.get("auto").is_some() && (r["auto"] != true || r["action"] != "acceleration")) {
                return fail("Invalid saved input preference.");
            }
        }
        for (key, r) in &receipts {
            let name = text(&r["property"]);
            let Some(rule) = rules.get(key) else { return fail("Invalid input restoration identity.") };
            let property_fits = if rule["action"] == "acceleration" { name == EVDEV_PROP || name == LIBINPUT_PROP } else { name == ENABLED_PROP };
            if !property_fits || !r["token"].is_string() || !integer(&r["id"], 65535) || !r["node"].is_string() || (r.get("marker").is_some() && !hex(text(&r["marker"]), 32)) {
                return fail("Invalid input restoration identity.");
            }
            let (before, after) = (&r["before"], &r["after"]);
            if !valid_value(name, before) || !valid_value(name, after) || after["values"] != target(name, after) || before["type"] != after["type"] || items(before).len() != items(after).len() {
                return fail("Invalid saved input property.");
            }
        }
        Ok(Saved { raw: Some(raw), data })
    }

    /// Atomic replace with owner-only permissions: a crash leaves the old file or the new one.
    fn write(&self, name: &str, bytes: &[u8]) -> Result<()> {
        self.safe(name)?;
        if fs::create_dir_all(Path::new(name).parent().unwrap_or(Path::new("/"))).is_err() {
            return fail("Cannot create input preferences directory.");
        }
        let temporary = format!("{name}.{}.tmp", glib::uuid_string_random());
        let saved = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, name)
        })();
        if saved.is_err() {
            let _ = fs::remove_file(&temporary);
            return fail("Could not atomically save input preferences.");
        }
        Ok(())
    }
    fn store(&self, data: &Value) -> Result<()> {
        self.write(&self.path, encode(data).as_bytes())
    }

    fn payload(&self, legacy: bool) -> Vec<u8> {
        let command = if legacy { format!("\"/usr/bin/python\" {}", quote(&format!("{}/.local/share/doroshell/toolkit/input_preferences.py", self.home))) } else { quote(&self.helper) };
        format!("[Desktop Entry]\nType=Application\nName=DoroShell input preferences\nExec={command} --login\nOnlyShowIn=LXQt;\n").into_bytes()
    }

    /// The autostart entry's bytes if present; refuses an entry this program did not write.
    fn check_startup(&self, data: &Value) -> Result<Option<Vec<u8>>> {
        self.safe(&self.startup)?;
        if Path::new(&self.startup).exists() {
            let bytes = fs::read(&self.startup)?;
            if text(&data["startup"]).is_empty() || (bytes != self.payload(false) && bytes != self.payload(true)) || mode(&self.startup) != Some(0o600) {
                return fail("Input autostart entry is unowned or changed.");
            }
            return Ok(Some(bytes));
        }
        if data["startup"] == "installed" {
            return fail("Input autostart entry was removed elsewhere.");
        }
        Ok(None)
    }

    // Ownership is recorded before each write, so an interrupted creation or removal is recognised later.
    fn autostart(&self, data: &mut Value, required: bool) -> Result<()> {
        let existing = self.check_startup(data)?;
        if required {
            if !fs::metadata(&self.helper).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
                return fail("Install the native input helper before saving.");
            }
            if data["startup"] == "installed" && existing == Some(self.payload(false)) {
                return Ok(());
            }
            data["startup"] = json!("pending");
            self.store(data)?;
            self.write(&self.startup, &self.payload(false))?;
            data["startup"] = json!("installed");
            self.store(data)?;
        } else if !text(&data["startup"]).is_empty() {
            data["startup"] = json!("removing");
            self.store(data)?;
            self.check_startup(data)?;
            if Path::new(&self.startup).exists() && fs::remove_file(&self.startup).is_err() {
                return fail("Cannot remove input autostart entry.");
            }
            data["startup"] = Value::Null;
            self.store(data)?;
        }
        Ok(())
    }

    /// Whether anything is left for the session helper to manage.
    pub fn needed(data: &Value) -> bool {
        data["all_mice"] == true || data["receipts"].as_object().is_some_and(|r| !r.is_empty()) || data["rules"].as_object().is_some_and(|rules| rules.values().any(|r| r["enabled"] == true))
    }

    /// Seeds the "no acceleration on all mice" default on a first login. Returns whether to start watching.
    pub fn first_login(&self) -> Result<bool> {
        self.safe(&self.lock)?;
        let _guard = Lock::new(&self.lock, true)?;
        let Saved { raw, mut data } = self.read()?;
        if raw.is_some() && data["startup"] != "pending" {
            if data["startup"] != "installed" || self.check_startup(&data)? != Some(self.payload(true)) {
                return Ok(false);
            }
            // An RC2 install can already own the watcher desktop entry. Preserve the
            // user's rules and receipts while migrating that exact entry to native.
        } else if raw.is_none() {
            data["all_mice"] = json!(true);
            data["first_login_default"] = json!(true);
        }
        let needed = Self::needed(&data);
        self.autostart(&mut data, needed)?;
        Ok(needed)
    }

    /// Undoes only what `first_login` seeded; personal choices make it refuse.
    pub fn remove_first_login<B: Backend>(&self, backend: impl FnOnce() -> Result<B>) -> Result<()> {
        // Restoration first uses the usual per-device compare-and-set. Do not
        // connect to X when there are no device receipts, e.g. a headless removal.
        let mut saved = self.read()?;
        if saved.raw.is_none() {
            return Ok(());
        }
        if saved.data["first_login_default"] != true {
            if Self::needed(&saved.data) || !text(&saved.data["startup"]).is_empty() {
                return fail("Personal input rules are active. Stop managing devices in DoroShell Input before removal.");
            }
            return Ok(());
        }
        const DEFAULT_FIELDS: [&str; 6] = ["version", "rules", "receipts", "all_mice", "startup", "first_login_default"];
        if object(&saved.data).keys().any(|key| !DEFAULT_FIELDS.contains(&key.as_str())) {
            return fail("Unknown saved input settings; preserving the preferences.");
        }
        if object(&saved.data["rules"]).values().any(|r| r["auto"] != true || object(r).len() != 4) {
            return fail("Personal input rules are present. Preserving the preferences.");
        }
        let receipts = object(&saved.data["receipts"]);
        if !receipts.is_empty() {
            let edit = Edit { stop: true, undo_first_login: true, revision: saved.revision(), ..Default::default() };
            let mut backend = backend()?;
            let token = backend.token()?;
            if receipts.values().any(|r| r["token"] != token.as_str()) {
                return fail("Restore the input defaults from their original X11 session.");
            }
            if self.run(&mut backend, &edit)?.1 {
                return fail("Some input devices could not be restored. Restoration receipts were kept.");
            }
            saved = self.read()?;
        }
        self.safe(&self.lock)?;
        let _guard = Lock::new(&self.lock, true)?;
        let Saved { raw, mut data } = self.read()?;
        if raw != saved.raw || data["first_login_default"] != true || !object(&data["receipts"]).is_empty() {
            return fail("Input preferences changed while restoring. Retry removal.");
        }
        self.check_startup(&data)?;
        // Persist a disabled state before deleting the autostart. An interrupted
        // removal must never wake a watcher to manage freshly attached devices.
        data["all_mice"] = json!(false);
        let mut rules = object(&data["rules"]);
        for rule in rules.values_mut() {
            if rule["auto"] != true {
                return fail("Preserving a personal input rule.");
            }
            rule["enabled"] = json!(false);
        }
        data["rules"] = Value::Object(rules);
        self.store(&data)?;
        self.autostart(&mut data, false)?;
        if fs::remove_file(&self.path).is_err() {
            return fail("Could not remove the restored first-login defaults.");
        }
        Ok(())
    }

    /// Keeps the complete evidence of a receipt that can no longer be restored.
    fn archive(&self, key: &str, rule: &Value, receipt: &Value, reason: &str) -> Result<()> {
        let bytes = encode(&json!({"reason": reason, "key": key, "rule": rule, "receipt": receipt})).into_bytes();
        let name = format!("{}/.local/state/doroshell/input-restoration/{}.json", self.home, digest(&bytes));
        self.safe(&name)?;
        if Path::new(&name).exists() {
            if fs::read(&name)? != bytes || mode(&name) != Some(0o600) {
                return fail("Archived input restoration evidence changed.");
            }
            return Ok(());
        }
        self.write(&name, &bytes)
    }

    fn checkpoint(&self, data: &mut Value, rules: &Map<String, Value>, receipts: &Map<String, Value>) -> Result<()> {
        data["rules"] = Value::Object(rules.clone());
        data["receipts"] = Value::Object(receipts.clone());
        self.store(data)
    }

    /// Saves `edit` (if any), then applies or restores every saved choice on the devices present.
    /// Returns one message per choice and whether any choice could not be completed.
    pub fn run(&self, backend: &mut dyn Backend, edit: &Edit) -> Result<(Vec<String>, bool)> {
        self.safe(&self.lock)?;
        let _guard = Lock::new(&self.lock, false)?;
        let saved = self.read()?;
        let mut data = saved.data.clone();
        self.check_startup(&data)?;
        let mut rules = object(&data["rules"]);
        let mut receipts = object(&data["receipts"]);
        if edit.requested() {
            if saved.revision() != edit.revision {
                return fail("Preferences changed elsewhere; refresh before saving.");
            }
            if edit.undo_first_login && data["first_login_default"] != true {
                return fail("Input ownership changed before restoring first-login defaults.");
            }
            if !edit.undo_first_login {
                data.as_object_mut().map(|d| d.remove("first_login_default"));
            }
            if edit.stop {
                data["all_mice"] = json!(false);
                for rule in rules.values_mut() {
                    rule["enabled"] = json!(false);
                }
            } else if let Some(global) = edit.global {
                data["all_mice"] = json!(global);
            } else {
                let r = &edit.rule;
                if !hex(&edit.key, 64) || !valid_rule(r) {
                    return fail("Invalid input request.");
                }
                if receipts.contains_key(&edit.key) && rules.get(&edit.key).map(|old| &old["action"]) != Some(&r["action"]) {
                    return fail("Restore the saved action before changing it.");
                }
                rules.insert(edit.key.clone(), json!({"name": r["name"], "action": r["action"], "enabled": r["enabled"]}));
            }
        }
        for rule in rules.values_mut() {
            if rule["auto"] == true {
                rule["enabled"] = json!(data["all_mice"] == true);
            }
        }
        data["rules"] = Value::Object(rules.clone());
        let required = Self::needed(&data);
        self.autostart(&mut data, required)?;
        if edit.requested() {
            self.checkpoint(&mut data, &rules, &receipts)?;
        }
        if !required {
            return Ok((vec!["No managed input changes remain. Saved choices and archived evidence are retained.".into()], false));
        }
        let devices = backend.devices()?;
        let session = backend.token()?;
        let unique = |list: &[Device], key: &str| -> Option<Device> {
            let mut found = list.iter().filter(|d| d.key == key);
            found.next().filter(|_| found.next().is_none()).cloned()
        };
        if data["all_mice"] == true {
            for d in &devices {
                if capability(d).is_some_and(|cap| cap.action == "acceleration") && !rules.contains_key(&d.key) && unique(&devices, &d.key).is_some() {
                    rules.insert(d.key.clone(), json!({"name": d.name, "action": "acceleration", "enabled": true, "auto": true}));
                }
            }
        }
        let mut messages = Vec::new();
        let mut incomplete = false;
        let mut keys: Vec<String> = rules.keys().cloned().collect();
        keys.sort();
        for key in keys {
            let rule = rules[&key].clone();
            let mut receipt = receipts.get(&key).cloned();
            let mut name = text(&rule["name"]).to_string();
            macro_rules! report {
                ($message:expr) => {
                    messages.push(format!("{name}: {}", $message))
                };
            }
            macro_rules! skip {
                ($message:expr) => {{
                    report!($message);
                    incomplete = true;
                    continue;
                }};
            }
            let enabling = rule["enabled"] == true;
            if receipt.as_ref().is_some_and(|r| r["token"] != session.as_str()) {
                self.archive(&key, &rule, receipt.as_ref().unwrap(), "previous-x-server-session")?;
                receipts.remove(&key);
                receipt = None;
                self.checkpoint(&mut data, &rules, &receipts)?;
                report!("previous-session restoration evidence archived.");
            }
            if !enabling && receipt.is_none() {
                report!("unmanaged; no current-session change to restore.");
                continue;
            }
            let Some(mut dev) = unique(&devices, &key) else { skip!("configured; absent or ambiguous, not applied.") };
            name = dev.name.clone();
            let Some(cap) = capability(&dev).filter(|cap| rule["action"] == cap.action.as_str()) else { skip!("configured; unsupported current driver/property, not applied.") };
            let prop = cap.property.as_str();
            if cap.action == "touchpad" && enabling && !other_mouse(&devices) {
                skip!("another enabled identified mouse is required.");
            }
            if let Some(r) = &receipt {
                if !is(&r["id"], dev.id.into()) || r["node"] != dev.node.as_str() || (r.get("marker").is_some() && r["marker"] != dev.marker().as_str()) {
                    self.archive(&key, &rule, r, "device-reconnected")?;
                    receipts.remove(&key);
                    receipt = None;
                    self.checkpoint(&mut data, &rules, &receipts)?;
                    report!("reconnected; previous-instance restoration evidence archived.");
                    if !enabling {
                        continue;
                    }
                } else if r["property"] != prop {
                    skip!("driver property changed; restoration refused.");
                }
            }
            let mut current = dev.get(prop);
            if receipt.as_ref().is_some_and(|r| current != r["before"] && current != r["after"]) {
                skip!("property changed elsewhere; restore/apply refused.");
            }
            if receipt.is_none() {
                // Stamp this device instance first: a replacement on the same id and node never carries the marker.
                let marker = glib::uuid_string_random().replace('-', "");
                if let Err(error) = backend.mark(&dev, &marker) {
                    skip!(format!("configured, apply failed: {error}"));
                }
                let Some(marked) = unique(&backend.devices()?, &key).filter(|m| m.id == dev.id && m.node == dev.node && m.marker() == marker && capability(m).as_ref() == Some(&cap)) else {
                    skip!("device changed during apply; not applied.")
                };
                dev = marked;
                current = dev.get(prop);
                let mut desired = current.clone();
                desired["values"] = cap.values.clone();
                let fresh = json!({"token": session, "id": dev.id, "node": dev.node, "marker": marker, "property": prop, "before": current, "after": desired});
                receipts.insert(key.clone(), fresh.clone());
                receipt = Some(fresh);
                self.checkpoint(&mut data, &rules, &receipts)?;
            }
            let desired = receipt.unwrap()[if enabling { "after" } else { "before" }].clone();
            if prop == LIBINPUT_PROP && current != desired && !offered(items(&desired), items(&dev.get(AVAILABLE_PROP))) {
                skip!("saved profile is no longer offered by the driver; not written.");
            }
            match if current != desired { backend.write(&dev, prop, &desired) } else { Ok(()) } {
                Ok(()) => {
                    if !enabling {
                        receipts.remove(&key);
                    }
                    report!(if enabling { "applied and read back." } else { "prior property restored." });
                }
                Err(error) => {
                    report!(format!("configured, apply failed: {error}"));
                    incomplete = true;
                }
            }
            self.checkpoint(&mut data, &rules, &receipts)?;
        }
        self.checkpoint(&mut data, &rules, &receipts)?;
        if !Self::needed(&data) {
            self.autostart(&mut data, false)?;
        }
        Ok((messages, incomplete))
    }

    /// Starts the session helper now, so a choice also reaches devices connected later in this session.
    pub fn start_watcher(&self) -> Result<()> {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        match Command::new(&self.helper).arg("--login").env("HOME", &self.home).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn() {
            Ok(mut child) => {
                // Reap it if it exits first; it outlives this process otherwise.
                std::thread::spawn(move || child.wait());
                Ok(())
            }
            Err(_) => fail("The preferences were saved, but the input watcher could not start."),
        }
    }
}
