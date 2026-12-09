// SPDX-License-Identifier: GPL-2.0-or-later
//! A theme can be managed independently of the desktop and WM scopes.
//! Queue adoption at upgrade and let the new LXQt session own the GTK and dconf changes.
use crate::{cli, files::*, session_bus};
use serde_json::{json, Value};
use std::{path::Path, process::Command, thread, time::Duration};

pub(crate) const SCOPE: &str = "appearance-upgrade";
pub(crate) const ENTRY: &str = ".config/autostart/doroshell-appearance-upgrade.desktop";
const PREFS: &str = ".config/doroshell/appearance.json";
const THEME: &str = ".local/state/doroshell/theme.json";

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Stage,
    Login,
    Release,
}

/// The saved application appearance is fully in effect: dark has its colour-scheme record (a dark run that
/// could not set the colour scheme leaves only GTK records, and is retried), light has no records left.
fn has_records(home: &Path) -> Result<bool> {
    let prefs = read_limit(&path(home, PREFS)?, 16 * 1024 * 1024)?;
    if prefs == absent() {
        return Ok(false);
    }
    let value: Value = serde_json::from_slice(&bytes(&prefs)?)?;
    let map = value
        .as_object()
        .ok_or("Invalid application appearance settings")?;
    let records = [".config/gtk-3.0/settings.ini", ".config/gtk-4.0/settings.ini", "colorScheme"];
    Ok(match map.get("apps").and_then(Value::as_str) {
        Some("light") => !records.iter().any(|k| map.contains_key(*k)),
        _ => map.contains_key("colorScheme"),
    })
}

fn adopt(home: &Path, bin: &Path) -> Result<()> {
    if !session_bus::peer_uses_home(home, "org.freedesktop.DBus")? {
        return Err("Application appearance is waiting for this home's session bus".into());
    }
    let theme = bin.join("doroshell-theme");
    // The frame redraw at login briefly takes the same theme lock. Re-read the
    // user's choice after contention; an interrupted theme stays pending.
    for attempt in 0..=20 {
        if has_records(home)? {
            return Ok(());
        }
        let status = Command::new(&theme).arg("--status").output()?;
        if !status.status.success() {
            return Err(String::from_utf8_lossy(&status.stderr).into_owned().into());
        }
        let state: Value = serde_json::from_slice(&status.stdout)?;
        if !state["managed"]
            .as_bool()
            .ok_or("Invalid theme ownership")?
        {
            return Ok(());
        }
        if !state["pending"]
            .as_bool()
            .ok_or("Invalid theme transaction status")?
        {
            let apps = state["apps"]
                .as_str()
                .filter(|m| matches!(*m, "dark" | "light"))
                .ok_or("Invalid saved application appearance")?;
            let out = Command::new(&theme).args(["--apps", apps]).output()?;
            if out.status.success() {
                print!("{}", String::from_utf8_lossy(&out.stdout));
                return Ok(());
            }
            let error = String::from_utf8_lossy(&out.stderr);
            if !error.contains("Theme settings are busy") {
                return Err(error.into_owned().into());
            }
        }
        if attempt < 20 {
            thread::sleep(Duration::from_millis(150));
        }
    }
    Err(
        "Theme transaction still pending or busy; application appearance will retry at login"
            .into(),
    )
}

pub fn run(home: &Path, bin: &Path, action: Action) -> Result<()> {
    let file = cli::receipt(home, SCOPE)?;
    let wants = || -> Result<bool> { Ok(path(home, THEME)?.try_exists()? && !has_records(home)?) };
    if !file.try_exists()? && (action != Action::Stage || !wants()?) {
        return Ok(());
    }
    let _lock = QtLock::acquire(&path(
        home,
        ".local/state/doroshell-native/appearance-upgrade.lock",
    )?)?;
    let (_, mut job) = cli::load(&file, SCOPE)?;
    if !job.is_null() && job["phase"] != "installed" {
        cli::finish(home, &file, &mut job)?;
        job = cli::load(&file, SCOPE)?.1;
    }
    if job.is_null() {
        if action == Action::Stage && wants()? {
            cli::switch_launcher_files(home, bin, SCOPE, "apply", false)?;
        }
        return Ok(());
    }
    if job["files"][ENTRY]["after"] == absent() {
        // A finished job owns no autostart file, even if the user later creates one.
        if action == Action::Release {
            write(&file, &absent())?;
        }
        return Ok(());
    }
    if action == Action::Release || !path(home, THEME)?.try_exists()? {
        return cli::switch_launcher_files(home, bin, SCOPE, "undo", false);
    }
    cli::check(home, &job["files"], "after", "after", false)?;
    if !has_records(home)? {
        if action == Action::Stage {
            return cli::switch_launcher_files(home, bin, SCOPE, "apply", false);
        }
        adopt(home, bin)?;
    }
    // Retain the completed receipt so subsequent upgrades never enqueue it again.
    let row = &mut job["files"][ENTRY];
    row["previous"] = row["after"].clone();
    row["after"] = absent();
    job["phase"] = json!("applying");
    cli::save(&file, &job)?;
    cli::finish(home, &file, &mut job)
}
