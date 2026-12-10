// SPDX-License-Identifier: GPL-2.0-or-later
mod ini;
mod profile;
use doroshell_route::{executable, healthy, request_repair};
use doroshell_setup::files::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
const CONFIG: &str = ".config/doroshell/panel.conf";
const AUTO: &str = ".config/autostart/lxqt-panel.desktop";
const RECORD: &str = ".local/state/doroshell-native/panel.json";

fn stock(home: &Path) -> Result<Vec<u8>> {
    let personal = bytes(&read(&path(home, ".config/lxqt/panel.conf")?)?)?;
    if profile::defines_layout(&personal) {
        return Ok(personal);
    }
    let roots = env::var_os("XDG_CONFIG_DIRS")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into());
    for dir in env::split_paths(&roots).filter(|p| !p.as_os_str().is_empty()) {
        if !dir.is_absolute() {
            return Err("Relative XDG_CONFIG_DIRS entry".into());
        }
        let default = dir.join("lxqt/panel.conf");
        if !default.try_exists()? {
            continue;
        }
        let m = fs::metadata(&default)?;
        if !m.is_file() || m.len() > 1024 * 1024 {
            return Err("Unsupported system panel.conf".into());
        }
        let data = fs::read(default)?;
        if personal.is_empty() {
            return Ok(data);
        }
        return Ok(ini::Ini::parse(&data)?
            .overlay(ini::Ini::parse(&personal)?)
            .render());
    }
    Err("No user or system LXQt panel.conf was found".into())
}

