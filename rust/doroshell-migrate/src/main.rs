// SPDX-License-Identifier: GPL-2.0-or-later
mod panel;
mod workspace;
use doroshell_setup::{files::*, MIGRATION_COMMANDS, REMOVE_COMMAND, UPDATE_COMMAND};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
const MENU: &str = ".local/state/lxqt-comfort/menu-install.json";
const LEGACY: &str = ".local/state/doroshell/";
const JOURNAL: &str = ".local/state/doroshell-native/migration.json";
const WATCH: &str = ".config/autostart/doroshell-input.desktop";
const WM: &str = ".local/state/doroshell-native/wm.json";
const PANEL: &str = ".local/bin/doroshell-native-panel";
const NETWORK: &str = ".local/share/applications/doroshell-network.desktop";
const START: &str = ".local/bin/lxqt-comfort-menu";
// module receipt, installed entry, command in the selected bundle
const SURFACES: &[(&str, &str, &str)] = &[
    ("menu", START, "doroshell-start"),
    (
        "menu",
        ".local/bin/doroshell-settings",
        "doroshell-settings",
    ),
    ("menu", NETWORK, "doroshell-network"),
    ("snapping", ".local/bin/doroshell-snap", "/usr/bin/true"),
    (
        "screenshots",
        ".local/bin/doroshell-screenshot",
        "doroshell-screenshot",
    ),
    (
        "clipboard",
        ".local/bin/doroshell-clipboard",
        "doroshell-clipboard",
    ),
    (
        "input-settings",
        ".local/bin/doroshell-config-input",
        "lxqt-config-input",
    ),
    (
        "input-settings",
        ".local/share/applications/lxqt-config-input.desktop",
        "lxqt-config-input",
    ),
    (
        "input-settings",
        ".config/autostart/doroshell-input-defaults.desktop",
        "doroshell-input-preferences",
    ),
    ("native-panel", PANEL, "lxqt-panel"),
    (
        "wallpaper",
        ".local/bin/doroshell-wallpaper-desktop",
        "doroshell-desktop",
    ),
    (
        "wallpaper",
        ".config/autostart/lxqt-desktop.desktop",
        "doroshell-desktop",
    ),
    (
        "wallpaper",
        ".local/bin/doroshell-wallpaper",
        "doroshell-wallpaper",
    ),
    ("maintenance", UPDATE_COMMAND, "doroshell-maintenance"),
    ("maintenance", REMOVE_COMMAND, "doroshell-maintenance"),
];
fn receipt(module: &str) -> String {
    if module == "menu" {
        MENU.to_owned()
    } else {
        format!("{LEGACY}{module}.json")
    }
}
fn object(s: &Value) -> Result<Value> {
    let v: Value = serde_json::from_slice(&bytes(s)?)?;
    if !v.is_object() {
        return Err("Expected a JSON object".into());
    }
    Ok(v)
}
fn exe(name: &str) -> Result<PathBuf> {
    let p = env::current_exe()?.with_file_name(
        Path::new(name)
            .file_name()
            .ok_or("Invalid executable name")?,
    );
    let p = if name == "/usr/bin/true" {
        PathBuf::from(name)
    } else {
        p
    };
    if !doroshell_route::executable(&p) {
        return Err(format!("Missing native component: {}", p.display()).into());
    }
    Ok(p)
}
fn utf(p: &Path) -> Result<String> {
    Ok(p.to_str()
        .ok_or("Expected a UTF-8 desktop path")?
        .to_owned())
}
fn verify(
    home: &Path,
    module: &str,
    name: &str,
    record: &Value,
    original: &Value,
    saved_panel: Option<&str>,
) -> Result<Option<String>> {
    let valid = if module == "menu" || module == "native-panel" {
        let e = &record[name];
        let panel = module == "native-panel";
        let default_mode = if name.ends_with(".desktop") {
            0o644
        } else {
            0o755
        };
        let mode = if panel {
            Some(0o755)
        } else {
            e.get("installed_mode")
                .map_or(Some(default_mode), Value::as_u64)
        };
        let settled = e.is_object()
            && !["pending", "pending_mode", "pending_from", "pending_after"]
                .iter()
                .any(|key| e.get(*key).is_some());
        let digest = e[if panel { "after" } else { "installed" }]
            .as_str()
            .unwrap_or("");
        let raw = bytes(original)?;
        if !settled || mode.is_none() || original["mode"].as_u64() != mode {
            false
        } else if digest == hex(&Sha256::digest(&raw)) {
            true
        } else if name == PANEL {
            if let Some(previous) = panel::previous_build(home, &raw, digest, saved_panel)? {
                return Ok(Some(previous));
            }
            false
        } else {
            false
        }
    } else {
        let mut edits = record["edits"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["file"] == name);
        let edit = edits.next();
        edit.is_some_and(|e| e["kind"] == "file" && e["after"] == original["data"])
            && edits.next().is_none()
            && record["backup"][name]["mode"] == original["mode"]
            && record.get("phase").is_none()
    };
    if !valid {
        return Err(format!("Changed or incomplete RC2 ownership evidence: {name}").into());
    }
    Ok(None)
}
fn desktop_command(text: &str, args: &[String]) -> Result<Vec<u8>> {
    let mut n = 0;
    let mut main = false;
    let mut out = Vec::new();
    let (exe, rest) = args.split_first().ok_or("Missing desktop program")?;
    let mut tokens = vec![desktop_program(exe)?];
    for arg in rest {
        tokens.push(desktop_quote(arg)?);
    }
    let cmd = tokens.join(" ");
    for line in text.split('\n') {
        if line.starts_with('[') {
            main = line.trim_end_matches('\r') == "[Desktop Entry]";
        }
        if main && line.starts_with("Exec=") {
            n += 1;
            out.push(format!(
                "Exec={cmd}{}",
                if line.ends_with('\r') { "\r" } else { "" }
            ));
        } else {
            out.push(line.into());
        }
    }
    if n != 1 {
        return Err("Ambiguous RC2 desktop command".into());
    }
    Ok(out.join("\n").into_bytes())
}
fn drop_tryexec(text: &str) -> Result<Vec<u8>> {
    let mut n = 0;
    let mut main = false;
    let mut out = Vec::new();
    for line in text.split('\n') {
        let s = line.trim();
        if s.starts_with('[') {
            main = s == "[Desktop Entry]";
        }
        if main && s.starts_with("TryExec=") {
            if s != "TryExec=/usr/bin/python" {
                return Err("Conflicting RC2 desktop launch precondition".into());
            }
            n += 1;
        } else {
            out.push(line);
        }
    }
    if n != 1 {
        return Err("Unrecognized RC2 desktop launch precondition".into());
    }
    Ok(out.join("\n").into_bytes())
}
fn replace(home: &Path, name: &str, command: &str, original: &Value) -> Result<Value> {
    let before = bytes(original)?;
    let mode = original["mode"].as_u64().ok_or("Missing RC2 mode")? as u32;
    if name.ends_with("/lxqt-config-input.desktop") {
        return Ok(present(
            &desktop_command(
                std::str::from_utf8(&before)?,
                &[utf(&path(home, ".local/bin/doroshell-config-input")?)?],
            )?,
            mode,
        ));
    }
    if name.ends_with("/lxqt-desktop.desktop") {
        return Ok(present(&drop_tryexec(std::str::from_utf8(&before)?)?, mode));
    }
    let mut args = vec![utf(&exe(command)?)?];
    match command {
        "lxqt-panel" => args.extend([
            "--config".into(),
            utf(&path(home, ".config/doroshell/panel.conf")?)?,
        ]),
        "doroshell-desktop" => {
            if before.windows(DOLPHIN.len()).any(|w| w == DOLPHIN) {
                args.push("--dolphin-service".into());
            }
            for target in ["pcmanfm-qt", "doroshell-video-worker", "doroshell-display"] {
                let mut hash = Sha256::new();
                let mut file = fs::File::open(exe(target)?)?;
                let mut buf = [0u8; 65536];
                loop {
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    hash.update(&buf[..n]);
                }
                args.push(hex(&hash.finalize()));
            }
        }
        _ => (),
    }
    if name.ends_with("input-defaults.desktop") {
        args.push("--first-login".into());
    }
    if name == UPDATE_COMMAND {
        let old = String::from_utf8_lossy(&before);
        args.extend([
            "update".into(),
            "--channel".into(),
            if old.contains("'--channel', 'stable'") {
                "stable".into()
            } else {
                "development".into()
            },
        ]);
    }
    if name == REMOVE_COMMAND {
        args.push("remove".into());
    }
    let data = if name.ends_with(".desktop") {
        desktop_command(std::str::from_utf8(&before)?, &args)?
    } else {
        native_route(&exe("doroshell-route")?, &args)?
    };
    Ok(present(&data, mode))
}
const DOLPHIN: &[u8] =
    b"subprocess.run(['systemctl', '--user', 'start', 'plasma-dolphin.service'])";
