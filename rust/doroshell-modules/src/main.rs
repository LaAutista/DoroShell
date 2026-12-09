// SPDX-License-Identifier: GPL-2.0-or-later
mod edit;
mod folders;
mod options;
mod workspace_live;
use doroshell_setup::files::{self, absent, bytes, path, read, read_limit, write, Lock, Result};
use options::{paths, Data};
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsString,
    fs,
    io::Read,
    os::unix::{ffi::OsStringExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const STATE: &str = ".local/state/doroshell-native";
const HELP:&str="doroshell-modules MODULE [--home HOME] [--plan|--apply|--undo|--recover|--status|--suspend|--resume] [--claim ID] [--taskbar-size small|medium|large] [--taskbar-style icons|standard] [--replace-start-shortcut]";
struct Request {
    module: String,
    action: String,
    home: PathBuf,
    claim: String,
    input: Value,
    session: String,
}
impl Request {
    fn parse() -> Result<Self> {
        let mut request = Request {
            module: String::new(),
            action: String::new(),
            home: env::var_os("HOME").unwrap_or_default().into(),
            claim: String::new(),
            input: json!({}),
            session: String::new(),
        };
        let mut expanded = Vec::new();
        for a in env::args_os().skip(1) {
            let raw = a.as_encoded_bytes();
            if let Some(i) = raw.iter().position(|b| *b == b'=') {
                if matches!(
                    &raw[..i],
                    b"--home"
                        | b"--claim"
                        | b"--taskbar-size"
                        | b"--taskbar-style"
                        | b"--prepare-session"
                        | b"--finish-session"
                ) {
                    expanded.push(OsString::from_vec(raw[..i].to_vec()));
                    expanded.push(OsString::from_vec(raw[i + 1..].to_vec()));
                    continue;
                }
            }
            expanded.push(a);
        }
        let mut args = expanded.into_iter();
        while let Some(a) = args.next() {
            let a = a.to_str().ok_or("Invalid argument")?;
            let mut take = || args.next().ok_or("Missing option value");
            let mut word = || -> Result<String> {
                take()?
                    .into_string()
                    .map_err(|_| "Invalid option value".into())
            };
            match a {
                "--home" => request.home = take()?.into(),
                "--claim" => request.claim = word()?,
                "--taskbar-size" => request.input["size"] = json!(word()?),
                "--taskbar-style" => request.input["style"] = json!(word()?),
                "--replace-start-shortcut" => request.input["replace"] = json!(true),
                "--help" | "-h" => {
                    request.action = "help".into();
                    return Ok(request);
                }
                "--login" | "--prepare-session" | "--finish-session" | "--plan" | "--apply"
                | "--undo" | "--status" | "--recover" | "--suspend" | "--resume" => {
                    if !request.action.is_empty() {
                        return Err("Choose one operation".into());
                    }
                    request.action = a[2..].into();
                    if a.ends_with("-session") {
                        request.session = word()?;
                    }
                }
                x if options::NAMES.contains(&x) && request.module.is_empty() => {
                    request.module = x.into()
                }
                _ => return Err("Expected one optional module and its options".into()),
            }
        }
        if request.module.is_empty() {
            return Err("Expected one optional module".into());
        }
        if request.action.is_empty() {
            request.action = "plan".into();
        }
        if request.home == Path::new("/") {
            return Err("Expected an owned canonical home".into());
        }
        files::home_ok(&request.home)?;
        if request.claim.len() > 128
            || !request
                .claim
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err("Invalid claim identifier".into());
        }
        for (key, name) in [
            ("size", "taskbar-size"),
            ("style", "taskbar"),
            ("replace", "start-shortcut"),
        ] {
            if request.input.get(key).is_some() && request.module != name {
                return Err(format!("Select {name}").into());
            }
        }
        if matches!(request.action.as_str(), "suspend" | "resume")
            && (request.claim.is_empty() || request.input != json!({}))
        {
            return Err("A layer change requires only its deployment --claim".into());
        }
        if request.action == "login"
            && (request.module != "single-desktop"
                || !request.claim.is_empty()
                || request.input != json!({}))
        {
            return Err("Only single-desktop supports --login".into());
        }
        if request.action.ends_with("-session")
            && (request.module != "single-desktop"
                || !matches!(request.session.as_str(), "openbox" | "xfwm4")
                || !request.claim.is_empty()
                || request.input != json!({}))
        {
            return Err("Expected an existing single-desktop session layer".into());
        }
        Ok(request)
    }
}
fn data(s: &Value) -> Result<Option<Vec<u8>>> {
    if s == &absent() {
        Ok(None)
    } else {
        Ok(Some(bytes(s)?))
    }
}
fn state(b: Option<&[u8]>, base: &Value) -> Value {
    b.map_or_else(absent, |b| {
        files::present(b, base["mode"].as_u64().unwrap_or(0o600) as u32)
    })
}
fn effective(name: &str, original: &Value) -> Result<Value> {
    if original != &absent() || !options::inherited(name) {
        return Ok(original.clone());
    }
    let roots = env::var_os("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
    for root in env::split_paths(&roots)
        .filter(|p| !p.as_os_str().is_empty())
        .chain([PathBuf::from("/usr/share")])
    {
        if !root.is_absolute() {
            return Err("Unexpected relative system configuration directory".into());
        }
        let candidate = root.join(name.strip_prefix(".config/").unwrap());
        if !candidate.try_exists()? {
            continue;
        }
        let f = fs::File::open(&candidate)?;
        if !f.metadata()?.is_file() {
            return Err("Invalid distribution defaults".into());
        }
        let mut buf = Vec::new();
        f.take(1024 * 1024 + 1).read_to_end(&mut buf)?;
        if buf.is_empty() || buf.len() > 1024 * 1024 {
            return Err("Invalid distribution defaults".into());
        }
        return Ok(files::present(&buf, 0o600));
    }
    Err(format!("Missing distribution defaults for {name}").into())
}
fn openbox(j: &Value) -> bool {
    j["files"].get(options::OPENBOX).is_some()
}
fn load(f: &Path, m: &str) -> Result<Option<Value>> {
    let raw = read_limit(f, 24 * 1024 * 1024)?;
    if raw == absent() {
        return Ok(None);
    }
    let j: Value = serde_json::from_slice(&bytes(&raw)?)?;
    let entries = j["files"]
        .as_object()
        .ok_or("Invalid optional-module receipt")?;
    let expected = paths(m, openbox(&j));
    if raw["mode"] != 0o600
        || j["version"] != 1
        || j["module"] != m
        || !matches!(
            j["phase"].as_str(),
            Some("applying" | "installed" | "undoing" | "suspending" | "suspended" | "resuming")
        )
        || !j["options"].is_object()
        || (m == "file-manager" && !j["options"]["directory_default"].is_boolean())
        || !j["claim"].is_string()
        || (m != "file-manager" && entries.len() != expected.len())
        || !entries.keys().all(|n| expected.contains(&n.as_str()))
    {
        return Err("Invalid optional-module receipt".into());
    }
    if let Some(t) = j.get("workspace_transition") {
        if m != "single-desktop"
            || !matches!(t["target"].as_str(), Some("openbox" | "xfwm4"))
            || !t["active"].is_boolean()
            || t.get("standalone").is_some_and(|v| !v.is_boolean())
        {
            return Err("Invalid workspace transition".into());
        }
    }
    if let Some(active) = j.get("workspace_daemon") {
        if !active.is_boolean() || m != "single-desktop" || openbox(&j) {
            return Err("Invalid workspace daemon checkpoint".into());
        }
    }
    for entry in entries.values() {
        for k in ["original", "effective", "from", "to", "installed"] {
            files::validate(&entry[k])?;
        }
    }
    Ok(Some(j))
}
fn workspace_count(state: &Value) -> Result<Option<(String, String)>> {
    doroshell_setup::xfconf::property(
        edit::text(data(state)?.as_deref())?,
        "/general/workspace_count",
    )
}

// xfconfd can rewrite its entire channel while an optional layer is suspended.
// If it flushed the exact retired value, keep the unowned keys and put the
// recorded prior workspace count back into the baseline for resume or rollback.
fn suspended_baseline(j: &Value, current: &Value) -> Result<Value> {
    let e = &j["files"][doroshell_setup::xfconf::FILE];
    if j["workspace_daemon"] != true || workspace_count(current)? != workspace_count(&e["from"])? {
        return Ok(current.clone());
    }
    if current == &e["from"] {
        return Ok(e["to"].clone());
    }
    set_workspace(current, &e["to"])
}

fn set_workspace(current: &Value, desired: &Value) -> Result<Value> {
    let original = workspace_count(desired)?;
    let s = doroshell_setup::xfconf::with_property(
        edit::text(data(current)?.as_deref())?,
        "/general/workspace_count",
        original.as_ref().map_or("int", |v| &v.0),
        original.as_ref().map(|v| v.1.as_str()),
    )?;
    Ok(state(Some(s.as_bytes()), current))
}

fn finish_target(name: &str, current: &Value, entry: &Value) -> Result<Value> {
    if current == &entry["from"] || current == &entry["to"] {
        return Ok(entry["to"].clone());
    }
    // xfconfd serializes the shared channel and other layers own different
    // properties in it. Accept only the two journaled values of our own key.
    if name == doroshell_setup::xfconf::FILE
        && current["exists"] == true
        && (current["mode"] == entry["from"]["mode"] || current["mode"] == entry["to"]["mode"])
    {
        let cur = workspace_count(current)?;
        let target = workspace_count(&entry["to"])?;
        if cur == target {
            return Ok(current.clone());
        }
        if cur == workspace_count(&entry["from"])? {
            return set_workspace(current, &entry["to"]);
        }
    }
    Err(format!("File changed since the module transaction: {name}").into())
}

fn save(f: &Path, j: &Value) -> Result<()> {
    files::atomic(f, &serde_json::to_vec(j)?, 0o600)
}
fn finish(home: &Path, f: &Path, j: &mut Value) -> Result<()> {
    let entries = j["files"].as_object().ok_or("Invalid module files")?;
    for (name, e) in entries {
        let now = read(&path(home, name)?)?;
        finish_target(name, &now, e)?;
    }
    if j["phase"] == "undoing" {
        if let Some(e) = entries.get(doroshell_setup::xfconf::FILE) {
            let disk = read(&path(home, doroshell_setup::xfconf::FILE)?)?;
            workspace_live::restore(
                home,
                &workspace_count(&e["from"])?,
                &workspace_count(&e["to"])?,
                workspace_count(&disk)? == workspace_count(&e["to"])?,
            )?;
        }
    }
    for (name, e) in entries {
        let target = path(home, name)?;
        let now = read(&target)?;
        let desired = finish_target(name, &now, e)?;
        if now != desired {
            write(&target, &desired)?;
        }
    }
    if j["phase"] == "undoing" {
        return write(f, &absent());
    }
    j["phase"] = if j["phase"] == "suspending" {
        json!("suspended")
    } else {
        json!("installed")
    };
    save(f, j)
}
fn pending(j: &Value) -> bool {
    !j.is_null() && j["phase"] != "installed" && j["phase"] != "suspended"
}
fn require_panel(home: &Path) -> Result<()> {
    for n in ["panel.json", "migration.json"] {
        let raw = read_limit(&path(home, &format!("{STATE}/{n}"))?, 32 * 1024 * 1024)?;
        if raw == absent() {
            continue;
        }
        let j: Value = serde_json::from_slice(&bytes(&raw)?)?;
        if j["phase"] != "installed" {
            return Err("Complete the pending panel deployment first".into());
        }
        if n == "panel.json"
            || j["files"]
                .get(".local/bin/doroshell-native-panel")
                .is_some()
        {
            return Ok(());
        }
    }
    Err("Stage the native DoroShell panel first".into())
}
fn executable(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}
fn owns_shortcut(home: &Path) -> Result<bool> {
    let mut owned = false;
    for n in ["start-key.json", "session.json"] {
        let s = read_limit(&path(home, &format!("{STATE}/{n}"))?, 24 * 1024 * 1024)?;
        if s != absent() {
            if serde_json::from_slice::<Value>(&bytes(&s)?)?["phase"] != "installed" {
                return Err("Complete the pending shortcut transaction first".into());
            }
            owned = true;
        }
    }
    Ok(owned)
}
fn apply(r: &Request, f: &Path, j: &Value, action: &str, as_openbox: bool) -> Result<()> {
    let m = r.module.as_str();
    let home = &r.home;
    let undo = matches!(action, "undo" | "suspend" | "plan-undo");
    let resume = action == "resume";
    let panel = paths(m, as_openbox).contains(&options::PANEL);
    if !undo {
        if m == "single-desktop" && !as_openbox {
            let owner = read_limit(
                &path(home, ".local/state/doroshell-native/wm.json")?,
                24 * 1024 * 1024,
            )?;
            if owner != absent()
                && serde_json::from_slice::<Value>(&bytes(&owner)?)?["legacy_single_desktop"]
                    == true
            {
                return Err("The migrated session owns the workspace count".into());
            }
        }
        if panel {
            require_panel(home)?;
        }
        if m == "taskbar-drag" {
            options::task_panel(edit::text(
                data(&read(&path(home, options::PANEL)?)?)?.as_deref(),
            )?)?;
            println!("Dragging is built into the selected native taskbar.");
            return Ok(());
        }
        if m.ends_with("-dark") {
            if path(home, ".local/state/doroshell/theme.json")?.try_exists()? {
                return Err("The active DoroShell theme owns the application colour scheme".into());
            }
            if !Path::new("/usr/share/color-schemes/BreezeDark.colors").is_file() {
                return Err("Install breeze with the Breeze Dark colour scheme first".into());
            }
        }
        if m == "start-shortcut"
            && path(home, ".local/state/lxqt-comfort/menu-integration.json")?.try_exists()?
        {
            return Err("Restore legacy shortcut integration before changing Alt+F1".into());
        }
    }
    let previous = if resume { &Value::Null } else { &j["files"] };
    if m == "file-manager" && !undo && !previous.is_null() {
        // Desktop defaults are seeded once. Later edits belong to the user.
        return Ok(());
    }
    let mut opts = if j.is_null() {
        json!({"size":"medium","style":"icons","replace":false})
    } else {
        j["options"].clone()
    };
    for (k, v) in r.input.as_object().unwrap() {
        opts[k] = v.clone();
    }
    if m == "file-manager" && j.is_null() {
        opts["directory_default"] = json!(!folders::has_directory_choice(home)?);
    }
    let mut records = json!({});
    let mut base = Data::new();
    for &n in paths(m, as_openbox) {
        if m == "file-manager"
            && (folders::personal_link(home, n)
                || (n == options::MIME && opts["directory_default"] != true)
                || (!previous.is_null() && previous.get(n).is_none()))
        {
            continue;
        }
        let s = read(&path(home, n)?)?;
        let p = previous.get(n);
        let rebased = if resume && n == doroshell_setup::xfconf::FILE {
            suspended_baseline(j, &s)?
        } else {
            s.clone()
        };
        let original = p.map_or(&rebased, |e| &e["original"]);
        let inherited = if let Some(e) = p {
            e["effective"].clone()
        } else {
            effective(n, original)?
        };
        base.insert(n, data(&inherited)?);
        records[n] = json!({"original":original,"effective":inherited,"from":s});
    }
    let bin = env::current_exe()?;
    let bin = bin.parent().ok_or("Missing binary directory")?;
    for (k, n) in [
        ("start", "doroshell-start"),
        ("clipboard", "doroshell-clipboard"),
        ("modules", "doroshell-modules"),
    ] {
        if m == "file-manager" {
            break;
        }
        if k == "modules" && (m != "single-desktop" || as_openbox) {
            continue;
        }
        let p = bin.join(n);
        opts[k] = json!(p.to_str().ok_or("Unsupported executable path")?);
        if !undo
            && ((k == "start" && m == "start-shortcut") || (k == "clipboard" && m == "clipboard"))
            && !executable(&p)
        {
            return Err(format!("Install {n} first").into());
        }
    }
    if !undo && m == "clipboard" && !path(home, options::CLIP_ENTRY)?.try_exists()? {
        return Err("Install the native clipboard launcher first".into());
    }
    let prev_opts = if j.is_null() { &opts } else { &j["options"] };
    let old = options::edits(
        home,
        m,
        as_openbox,
        if previous.is_null() { &opts } else { prev_opts },
        &base,
    )?;
    let new = options::edits(
        home,
        m,
        as_openbox,
        if undo { prev_opts } else { &opts },
        &base,
    )?;
    if m == "start-shortcut" && owns_shortcut(home)? {
        if !j.is_null() && !resume {
            return Err("Both the session and optional module claim Alt+F1".into());
        }
        for e in &new {
            if e.get(base[e.file].as_deref())? != e.desired {
                return Err("The session owns Alt+F1 and its binding differs".into());
            }
        }
        println!("Alt+F1 belongs to the native session shortcuts.");
        return Ok(());
    }
    let mut changed = false;
    for &n in paths(m, as_openbox) {
        if !base.contains_key(n) {
            continue;
        }
        if m == "file-manager" && !new.iter().any(|e| e.file == n) {
            records.as_object_mut().unwrap().remove(n);
            continue;
        }
        let current = &records[n]["from"];
        let pristine = &base[n];
        let mut installed = pristine.clone();
        let mut actual = if previous.is_null() && current == &absent() {
            pristine.clone()
        } else {
            data(current)?
        };
        for e in old.iter().filter(|e| e.file == n) {
            installed = e.set(installed, &e.desired)?;
            if !previous.is_null() && m != "file-manager" && e.get(actual.as_deref())? != e.desired
            {
                return Err(format!("Personal edit to a managed setting: {n}").into());
            }
        }
        if !previous.is_null()
            && m != "file-manager"
            && (current == &absent() || current["mode"] != previous[n]["installed"]["mode"])
        {
            return Err(format!("Managed file removed or permissions changed: {n}").into());
        }
        let target = if m == "file-manager" && undo {
            folders::restore(n, current, &previous[n], &new)?
        } else if undo && actual == installed {
            records[n]["original"].clone()
        } else {
            for e in new.iter().filter(|e| e.file == n) {
                let target = if undo {
                    e.get(pristine.as_deref())?
                } else {
                    e.desired.clone()
                };
                actual = e.set(actual, &target)?;
            }
            state(actual.as_deref(), current)
        };
        if *current != target {
            changed = true;
            println!("{n}");
        }
        records[n]["to"] = target.clone();
        records[n]["installed"] = target;
    }
    if matches!(action, "plan" | "plan-undo")
        || (!undo && !previous.is_null() && opts == *prev_opts && !changed)
    {
        return Ok(());
    }
    let phase = match action {
        "suspend" => "suspending",
        "resume" => "resuming",
        "undo" => "undoing",
        _ => "applying",
    };
    let mut result = json!({"version":1,"module":m,"phase":phase,"options":if undo{prev_opts}else{&opts},"claim":if j.is_null(){r.claim.as_str()}else{j["claim"].as_str().unwrap()},"files":records});
    if action == "suspend" && m == "single-desktop" && !as_openbox {
        let old = &result["files"][doroshell_setup::xfconf::FILE]["from"];
        if workspace_live::holds(home, &workspace_count(old)?)? {
            result["workspace_daemon"] = json!(true);
        }
    }
    if let Some(t) = j.get("workspace_transition") {
        result["workspace_transition"] = t.clone();
    }
    save(f, &result)?;
    finish(home, f, &mut result)
}

// The old native release also reads version 1, but expects exactly one Openbox
// file in a single-desktop receipt. Keep the source shape until it is suspended,
// then construct the destination shape before resuming over the new base.
fn session(
    r: &Request,
    f: &Path,
    mut j: Value,
    target_openbox: bool,
    prepare_only: bool,
) -> Result<()> {
    let target = if target_openbox { "openbox" } else { "xfwm4" };
    if pending(&j) {
        let deleting = j["phase"] == "undoing";
        finish(&r.home, f, &mut j)?;
        if deleting {
            return Ok(());
        }
    }
    if j.get("workspace_transition").is_none() && openbox(&j) == target_openbox {
        return Ok(());
    }
    let active = j["workspace_transition"]["active"]
        .as_bool()
        .unwrap_or(j["phase"] == "installed");
    let mut transition = json!({"target":target,"active":active});
    if matches!(r.action.as_str(), "apply" | "resume")
        || (r.action == "recover" && j["workspace_transition"]["standalone"] == true)
    {
        transition["standalone"] = json!(true);
    }
    if j.get("workspace_transition") != Some(&transition) {
        j["workspace_transition"] = transition;
        save(f, &j)?;
    }
    if openbox(&j) != target_openbox && j["phase"] == "installed" {
        apply(r, f, &j, "suspend", openbox(&j))?;
        j = load(f, "single-desktop")?.ok_or("Lost workspace receipt during suspension")?;
    }
    if prepare_only {
        return Ok(());
    }
    if openbox(&j) != target_openbox {
        if j["phase"] != "suspended" {
            return Err("The previous workspace settings are still active".into());
        }
        if target_openbox && j["workspace_daemon"] == true {
            // The final destination is Openbox. A same-WM restage never changes
            // the live workspace count while its optional layer is suspended.
            let n = doroshell_setup::xfconf::FILE;
            let dest = path(&r.home, n)?;
            let actual = read(&dest)?;
            let e = &j["files"][n];
            let restored = finish_target(n, &actual, e)?;
            workspace_live::restore(
                &r.home,
                &workspace_count(&e["from"])?,
                &workspace_count(&e["to"])?,
                workspace_count(&actual)? == workspace_count(&e["to"])?,
            )?;
            if actual != restored {
                if read(&dest)? != actual {
                    return Err("Concurrent edit to retired workspace settings".into());
                }
                write(&dest, &restored)?;
            }
        }
        let mut pending_files = json!({});
        for &n in paths("single-desktop", target_openbox) {
            let s = read(&path(&r.home, n)?)?;
            pending_files[n] = json!({"from":s,"to":s,"effective":s,"original":s,"installed":s});
        }
        j["files"] = pending_files;
        j.as_object_mut().unwrap().remove("workspace_daemon");
        save(f, &j)?;
    }
    if active && j["phase"] == "suspended" {
        apply(r, f, &j, "resume", target_openbox)?;
        j = load(f, "single-desktop")?.ok_or("Lost workspace receipt during restore")?;
    }
    j.as_object_mut().unwrap().remove("workspace_transition");
    save(f, &j)
}

fn login(home: &Path, j: &Value) -> Result<()> {
    use doroshell_setup::xfconf;
    if j["phase"] != "installed" || openbox(j) || j.get("workspace_transition").is_some() {
        return Ok(());
    }
    if env::var_os("HOME").as_deref() != Some(home.as_os_str()) {
        return Err("Workspace login belongs to the current session home".into());
    }
    // Keep an explicit change made after installation. The daemon can start
    // with a stale value even though the next-login file already contains 1.
    let state = read(&path(home, xfconf::FILE)?)?;
    let disk = xfconf::property(
        edit::text(data(&state)?.as_deref())?,
        "/general/workspace_count",
    )?;
    let baseline = xfconf::property(
        edit::text(data(&j["files"][xfconf::FILE]["effective"])?.as_deref())?,
        "/general/workspace_count",
    )?;
    if disk != Some(("int".into(), "1".into())) && disk != baseline {
        return Ok(());
    }
    const KEY: &str = "/general/workspace_count";
    let query = |args: &[&str]| -> Result<std::process::Output> {
        Ok(Command::new("xfconf-query")
            .args(["-c", "xfwm4"])
            .args(args)
            .output()?)
    };
    let previous = query(&["-p", KEY])?;
    if previous.status.success() && std::str::from_utf8(&previous.stdout)?.trim() == "1" {
        return Ok(());
    }
    let result = if previous.status.success() {
        query(&["-p", KEY, "-s", "1"])?
    } else {
        let list = query(&["-l"])?;
        if !list.status.success()
            || std::str::from_utf8(&list.stdout)?
                .lines()
                .any(|l| l.trim() == KEY)
        {
            return Err("Could not read the current Xfwm4 workspace count".into());
        }
        query(&["-p", KEY, "-n", "-t", "int", "-s", "1"])?
    };
    if !result.status.success() {
        return Err("Could not set Xfwm4 workspace count".into());
    }
    let check = query(&["-p", KEY])?;
    if !check.status.success() || std::str::from_utf8(&check.stdout)?.trim() != "1" {
        return Err("Xfwm4 did not keep the requested workspace count".into());
    }
    Ok(())
}

fn run(r: &Request) -> Result<()> {
    let m = r.module.as_str();
    let action = r.action.as_str();
    if action == "help" {
        println!("{HELP}\nModules: {}", options::NAMES.join(", "));
        return Ok(());
    }
    let dir = format!("{STATE}/modules");
    let f = path(&r.home, &format!("{dir}/{m}.json"))?;
    let legacy = path(&r.home, &format!(".local/state/doroshell/{m}.json"))?;
    let layer = matches!(action, "suspend" | "resume");
    let switching = action.ends_with("-session");
    if (layer || switching || action == "login") && !f.try_exists()? {
        return Ok(());
    }
    let mut locks = Vec::new();
    if !matches!(action, "status" | "plan") {
        locks.push(Lock::acquire(&path(
            &r.home,
            &format!("{dir}/options.lock"),
        )?)?);
        if paths(m, false).contains(&options::PANEL) {
            locks.push(Lock::acquire(&path(
                &r.home,
                ".local/state/doroshell/native-panel.lock",
            )?)?);
        }
        if m == "single-desktop" {
            locks.push(Lock::acquire(&path(
                &r.home,
                ".local/state/doroshell-native/xfwm4.lock",
            )?)?);
        }
        if m == "single-desktop" || m.ends_with("-dark") {
            locks.push(Lock::acquire(&path(
                &r.home,
                ".local/state/doroshell/theme.lock",
            )?)?);
        }
    }
    let mut j = load(&f, m)?.unwrap_or(Value::Null);
    let rc2 = legacy.try_exists()?;
    let suspended = j["phase"] == "suspended";
    if (layer && j.is_null())
        || (action != "status" && !r.claim.is_empty() && !j.is_null() && j["claim"] != r.claim)
    {
        return Ok(());
    }
    if action == "status" {
        let session = m == "start-shortcut" && owns_shortcut(&r.home)?;
        let owner = if rc2 {
            "rc2"
        } else if !j.is_null() {
            "native"
        } else if session {
            "session"
        } else if m == "taskbar-drag"
            && require_panel(&r.home)
                .and_then(|_| {
                    let b = bytes(&read(&path(&r.home, options::PANEL)?)?)?;
                    options::task_panel(edit::text(Some(&b))?)?;
                    Ok(())
                })
                .is_ok()
        {
            "panel"
        } else {
            "none"
        };
        println!(
            "{}",
            json!({"owner":owner,"enabled":owner!="none","pending":pending(&j),"suspended":suspended,"claim":j["claim"].as_str().unwrap_or("")})
        );
        return Ok(());
    }
    if action == "login" {
        if rc2 {
            return Ok(());
        }
        return login(&r.home, &j);
    }
    if rc2 {
        if j.is_null() && !r.claim.is_empty() {
            return Ok(());
        }
        return Err(
            "The RC2 receipt owns this module; use its original rollback before taking over".into(),
        );
    }
    if switching {
        if j.is_null() {
            return Ok(());
        }
        return session(
            r,
            &f,
            j,
            r.session == "openbox",
            action == "prepare-session",
        );
    }
    if action == "recover" && j["workspace_transition"]["standalone"] == true {
        let target_openbox = j["workspace_transition"]["target"] == "openbox";
        return session(r, &f, j, target_openbox, false);
    }
    if (action == "recover" && pending(&j))
        || (action == "suspend" && j["phase"] == "suspending")
        || (action == "resume" && j["phase"] == "resuming")
    {
        return finish(&r.home, &f, &mut j);
    }
    if action == "recover"
        || (action == "suspend" && suspended)
        || (action == "resume" && j["phase"] == "installed")
    {
        return Ok(());
    }
    if action == "undo" && suspended {
        return write(&f, &absent());
    }
    if pending(&j) {
        return Err("Interrupted optional module: use --recover".into());
    }
    if layer && j.get("workspace_transition").is_some() {
        return Ok(());
    } // The base update resumes it after the WM switch.
    if suspended && action != "resume" {
        return Err("The deployment suspended this module; resume its update first".into());
    }
    if (action == "undo" || action == "suspend") && j.is_null() {
        return Ok(());
    }
    if m == "single-desktop" && openbox(&j) && matches!(action, "plan" | "apply" | "resume") {
        if action == "plan" {
            apply(r, &f, &j, "plan-undo", true)?;
            return apply(r, &f, &Value::Null, "plan", false);
        }
        if action == "resume" && suspended {
            // An explicit resume requests activation even if it was suspended independently of a release switch.
            j["workspace_transition"] = json!({"target":"xfwm4","active":true,"standalone":true});
            save(&f, &j)?;
        }
        return session(r, &f, j, false, false);
    }
    apply(r, &f, &j, action, openbox(&j))
}

fn main() -> ExitCode {
    match Request::parse().and_then(|r| run(&r)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