fn panel_binary(input: &Path) -> Result<PathBuf> {
    let p = input.canonicalize()?;
    if !input.is_absolute()
        || input.file_name().is_none_or(|s| s != "lxqt-panel")
        || !executable(&p)
        || fs::canonicalize("/usr/bin/lxqt-panel").is_ok_and(|s| s == p)
        || !p
            .parent()
            .unwrap()
            .join("../share/doroshell-panel/patches/0016-network-chooser.patch")
            .is_file()
    {
        return Err("Choose the lxqt-panel executable in the private patched panel runtime".into());
    }
    Ok(p)
}
fn utf8(p: &Path) -> Result<&str> {
    p.to_str()
        .ok_or_else(|| "Desktop path must be UTF-8".into())
}
fn entry(home: &Path, prior: &Value) -> Result<Vec<u8>> {
    let mut exec = format!(
        "Exec={} --launch",
        desktop_program(utf8(&env::current_exe()?)?)?
    );
    if env::var_os("HOME").as_deref() != Some(home.as_os_str()) {
        exec += &format!(" --home {}", desktop_quote(utf8(home)?)?);
    }
    if prior == &absent() {
        return Ok(format!("[Desktop Entry]\nType=Application\nName=DoroShell Panel\n{exec}\nOnlyShowIn=LXQt;\nX-LXQt-Module=true\n").into_bytes());
    }
    let data = String::from_utf8(bytes(prior)?)?;
    let (mut main, mut found, mut ty, mut seen) = (false, false, false, false);
    let mut out = Vec::new();
    for line in data.split('\n') {
        let value = line.trim();
        let mut next = line.to_owned();
        if value.starts_with('[') {
            main = value == "[Desktop Entry]";
            if main && found {
                return Err("Duplicate panel autostart section".into());
            }
            found |= main;
        } else if main {
            if let Some(cmd) = value.strip_prefix("Exec=") {
                if seen || !matches!(cmd.trim(), "lxqt-panel" | "/usr/bin/lxqt-panel") {
                    return Err(
                        "Existing custom panel autostart command requires manual migration".into(),
                    );
                }
                seen = true;
                next = exec.clone();
                if line.ends_with('\r') {
                    next.push('\r');
                }
            } else if value == "Type=Application" {
                ty = true;
            } else if matches!(value, "Hidden=true" | "X-LXQt-Module=false")
                || value
                    .strip_prefix("OnlyShowIn=")
                    .is_some_and(|s| !s.split(';').any(|e| e == "LXQt"))
                || value
                    .strip_prefix("NotShowIn=")
                    .is_some_and(|s| s.split(';').any(|e| e == "LXQt"))
            {
                return Err("The existing panel autostart entry is disabled for LXQt".into());
            }
        }
        out.push(next);
    }
    if !(found && ty && seen) {
        return Err("Unknown existing LXQt panel autostart entry".into());
    }
    Ok(out.join("\n").into_bytes())
}
fn load(home: &Path) -> Result<Option<Value>> {
    let raw = read_limit(&path(home, RECORD)?, 12 * 1024 * 1024)?;
    if raw == absent() {
        return Ok(None);
    }
    let j: Value = serde_json::from_slice(&bytes(&raw)?)?;
    if raw["mode"] != 0o600
        || j["version"] != 1
        || !j["binary"]
            .as_str()
            .is_some_and(|p| Path::new(p).is_absolute())
        || !matches!(
            j["phase"].as_str(),
            Some("applying" | "undoing" | "installed")
        )
        || j["files"].as_object().map(|x| x.len()) != Some(2)
    {
        return Err("Invalid native panel receipt".into());
    }
    for key in [CONFIG, AUTO] {
        for side in ["original", "after"] {
            validate(&j["files"][key][side])?;
        }
        if j["files"][key]["after"] == absent() {
            return Err("Missing native panel target".into());
        }
    }
    if let Some(ed) = j.get("edited") {
        validate(ed)?;
        if ed == &absent() || j["phase"] != "undoing" {
            return Err("Invalid saved panel edits".into());
        }
    }
    Ok(Some(j))
}
fn save(home: &Path, j: &Value) -> Result<()> {
    atomic(&path(home, RECORD)?, &serde_json::to_vec(j)?, 0o600)
}
fn finish(home: &Path, mut j: Value) -> Result<()> {
    let undo = j["phase"] == "undoing";
    let order = if undo { [AUTO, CONFIG] } else { [CONFIG, AUTO] };
    let states = |key: &str| {
        let e = &j["files"][key];
        if undo {
            (
                if key == CONFIG {
                    j.get("edited").unwrap_or(&e["after"])
                } else {
                    &e["after"]
                },
                &e["original"],
            )
        } else {
            (&e["original"], &e["after"])
        }
    };
    let check = |key: &str| -> Result<Value> {
        let (from, to) = states(key);
        let got = read(&path(home, key)?)?;
        if &got != from && &got != to {
            return Err(format!("Personal edit; refusing to overwrite {key}").into());
        }
        Ok(got)
    };
    for key in order {
        check(key)?;
    }
    if let Some(ed) = j.get("edited") {
        let data = bytes(ed)?;
        let expected = present(&data, 0o600);
        let hash: String = Sha256::digest(&data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let archive = path(
            home,
            &format!(".local/state/doroshell-native/panel-edited-{hash}.conf"),
        )?;
        let prior = read(&archive)?;
        if prior == absent() {
            write(&archive, &expected)?;
        } else if prior != expected {
            return Err("Conflicting archived panel settings".into());
        }
        println!("Saved personal panel settings in {}", archive.display());
    }
    for key in order {
        if &check(key)? != states(key).1 {
            write(&path(home, key)?, states(key).1)?;
        }
    }
    for key in order {
        if &read(&path(home, key)?)? != states(key).1 {
            return Err(format!("Panel configuration changed during staging: {key}").into());
        }
    }
    if undo {
        write(&path(home, RECORD)?, &absent())
    } else {
        j["phase"] = json!("installed");
        save(home, &j)
    }
}
fn ensure_home(home: &Path) -> Result<()> {
    home_ok(home)?;
    if env::var_os("HOME").as_deref() == Some(home.as_os_str()) {
        for (key, rel) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_STATE_HOME", ".local/state"),
        ] {
            if env::var_os(key).is_some_and(|v| !v.is_empty() && Path::new(&v) != home.join(rel)) {
                return Err("Custom XDG roots need explicit panel migration".into());
            }
        }
    }
    Ok(())
}
fn stage(
    home: &Path,
    op: &str,
    binary: Option<PathBuf>,
    panel: Option<&str>,
    keep: bool,
) -> Result<()> {
    ensure_home(home)?;
    let legacy = || -> Result<()> {
        for key in [
            ".local/state/doroshell/native-panel.json",
            ".local/bin/doroshell-native-panel",
        ] {
            if path(home, key)?.try_exists()? {
                return Err(
                    "An RC2 panel installation exists. Remove RC2 with its own remover first."
                        .into(),
                );
            }
        }
        Ok(())
    };
    legacy()?;
    let _lock = if op != "plan" {
        Some(Lock::acquire(&path(
            home,
            ".local/state/doroshell/native-panel.lock",
        )?)?)
    } else {
        None
    };
    legacy()?;
    let previous = load(home)?;
    if let Some(mut j) = previous {
        if panel.is_some_and(|p| p != j["panel"].as_str().unwrap_or("panel1")) {
            return Err("A different panel is already selected".into());
        }
        if j["phase"] != "installed" {
            if op != "recover" {
                return Err("An interrupted panel transaction needs --recover".into());
            }
            return finish(home, j);
        }
        if op == "recover" {
            return Ok(());
        }
        if op == "undo" {
            for key in [CONFIG, AUTO] {
                let current = read(&path(home, key)?)?;
                let after = &j["files"][key]["after"];
                if &current == after {
                    continue;
                }
                if key == CONFIG && keep && current != absent() && current["mode"] == after["mode"]
                {
                    j["edited"] = current;
                } else {
                    return Err(format!("Personal panel edit: {key}. Archive panel edits with --undo --keep-panel-edits").into());
                }
            }
            j["phase"] = json!("undoing");
            save(home, &j)?;
            return finish(home, j);
        }
        let installed = Path::new(j["binary"].as_str().unwrap());
        let p = panel_binary(binary.as_deref().unwrap_or(installed))?;
        let managed = &j["files"];
        let config = read(&path(home, CONFIG)?)?;
        if read(&path(home, AUTO)?)? != managed[AUTO]["after"]
            || config == absent()
            || config["mode"] != managed[CONFIG]["after"]["mode"]
        {
            return Err("Installed panel profile or autostart was removed or changed".into());
        }
        if op == "apply" && p != installed {
            j["binary"] = json!(p);
            save(home, &j)?;
        }
        println!(
            "Keep existing panel profile and pins. Next-login executable: {}",
            p.display()
        );
        return Ok(());
    }
    if matches!(op, "recover" | "undo") {
        return Ok(());
    }
    let p = panel_binary(&binary.unwrap_or(env::current_exe()?.with_file_name("lxqt-panel")))?;
    let old = read(&path(home, CONFIG)?)?;
    if old != absent() {
        return Err("A private panel profile already exists without native ownership".into());
    }
    let prior = read(&path(home, AUTO)?)?;
    let src = stock(home)?;
    let new = profile::build(&src, home, panel)?;
    let launch = entry(home, &prior)?;
    for id in ["lxqt-comfort.desktop", "doroshell-network.desktop"] {
        if !path(home, &format!(".local/share/applications/{id}"))?.is_file() {
            if op == "apply" {
                return Err(
                    "Register native application launchers with doroshell-setup --apply first"
                        .into(),
                );
            }
            println!("Requires native launcher registration: {id}");
        }
    }
    println!(
        "Prepare {CONFIG} and select {} for the next LXQt login.",
        p.display()
    );
    if op == "plan" {
        return Ok(());
    }
    if stock(home)? != src {
        return Err("The source panel profile changed during preparation".into());
    }
    let j = json!({"version":1,"phase":"applying","binary":p,"panel":panel.unwrap_or("panel1"),
        "files":{(CONFIG):{"original":old,"after":present(&new,0o600)},(AUTO):{"original":prior,"after":present(&launch,0o600)}}});
    save(home, &j)?;
    finish(home, j)
}
fn launch(home: &Path) -> Result<()> {
    let mut selected = None;
    let result = (|| -> Result<()> {
        ensure_home(home)?;
        let j = load(home)?.ok_or("No private panel selection")?;
        let cfg = path(home, CONFIG)?;
        let actual = read(&cfg)?;
        if j["phase"] != "installed"
            || actual == absent()
            || actual["mode"].as_u64().unwrap() & 0o022 != 0
        {
            return Err("Incomplete private panel selection".into());
        }
        let p = PathBuf::from(j["binary"].as_str().unwrap());
        selected = Some(p.clone());
        let binary = panel_binary(&p)?;
        if !healthy(&binary) {
            return Err("Private panel dependency unavailable".into());
        }
        Err(Command::new(binary).arg("--config").arg(cfg).exec().into())
    })();
    if let Err(err) = result {
        eprintln!("{err}. Starting the stock LXQt panel.");
    }
    if let Some(p) = selected {
        request_repair(
            &env::current_exe()?.with_file_name("doroshell-maintenance"),
            "panel",
            &p,
            Some(home),
        );
    }
    Err(Command::new("/usr/bin/lxqt-panel").exec().into())
}
fn run() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let mut home = env::var_os("HOME").map(PathBuf::from);
    let mut binary = None;
    let mut panel = None;
    let mut op = None;
    let mut keep = false;
    while let Some(arg) = args.next() {
        match arg.to_str().unwrap_or("") {
            "--help" | "-h" => {
                println!("doroshell-panel-profile [--plan|--apply|--undo|--recover|--launch] [--home PATH] [--binary PATH] [--panel panelN] [--keep-panel-edits]");
                return Ok(());
            }
            s if s.starts_with("--home=") => home = Some(PathBuf::from(&s[7..])),
            s if s.starts_with("--binary=") => binary = Some(PathBuf::from(&s[9..])),
            s if s.starts_with("--panel=") => {
                let id = &s[8..];
                if !profile::panel_id(id) {
                    return Err("Expected --panel panelN".into());
                }
                panel = Some(id.to_owned());
            }
            "--home" => home = Some(args.next().ok_or("Missing --home PATH")?.into()),
            "--binary" => binary = Some(args.next().ok_or("Missing --binary PATH")?.into()),
            "--panel" => {
                panel = Some(
                    args.next()
                        .and_then(|s| s.into_string().ok())
                        .filter(|v| profile::panel_id(v))
                        .ok_or("Expected --panel panelN")?,
                )
            }
            "--keep-panel-edits" => keep = true,
            s @ ("--plan" | "--apply" | "--undo" | "--recover" | "--launch") => {
                if op.replace(s[2..].to_owned()).is_some() {
                    return Err("Choose one action".into());
                }
            }
            _ => return Err("Unknown panel profile option".into()),
        }
    }
    let op = op.as_deref().unwrap_or("plan");
    if ((binary.is_some() || panel.is_some()) && !matches!(op, "plan" | "apply"))
        || (keep && op != "undo")
    {
        return Err("Invalid combination of options".into());
    }
    let home = home.ok_or("Missing home directory")?;
    if op == "launch" {
        launch(&home)
    } else {
        stage(&home, op, binary, panel.as_deref(), keep)
    }
}
fn main() {
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1);
    }
}