fn load(home: &Path) -> Result<Option<Value>> {
    let raw = read_limit(&path(home, JOURNAL)?, 32 * 1024 * 1024)?;
    if raw == absent() {
        return Ok(None);
    }
    let j = object(&raw)?;
    if raw["mode"] != 0o600
        || j["version"] != 1
        || !matches!(
            j["phase"].as_str(),
            Some("applying" | "installed" | "undoing")
        )
        || !j["files"].as_object().is_some_and(|o| !o.is_empty())
        || j.get("wm").is_some_and(|v| !v.is_boolean())
    {
        return Err("Invalid migration journal".into());
    }
    for (name, e) in j["files"].as_object().unwrap() {
        if name != WATCH && !SURFACES.iter().any(|(_, x, _)| x == name) {
            return Err("Unexpected migration target".into());
        }
        let created_network =
            name == NETWORK && e["before"] == absent() && j["files"].get(START).is_some();
        for key in ["before", "from", "to"] {
            validate(&e[key])?;
            let undo = j["phase"] == "undoing";
            let may_be_absent = created_network
                && match key {
                    "before" => true,
                    "from" => !undo,
                    _ => undo,
                };
            if e[key] == absent() && !may_be_absent {
                return Err("Unexpected absent migration target".into());
            }
        }
    }
    if let Some(hash) = j.get("workspaceEvidence") {
        if j["wm"] != true
            || !hash
                .as_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(lower_hex))
        {
            return Err("Invalid migration workspace evidence".into());
        }
    }
    if j["wm"] == true
        && workspace::recorded(&j).is_none()
        && j["files"].get(".local/bin/doroshell-snap").is_none()
    {
        return Err("Unowned migration window manager".into());
    }
    Ok(Some(j))
}
const DESKTOP_ROUTE: &str = ".config/autostart/lxqt-desktop.desktop";
fn registered(home: &Path, scope: &str) -> Result<bool> {
    Ok(path(home, &format!(".local/state/doroshell-native/{scope}.json"))?.try_exists()?)
}
fn registration(home: &Path, scope: &str, op: &str) -> Result<()> {
    let exe = env::current_exe()?;
    doroshell_setup::cli::migration_registration(
        home,
        exe.parent().ok_or("Missing migration binary directory")?,
        scope,
        op,
    )
}
fn registrations(
    home: &Path,
    files: &Map<String, Value>,
    undo: bool,
) -> Result<Vec<(&'static str, bool)>> {
    let mut scopes = Vec::new();
    if files.contains_key(DESKTOP_ROUTE) {
        scopes.push(("display-restore", registered(home, "display-restore")?));
    }
    for &(name, scope) in MIGRATION_COMMANDS {
        let owned = registered(home, scope)?;
        if files.contains_key(name) {
            if owned {
                return Err(format!("Two installation receipts claim {name}").into());
            }
            continue;
        }
        if !owned {
            if undo {
                continue;
            }
            // A personal command, including a dangling symlink, stays outside our inventory.
            let command = path(home, ".local/bin")?.join(Path::new(name).file_name().unwrap());
            match fs::symlink_metadata(command) {
                Ok(_) => {
                    println!("Preserving existing command: {name}");
                    continue;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        scopes.push((scope, owned));
    }
    Ok(scopes)
}
fn release_commands(home: &Path) -> Result<()> {
    let mut owned = Vec::new();
    for &(_, scope) in MIGRATION_COMMANDS {
        if registered(home, scope)? {
            registration(home, scope, "recover")?;
            registration(home, scope, "check-undo")?;
            owned.push(scope);
        }
    }
    for scope in owned {
        registration(home, scope, "undo")?;
    }
    Ok(())
}
fn wm_action(home: &Path, action: &str, workspace: bool) -> Result<()> {
    let mut cmd = Command::new(exe("doroshell-setup")?);
    cmd.args(["--scope", "wm", action, "--home"]).arg(home);
    if workspace && matches!(action, "--plan" | "--apply") {
        cmd.arg("--legacy-single-desktop");
    }
    if !cmd.status()?.success() {
        return Err(format!("Window manager setup {action} failed").into());
    }
    Ok(())
}
fn save(home: &Path, j: &Value) -> Result<()> {
    atomic(&path(home, JOURNAL)?, &serde_json::to_vec(j)?, 0o600)
}
fn pending(home: &Path, mut j: Value) -> Result<()> {
    let files = j["files"]
        .as_object()
        .ok_or("Invalid migration inventory")?;
    let check = |key: &str, e: &Value| -> Result<Value> {
        let got = read(&path(home, key)?)?;
        if got != e["from"] && got != e["to"] {
            return Err(format!("Edited launcher: {key}").into());
        }
        Ok(got)
    };
    for (k, e) in files {
        check(k, e)?;
    }
    let undo = j["phase"] == "undoing";
    if j["wm"] == true {
        let workspace = workspace::recorded(&j);
        if workspace.is_some() && workspace::evidence(home, true)?.as_deref() != workspace {
            return Err("RC2 workspace ownership changed during migration".into());
        }
        if path(home, WM)?.try_exists()? {
            wm_action(home, "--recover", false)?;
        }
        wm_action(
            home,
            if undo { "--undo" } else { "--apply" },
            workspace.is_some(),
        )?;
    }
    for (scope, owned) in registrations(home, files, undo)? {
        if owned {
            registration(home, scope, "recover")?;
        }
        registration(home, scope, if undo { "undo" } else { "apply" })?;
    }
    for (k, e) in files {
        if check(k, e)? != e["to"] {
            write(&path(home, k)?, &e["to"])?;
        }
    }
    if undo {
        write(&path(home, JOURNAL)?, &absent())
    } else {
        j["phase"] = json!("installed");
        save(home, &j)
    }
}
fn input_quote(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\x60', "\\\x60")
        .replace('$', "\\$")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}
fn watcher(command: &str) -> Value {
    present(format!("[Desktop Entry]\nType=Application\nName=DoroShell input preferences\nExec={command} --login\nOnlyShowIn=LXQt;\n").as_bytes(),0o600)
}
fn lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}
fn valid_pointer(rec: &Value) -> bool {
    let t = rec["transaction"].as_str().unwrap_or("").as_bytes();
    let sha = rec["source"].as_str().unwrap_or("");
    matches!(rec["format"].as_i64(), Some(1 | 2))
        && rec["modules"].is_array()
        && sha.len() == 64
        && sha.bytes().all(lower_hex)
        && t.len() == 28
        && t[8] == b'T'
        && t[15] == b'-'
        && t[..8].iter().all(u8::is_ascii_digit)
        && t[9..15].iter().all(u8::is_ascii_digit)
        && t[16..].iter().copied().all(lower_hex)
}
fn plan(home: &Path, action: &str, prior: Value) -> Result<()> {
    let undo = action == "undo";
    if undo && prior.is_null() {
        return Ok(());
    }
    let prev = &prior["files"];
    let mut files = Map::new();
    let pointer = read(&path(home, &format!("{LEGACY}deployment.json"))?)?;
    let mut modules = vec![];
    if pointer != absent() {
        let rec = object(&pointer)?;
        if rec["status"] != "complete" {
            return Err("Recover the RC2 deployment first".into());
        }
        if !valid_pointer(&rec) {
            return Err("Unsupported RC2 deployment record".into());
        }
        modules = rec["modules"].as_array().unwrap().clone();
    }
    let mut receipts = BTreeMap::new();
    let mut helper = String::new();
    for &(module, name, cmd) in SURFACES {
        if !receipts.contains_key(module) {
            let raw = read_limit(&path(home, &receipt(module))?, 32 * 1024 * 1024)?;
            if raw != absent() {
                if raw["mode"] != 0o600 {
                    return Err(
                        format!("Unexpected receipt permissions: {}", receipt(module)).into(),
                    );
                }
                receipts.insert(module, object(&raw)?);
            }
        }
        let old = prev.get(name);
        let Some(rec) = receipts.get(module) else {
            if old.is_some() || modules.iter().any(|m| m == module) {
                return Err(format!("RC2 receipt was removed: {}", receipt(module)).into());
            }
            continue;
        };
        let actual = read(&path(home, name)?)?;
        let original = old.map(|e| &e["before"]).unwrap_or(&actual);
        if old.is_some_and(|e| actual != e["to"]) {
            return Err(format!("Edited or missing launcher: {name}").into());
        }
        // Menus installed before the Wi-Fi chooser have no desktop entry or receipt for it.
        let create_network = name == NETWORK && rec.get(name).is_none() && original == &absent();
        let previous_panel = if create_network {
            None
        } else {
            if actual == absent() {
                return Err(format!("Edited or missing launcher: {name}").into());
            }
            verify(
                home,
                module,
                name,
                rec,
                original,
                old.and_then(|e| e["previousPanelBuild"].as_str()),
            )?
        };
        if !undo && cmd == "lxqt-panel" {
            let k = ".config/doroshell/panel.conf";
            let info = &rec[k];
            let actual = read(&path(home, k)?)?;
            if info.get("startup_tray").is_some() || info.get("pending_after").is_some() {
                return Err(
                    "Complete the staged RC2 panel change at login before migrating".into(),
                );
            }
            if actual == absent() || actual["mode"].as_u64().unwrap() & 0o022 != 0 {
                return Err("Missing or writable-by-others RC2 panel configuration".into());
            }
        }
        let desired = if undo {
            original.clone()
        } else if create_network {
            let binary = exe(cmd)?;
            doroshell_setup::network_entry(
                home,
                binary.parent().ok_or("Missing bundle directory")?,
            )?
        } else {
            replace(home, name, cmd, original)?
        };
        if cmd == "doroshell-input-preferences" && !undo {
            helper = utf(&exe(cmd)?)?;
        }
        if actual != desired {
            println!("{name}");
        }
        let mut entry = json!({"before":original,"from":actual,"to":desired});
        if let Some(previous) = previous_panel {
            entry["previousPanelBuild"] = json!(previous);
        }
        files.insert(name.into(), entry);
    }
    if files.is_empty() {
        return Err("No installed RC2 launcher receipts found".into());
    }
    if receipts.contains_key("input-settings") {
        let prefs = read(&path(home, ".config/doroshell/input-preferences.json")?)?;
        let startup = if prefs != absent() {
            object(&prefs)?["startup"].clone()
        } else {
            Value::Null
        };
        let actual = read(&path(home, WATCH)?)?;
        if startup.is_string() && startup != "installed" {
            return Err("Recover the pending input preference change first".into());
        }
        if (startup == "installed") != (actual != absent()) {
            return Err("Inconsistent input watcher ownership".into());
        }
        if actual != absent() {
            let rc2 = watcher(&format!(
                "\"/usr/bin/python\" {}",
                input_quote(&utf(&path(
                    home,
                    ".local/share/doroshell/toolkit/input_preferences.py"
                )?)?)
            ));
            if actual != rc2
                && !prior["inputHelper"]
                    .as_str()
                    .is_some_and(|v| !v.is_empty() && actual == watcher(&input_quote(v)))
            {
                return Err("Edited input watcher entry".into());
            }
            let desired = if undo {
                rc2.clone()
            } else {
                watcher(&input_quote(&helper))
            };
            files.insert(
                WATCH.into(),
                json!({"before":rc2,"from":actual,"to":desired}),
            );
        }
    }
    let previous_workspace = workspace::recorded(&prior);
    let workspace = workspace::evidence(
        home,
        previous_workspace.is_some() || modules.iter().any(|s| s == "single-desktop"),
    )?;
    if previous_workspace.is_some() && previous_workspace != workspace.as_deref() {
        return Err("The selected RC2 workspace receipt changed".into());
    }
    let workspace = if undo && previous_workspace.is_none() {
        None
    } else {
        workspace
    };
    let external_wm = path(home, WM)?.try_exists()? && prior["wm"] != true;
    if workspace.is_some() && external_wm {
        return Err(
            "A separate native window-manager installation owns the workspace settings".into(),
        );
    }
    let owns_wm = prior["wm"] == true
        || (!undo && (receipts.contains_key("snapping") || workspace.is_some()) && !external_wm);
    // Catch changes to saved WM settings before committing to an undo as well.
    // Recovery only needs the saved transition if both owners agreed on it.
    if owns_wm && (!undo || path(home, WM)?.try_exists()?) {
        wm_action(home, "--plan", workspace.is_some())?;
    }
    let scopes = registrations(home, &files, undo)?;
    for &(scope, _) in &scopes {
        registration(home, scope, if undo { "check-undo" } else { "plan" })?;
    }
    if action == "plan" {
        return Ok(());
    }
    if !undo
        && scopes.iter().all(|(_, owned)| *owned)
        && (!owns_wm || path(home, WM)?.try_exists()?)
        && prior["wm"].as_bool().unwrap_or(false) == owns_wm
        && previous_workspace == workspace.as_deref()
        && prior["inputHelper"] == helper
        && prev.as_object().is_some_and(|old| {
            old.len() == files.len()
                && files
                    .iter()
                    .all(|(key, v)| old.get(key).is_some_and(|e| e["to"] == v["to"]))
        })
    {
        // The WM launcher is owned by setup and can change between releases
        // even when all the migration's own routes still have the same bytes.
        if owns_wm {
            wm_action(home, "--apply", workspace.is_some())?;
        }
        for (scope, _) in scopes {
            registration(home, scope, "apply")?;
        }
        return Ok(());
    }
    let mut j = json!({"version":1,"phase":if undo{"undoing"}else{"applying"},"files":files,"inputHelper":helper});
    if let Some(hash) = workspace {
        j["workspaceEvidence"] = json!(hash);
    }
    if owns_wm {
        j["wm"] = json!(true);
    }
    save(home, &j)?;
    pending(home, j)
}
fn run() -> Result<()> {
    if env::args_os()
        .skip(1)
        .eq([std::ffi::OsStr::new("--capabilities")])
    {
        println!("maintenance-commands-v1");
        return Ok(());
    }
    let mut args = env::args_os().skip(1);
    let mut home = env::var_os("HOME").map(PathBuf::from);
    let mut action = None;
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "doroshell-migrate [--plan|--apply|--undo|--recover|--refresh] [--home PATH]"
                );
                return Ok(());
            }
            Some(s) if s.starts_with("--home=") => home = Some(PathBuf::from(&s[7..])),
            Some("--home") => home = Some(args.next().ok_or("Missing --home PATH")?.into()),
            Some(
                s @ ("--plan" | "--apply" | "--undo" | "--recover" | "--refresh"
                | "--release-commands"),
            ) => {
                if action.replace(s[2..].to_owned()).is_some() {
                    return Err("Choose one action".into());
                }
            }
            _ => return Err("Unexpected migration option".into()),
        }
    }
    let home = home.ok_or("Missing home")?;
    home_ok(&home)?;
    if home == Path::new("/") {
        return Err("Expected a canonical home directory".into());
    }
    let action = action.as_deref().unwrap_or("plan");
    let mut locks = Vec::new();
    if action != "plan" {
        let contains = |k: &str| -> Result<bool> { Ok(path(&home, k)?.try_exists()?) };
        if !contains(MENU)?
            && !contains(&receipt("native-panel"))?
            && !contains(JOURNAL)?
            && !contains(&receipt("deployment"))?
        {
            return Err("No RC2 deployment to migrate".into());
        }
        for name in [
            "deployment",
            "wallpaper",
            "clipboard",
            "input-settings",
            "native-panel",
            "single-desktop",
            "maintenance",
        ] {
            locks.push(Lock::acquire(&path(
                &home,
                &format!("{LEGACY}{name}.lock"),
            )?)?);
        }
        if contains(&receipt("input-settings"))? {
            locks.push(Lock::acquire(&path(
                &home,
                ".config/doroshell/input-preferences.lock",
            )?)?);
        }
    }
    if action == "release-commands" {
        return release_commands(&home);
    }
    let prior = load(&home)?.unwrap_or(Value::Null);
    if action == "refresh" && prior["phase"] != "installed" {
        return Err("RC2 migration is no longer selected".into());
    }
    use doroshell_setup::appearance_upgrade::{self, Action};
    let exe = env::current_exe()?;
    let bin = exe.parent().ok_or("Missing migration binary directory")?;
    let removing = action == "undo" || action == "recover" && prior["phase"] == "undoing";
    let stage = matches!(action, "apply" | "refresh")
        || action == "recover" && !prior.is_null() && !removing;
    if removing {
        appearance_upgrade::run(&home, bin, Action::Release)?;
    }
    if !prior.is_null() && prior["phase"] != "installed" {
        if action != "recover" {
            return Err("Interrupted migration: use --recover".into());
        }
        pending(&home, prior)?;
    } else if action != "recover" {
        plan(&home, action, prior)?;
    } else if prior["phase"] == "installed" {
        if prior["wm"] == true && path(&home, WM)?.try_exists()? {
            wm_action(&home, "--recover", false)?;
        }
        for (scope, owned) in registrations(&home, prior["files"].as_object().unwrap(), true)? {
            if owned {
                registration(&home, scope, "recover")?;
            }
        }
    }
    if stage {
        appearance_upgrade::run(&home, bin, Action::Stage)?;
    }
    Ok(())
}
fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
