// SPDX-License-Identifier: GPL-2.0-or-later
//! RC2-compatible release and optional-layer journals. Callers hold update.lock.
use crate::cli::{panel_valid, revision, scope, BASE, OPTIONAL};
use crate::io::{atomic_text, ensure_dir, read_text, remove_file, run, sync_dir};
use crate::{Options, Result};
use std::ffi::CString;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub rev: String,
    pub channel: String,
    pub id: String,
}

fn build_id(id: &str) -> bool {
    id.strip_prefix("build-")
        .is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
}

pub(super) fn encode(s: &Selection) -> String {
    format!("{}\n{}\n{}\n", s.rev, s.channel, s.id)
}

fn decode(text: &str) -> Result<Selection> {
    let mut fields = text.split_terminator('\n');
    let (Some(rev), Some(channel), Some(id), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Err("Invalid native release receipt".into());
    };
    if !text.ends_with('\n')
        || !revision(rev)
        || !matches!(channel, "development" | "stable")
        || !build_id(id)
    {
        return Err("Invalid native release receipt".into());
    }
    Ok(Selection {
        rev: rev.into(),
        channel: channel.into(),
        id: id.into(),
    })
}

pub(super) fn selected(dir: &Path) -> Result<Option<Selection>> {
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(_) => ensure_dir(dir, false)?,
    }
    let text = read_text(&dir.join(".doroshell-release"))?
        .ok_or_else(|| format!("Preserving unowned runtime directory: {}", dir.display()))?;
    Ok(Some(decode(&text)?))
}

fn exchange(next: &Path, current: &Path) -> Result<()> {
    let flags = if selected(current)?.is_some() {
        libc::RENAME_EXCHANGE
    } else {
        libc::RENAME_NOREPLACE
    };
    let source = CString::new(next.as_os_str().as_bytes())?;
    let dest = CString::new(current.as_os_str().as_bytes())?;
    // Both C strings remain live for the call. The kernel performs the switch in one step.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            dest.as_ptr(),
            flags,
        )
    } != 0
    {
        return Err(format!(
            "Atomic runtime switch failed: {}",
            std::io::Error::last_os_error()
        )
        .into());
    }
    sync_dir(next.parent().ok_or("Missing staging directory")?)?;
    sync_dir(current.parent().ok_or("Missing release directory")?)
}

pub(super) fn migrated(home: &Path) -> bool {
    [
        ".local/state/doroshell-native/migration.json",
        ".local/state/lxqt-comfort/menu-install.json",
        ".local/state/doroshell/native-panel.json",
        ".local/state/doroshell/deployment.json",
    ]
    .iter()
    .any(|name| home.join(name).exists())
}

pub(super) fn deploy(current: &Path, o: &Options, mode: &str, legacy: bool) -> Result<()> {
    let program = if legacy {
        "bin/doroshell-migrate"
    } else {
        "bin/doroshell-core"
    };
    let mut cmd = Command::new(current.join(program));
    let action = if legacy && mode == "remove" {
        "undo"
    } else {
        mode
    };
    cmd.arg("--home").arg(&o.home).arg(format!("--{action}"));
    if !o.panel.is_empty() && matches!(mode, "plan" | "apply" | "refresh") {
        cmd.arg("--panel").arg(&o.panel);
    }
    if !legacy && !o.base.is_empty() && matches!(mode, "apply" | "plan" | "refresh" | "remove") {
        cmd.arg("--modules").args(&o.base);
    }
    run(&mut cmd)?;
    if legacy && mode == "remove" {
        println!("Restored the previous RC2 installation.");
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Choice {
    pub name: String,
    claim: String,
    pending: bool,
}

fn choice_text(choices: &[Choice]) -> String {
    let mut result = String::new();
    for c in choices {
        let phase = if c.pending { "pending" } else { "selected" };
        result.push_str(&format!("{} {} {phase}\n", c.name, c.claim));
    }
    result
}

pub(super) fn selections(root: &Path) -> Result<Vec<Choice>> {
    let text = read_text(&root.join("optional-selections"))?.unwrap_or_default();
    let mut choices = Vec::new();
    for line in text.lines() {
        let mut fields = line.split(' ');
        let (Some(name), Some(claim), Some(phase), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err("Invalid optional module transaction".into());
        };
        if !OPTIONAL.contains(&name)
            || !build_id(claim)
            || !matches!(phase, "pending" | "selected")
            || choices.iter().any(|c: &Choice| c.name == name)
        {
            return Err("Invalid optional module selection".into());
        }
        choices.push(Choice {
            name: name.into(),
            claim: claim.into(),
            pending: phase == "pending",
        });
    }
    if choice_text(&choices) != text {
        return Err("Invalid optional module transaction".into());
    }
    Ok(choices)
}

fn save_choices(root: &Path, choices: &[Choice]) -> Result<()> {
    let file = root.join("optional-selections");
    if choices.is_empty() {
        remove_file(&file)?;
    } else {
        atomic_text(&file, &choice_text(choices))?;
    }
    sync_dir(root)
}

fn module(root: &Path, o: &Options, c: &Choice, mode: &str) -> Result<()> {
    run(Command::new(root.join("current/bin/doroshell-modules"))
        .arg(&c.name)
        .arg("--home")
        .arg(&o.home)
        .arg(format!("--{mode}"))
        .arg("--claim")
        .arg(&c.claim))
}

fn add_options(root: &Path, o: &Options, id: &str, requested: &[String]) -> Result<()> {
    let mut choices = selections(root)?;
    for name in requested {
        let file = format!("{name}.json");
        let owned = o
            .home
            .join(".local/state/doroshell-native/modules")
            .join(&file)
            .try_exists()?;
        if let Some(entry) = choices.iter_mut().find(|c| c.name == *name) {
            if !entry.pending && name != "taskbar-drag" && !owned {
                entry.pending = true;
                save_choices(root, &choices)?;
            }
        } else if !owned
            && !o
                .home
                .join(".local/state/doroshell")
                .join(&file)
                .try_exists()?
        {
            choices.push(Choice {
                name: name.clone(),
                claim: id.into(),
                pending: true,
            });
            save_choices(root, &choices)?;
        }
    }
    for i in 0..choices.len() {
        if choices[i].pending {
            module(root, o, &choices[i], "recover")?;
            module(root, o, &choices[i], "apply")?;
            choices[i].pending = false;
            save_choices(root, &choices)?;
        }
    }
    Ok(())
}

fn remove_options(
    root: &Path,
    o: &Options,
    build: Option<&str>,
    names: Option<&[String]>,
) -> Result<()> {
    let mut choices = selections(root)?;
    for i in (0..choices.len()).rev() {
        let c = &choices[i];
        if build.is_some_and(|id| c.claim != id)
            || names.is_some_and(|list| !list.contains(&c.name))
        {
            continue;
        }
        if c.name != "taskbar-drag" {
            module(root, o, c, "recover")?;
            module(root, o, c, "undo")?;
        }
        choices.remove(i);
        save_choices(root, &choices)?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Change {
    pub release: Selection,
    pub previous: String,
    pub stage: String,
    pub refresh: bool,
    pub legacy: bool,
    pub panel: String,
    pub extras: Vec<String>,
    pub base: Vec<String>,
}

pub(super) fn record(p: &Change) -> String {
    let mut head = format!(
        "{} {} {} {} {}",
        p.previous,
        p.stage,
        if p.refresh { "refresh" } else { "apply" },
        if p.legacy { "migrate" } else { "core" },
        if p.panel.is_empty() { "-" } else { &p.panel }
    );
    for extra in &p.extras {
        head.push(' ');
        head.push_str(extra);
    }
    for base in &p.base {
        head.push_str(" @");
        head.push_str(base);
    }
    head.push('\n');
    head.push_str(&encode(&p.release));
    head
}

pub(super) fn change(text: &str) -> Result<Change> {
    let (head, release) = text
        .split_once('\n')
        .ok_or("Incomplete update transaction record")?;
    let mut words = head.split(' ');
    let (Some(previous), Some(stage), Some(mode), Some(target), Some(panel)) = (
        words.next(),
        words.next(),
        words.next(),
        words.next(),
        words.next(),
    ) else {
        return Err("Invalid release transaction".into());
    };
    if (previous != "none" && !build_id(previous))
        || !build_id(stage)
        || !matches!(mode, "apply" | "refresh")
        || (mode == "refresh" && previous == "none")
        || !matches!(target, "core" | "migrate")
        || (panel != "-" && (target == "migrate" || !panel_valid(panel)))
    {
        return Err("Invalid release transaction".into());
    }
    let mut p = Change {
        release: decode(release)?,
        previous: previous.into(),
        stage: stage.into(),
        refresh: mode == "refresh",
        legacy: target == "migrate",
        panel: if panel == "-" {
            String::new()
        } else {
            panel.into()
        },
        extras: Vec::new(),
        base: Vec::new(),
    };
    for word in words {
        let (name, list) = if let Some(name) = word.strip_prefix('@') {
            if !BASE.contains(&name)
                && !matches!(
                    name,
                    "single-desktop"
                        | "clipboard"
                        | "start-shortcut"
                        | "none"
                        | "taskbar"
                        | "taskbar-size"
                        | "taskbar-drag"
                )
            {
                return Err("Invalid core scope in pending release".into());
            }
            (name, &mut p.base)
        } else {
            if !OPTIONAL.contains(&word) {
                return Err("Invalid optional module in pending release".into());
            }
            (word, &mut p.extras)
        };
        if list.iter().any(|v| v == name) {
            return Err("Duplicate module in pending release".into());
        }
        list.push(name.into());
    }
    if record(&p) != text {
        return Err("Invalid release transaction".into());
    }
    Ok(p)
}

fn overlaps(name: &str, base: &[String], optional: &[String]) -> bool {
    let core = |component: &str| base.iter().any(|n| n == "core" || n == component);
    let panel = |s: &str| s == "clipboard" || s.starts_with("taskbar");
    optional.iter().any(|n| n == name)
        || match name {
            "single-desktop" => core("snapping") || core("theme") || core("single-desktop"),
            "start-shortcut" => core("screenshots") || core("start-shortcut"),
            n if panel(n) => core("native-panel") || optional.iter().chain(base).any(|s| panel(s)),
            "kate" | "dolphin" => optional.iter().any(|s| s == "kate" || s == "dolphin"),
            n if n.ends_with("-dark") => core("theme"),
            _ => false,
        }
}

fn base_transaction(
    root: &Path,
    o: &Options,
    transaction: &str,
    base: &[String],
    removing: &[String],
    act: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let file = root.join("optional-layers");
    let saved = read_text(&file)?;
    let phase = if let Some(text) = &saved {
        match text.split_once('\n') {
            Some((phase, previous)) if previous == transaction => phase,
            Some(("complete", _)) => "suspend",
            _ => return Err("Finish the earlier optional module transaction first".into()),
        }
    } else {
        "suspend"
    };
    let affected = || -> Result<Vec<Choice>> {
        Ok(selections(root)?
            .into_iter()
            .filter(|c| !c.pending && overlaps(&c.name, base, removing))
            .collect())
    };
    let checkpoint = |phase: &str| -> Result<()> {
        atomic_text(&file, &format!("{phase}\n{transaction}"))?;
        sync_dir(root)
    };
    if saved.is_none() && affected()?.is_empty() {
        act()?;
        return checkpoint("complete");
    }
    let mut next = phase;
    if next == "suspend" {
        checkpoint("suspend")?;
        for c in affected()?.iter().rev() {
            module(root, o, c, "recover")?;
            module(root, o, c, "suspend")?;
        }
        checkpoint("base")?;
        next = "base";
    }
    if next == "base" {
        act()?;
        checkpoint("resume")?;
        next = "resume";
    }
    if next == "resume" {
        for c in affected()? {
            module(root, o, &c, "recover")?;
            module(root, o, &c, "resume")?;
        }
        return checkpoint("complete");
    }
    if next != "complete" {
        return Err("Invalid optional module transaction phase".into());
    }
    Ok(())
}

const SESSION: &str = ".doroshell-rust-session-v1";
const DISPLAY_RESTORE: &str = ".doroshell-display-restore-v1";
const APPEARANCE: &str = ".doroshell-appearance-upgrade-v1";
const FOLDERS: &str = ".doroshell-folder-defaults-v1";
const THEME: &str = ".doroshell-rust-theme-v1";
fn marked(runtime: &Path, name: &str) -> Result<bool> {
    match read_text(&runtime.join(name))?.as_deref() {
        Some("1\n") => Ok(true),
        None => Ok(false),
        _ => Err(format!("Invalid runtime capability marker: {name}").into()),
    }
}

fn downgrade(from: &Path, to: &Path, marker: &str) -> Result<bool> {
    Ok(marked(from, marker)? && !marked(to, marker)?)
}

fn setup(rust: &Path, o: &Options, action: &str) -> Command {
    let mut cmd = Command::new(rust.join("bin/doroshell-setup"));
    cmd.arg(action).arg("--home").arg(&o.home);
    cmd
}

fn supports_migrated_commands(runtime: &Path, home: &Path) -> Result<bool> {
    let probe = Command::new(runtime.join("bin/doroshell-migrate"))
        .arg("--capabilities")
        .env("HOME", home)
        .output()?;
    match probe.status.code() {
        Some(0) => Ok(probe
            .stdout
            .split(u8::is_ascii_whitespace)
            .any(|cap| cap == b"maintenance-commands-v1")),
        Some(1 | 2) => Ok(false), // The previous CLI rejects an unknown option.
        _ => Err(format!("Cannot check the target migration helper: {}", probe.status).into()),
    }
}

// Release the new registrations before the exchange. Even an older maintenance
// binary can then finish a switch interrupted immediately after the exchange.
fn handoff_commands(home: &Path, source: &Path, target: &Path) -> Result<()> {
    let state = home.join(".local/state/doroshell-native");
    if (!state.join("migration-update.json").try_exists()?
        && !state.join("migration-remove.json").try_exists()?)
        || supports_migrated_commands(target, home)?
    {
        return Ok(());
    }
    run(Command::new(source.join("bin/doroshell-migrate"))
        .arg("--release-commands")
        .arg("--home")
        .arg(home))
}

// Restore any work performed while the original executable was still selected.
fn cancel_stage(root: &Path, p: &Change, o: &Options) -> Result<()> {
    let current = root.join("current");
    let dir = root.join(&p.stage);
    ensure_dir(&dir, false)?;
    let staged = dir.join("activation");
    if selected(&staged)?.as_ref() != Some(&p.release) {
        return Err("Cannot cancel this switch: staged release changed".into());
    }
    if downgrade(&current, &staged, SESSION)? {
        run(&mut setup(&current, o, "--cancel-rc2-session"))?;
    }
    if downgrade(&current, &staged, THEME)? {
        run(setup(&current, o, "--cancel-rc2-theme")
            .arg("--target-runtime")
            .arg(&staged))?;
    }
    switch_workspace(&staged, &current, o, "--prepare-session")?;
    let restore_commands = p.legacy
        && o.home
            .join(".local/state/doroshell-native/migration.json")
            .is_file()
        && supports_migrated_commands(&current, &o.home)?
        && !supports_migrated_commands(&staged, &o.home)?;
    if restore_commands
        || downgrade(&current, &staged, SESSION)?
        || downgrade(&current, &staged, DISPLAY_RESTORE)?
        || downgrade(&current, &staged, APPEARANCE)?
        || downgrade(&current, &staged, FOLDERS)?
    {
        deploy(&current, o, "recover", p.legacy)?;
        deploy(&current, o, "refresh", p.legacy)?;
    }
    switch_workspace(&staged, &current, o, "--finish-session")
}

fn finish_handoff(parked: &Path, current: &Path, o: &Options) -> Result<()> {
    if downgrade(parked, current, SESSION)?
        && o.home
            .join(".local/state/doroshell-native/rc2-session-reapply.json")
            .try_exists()?
    {
        run(setup(parked, o, "--finish-rc2-session")
            .arg("--target-bin")
            .arg(current.join("bin")))?;
    }
    if downgrade(parked, current, THEME)? {
        run(setup(parked, o, "--finish-rc2-theme")
            .arg("--target-runtime")
            .arg(current))?;
    }
    Ok(())
}

pub(super) fn prepare_pending_removal(
    root: &Path,
    p: &Change,
    o: &Options,
    active: &Selection,
) -> Result<()> {
    if p.previous == "none" || p.previous == p.release.id {
        return Ok(());
    }
    if active.id == p.previous {
        return cancel_stage(root, p, o);
    }
    let dir = root.join(&p.stage);
    ensure_dir(&dir, false)?;
    let parked = dir.join("activation");
    if selected(&parked)?.is_none_or(|s| s.id != p.previous) {
        return Err("Cannot complete release handoff: previous build unavailable".into());
    }
    finish_handoff(&parked, &root.join("current"), o)
}

// An existing single-desktop selection owns a value in a different WM configuration
// on either side of the Rust transition. Use the helper that understands both receipts.
fn switch_workspace(source: &Path, target: &Path, o: &Options, phase: &str) -> Result<()> {
    let receipt = o
        .home
        .join(".local/state/doroshell-native/modules/single-desktop.json");
    if !receipt.try_exists()? {
        return Ok(());
    }
    let source_rust = marked(source, SESSION)?;
    let target_rust = marked(target, SESSION)?;
    if source_rust == target_rust {
        return Ok(());
    }
    let rust = if source_rust { source } else { target };
    if !marked(rust, ".doroshell-rust-modules-v1")? {
        return Ok(());
    }
    run(Command::new(rust.join("bin/doroshell-modules"))
        .arg("single-desktop")
        .arg(phase)
        .arg(if target_rust { "xfwm4" } else { "openbox" })
        .arg("--home")
        .arg(&o.home))
}

pub(super) fn resume(root: &Path, options: &Options) -> Result<()> {
    let Some(pending) = read_text(&root.join("pending"))? else {
        return Ok(());
    };
    let p = change(&pending)?;
    let mut o = options.clone();
    o.panel.clone_from(&p.panel);
    o.base.clone_from(&p.base);
    let current = root.join("current");
    let active = selected(&current)?;
    if active.as_ref() != Some(&p.release) {
        if active.as_ref().map_or("none", |s| &s.id) != p.previous {
            return Err("Selected runtime changed during staging".into());
        }
        let stage = root.join(&p.stage);
        ensure_dir(&stage, false)?;
        let next = stage.join("activation");
        if selected(&next)?.as_ref() != Some(&p.release) {
            return Err("Incomplete staged runtime; preserving current build".into());
        }
        if p.legacy && p.previous != "none" {
            handoff_commands(&o.home, &current, &next)?;
        }
        if p.stage != p.release.id {
            remove_options(root, &o, Some(&p.previous), None)?;
        }
        if p.previous != "none" {
            switch_workspace(&current, &next, &o, "--prepare-session")?;
        }
        if p.previous != "none" {
            if downgrade(&current, &next, APPEARANCE)? {
                run(&mut setup(&current, &o, "--release-appearance"))?;
            }
            if downgrade(&current, &next, FOLDERS)?
                && o.home
                    .join(".local/state/doroshell-native/modules/file-manager.json")
                    .try_exists()?
            {
                for op in ["--recover", "--undo"] {
                    run(Command::new(current.join("bin/doroshell-modules"))
                        .args(["file-manager", op, "--claim", "desktop", "--home"])
                        .arg(&o.home))?;
                }
            }
            if downgrade(&current, &next, THEME)? {
                run(setup(&current, &o, "--prepare-rc2-theme")
                    .arg("--target-runtime")
                    .arg(&next))?;
            }
            if downgrade(&current, &next, SESSION)? {
                run(&mut setup(&current, &o, "--restore-rc2-session"))?;
            }
            if downgrade(&current, &next, DISPLAY_RESTORE)? {
                run(&mut setup(&current, &o, "--restore-rc2-display"))?;
            }
        }
        exchange(&next, &current)?;
    }
    let parked = root.join(&p.stage).join("activation");
    let switched = p.previous != "none" && p.previous != p.release.id;
    if switched {
        if selected(&parked)?.is_none_or(|s| s.id != p.previous) {
            return Err("Cannot finish the switch: previous build unavailable".into());
        }
        finish_handoff(&parked, &current, &o)?;
    }
    base_transaction(root, &o, &pending, &p.base, &[], || {
        if p.refresh {
            // A previous refresh may have stopped inside its recorded base step.
            deploy(&current, &o, "recover", p.legacy)?;
            deploy(&current, &o, "refresh", p.legacy)
        } else {
            deploy(&current, &o, "recover", p.legacy)?;
            deploy(&current, &o, "apply", p.legacy)
        }
    })?;
    if switched {
        switch_workspace(&parked, &current, &o, "--finish-session")?;
    }
    add_options(root, &o, &p.release.id, &p.extras)?;
    if p.previous != p.release.id {
        atomic_text(&root.join("last-switch"), &pending)?;
        sync_dir(root)?;
    }
    remove_file(&root.join("pending"))?;
    sync_dir(root)?;
    remove_file(&root.join("optional-layers"))?;
    sync_dir(root)
}

pub(super) fn rollback(root: &Path, o: &Options) -> Result<()> {
    let current = root.join("current");
    let pending_file = root.join("pending");
    let pending = read_text(&pending_file)?;
    let text = match pending {
        Some(ref text) => text.clone(),
        None => read_text(&root.join("last-switch"))?.ok_or("No release switch to roll back")?,
    };
    let p = change(&text)?;
    if pending.is_some() {
        if p.previous == p.release.id {
            return Err("Optional configuration is pending. Use --recover or remove.".into());
        }
        if p.stage == p.release.id && selected(&current)?.is_some_and(|s| s.id == p.previous) {
            cancel_stage(root, &p, o)?;
            remove_file(&pending_file)?;
            return sync_dir(root);
        }
    }
    if p.previous == "none" {
        return Err("First installation has no predecessor; use remove to undo it".into());
    }
    // A reverse transaction is idempotent: a second rollback must never toggle the selection.
    if p.stage != p.release.id {
        return resume(root, o);
    }
    if selected(&current)?.as_ref() != Some(&p.release) {
        return Err("Cannot roll back a different selection".into());
    }
    let stage = root.join(&p.stage);
    ensure_dir(&stage, false)?;
    let predecessor = selected(&stage.join("activation"))?
        .filter(|s| s.id == p.previous)
        .ok_or("Previous build unavailable")?;
    if pending.is_some() {
        let layers = root.join("optional-layers");
        if let Some(saved) = read_text(&layers)? {
            let (phase, prior) = saved
                .split_once('\n')
                .ok_or("Invalid optional layer journal")?;
            if prior != text || !matches!(phase, "suspend" | "base" | "resume" | "complete") {
                return Err("Finish the earlier optional transaction before rollback".into());
            }
            if phase == "base" {
                deploy(&current, o, "recover", p.legacy)?;
            }
            for c in selections(root)? {
                if !c.pending && overlaps(&c.name, &p.base, &[]) {
                    module(root, o, &c, "recover")?;
                    module(root, o, &c, "resume")?;
                }
            }
            remove_file(&layers)?;
            sync_dir(root)?;
        }
    }
    let back = Change {
        release: predecessor,
        previous: p.release.id,
        stage: p.stage,
        refresh: true,
        legacy: p.legacy,
        panel: String::new(),
        extras: Vec::new(),
        base: Vec::new(),
    };
    atomic_text(&pending_file, &record(&back))?;
    sync_dir(root)?;
    resume(root, o)
}

pub(super) fn begin_removal(
    root: &Path,
    active: &Selection,
    legacy: bool,
    o: &Options,
) -> Result<()> {
    let data = if o.explicit_scope {
        if legacy {
            return Err("RC2 partial removal requires its original installer".into());
        }
        let partial = Change {
            release: active.clone(),
            previous: active.id.clone(),
            stage: active.id.clone(),
            refresh: true,
            legacy: false,
            panel: String::new(),
            extras: o.extras.clone(),
            base: scope(o, true),
        };
        format!("partial\n{}", record(&partial))
    } else {
        format!(
            "{} {}\n",
            active.id,
            if legacy { "migrate" } else { "core" }
        )
    };
    atomic_text(&root.join("removing"), &data)?;
    sync_dir(root)
}

pub(super) fn finish_removal(root: &Path, options: &Options, active: &Selection) -> Result<()> {
    let state = read_text(&root.join("removing"))?.ok_or("Missing removal transaction")?;
    let mut o = options.clone();
    o.panel.clear();
    o.base.clear();
    if let Some(text) = state.strip_prefix("partial\n") {
        let p = change(text)?;
        if &p.release != active
            || p.legacy
            || p.previous != active.id
            || p.stage != active.id
            || !p.refresh
            || p.base.is_empty()
            || !p.panel.is_empty()
        {
            return Err("Invalid partial removal transaction".into());
        }
        o.base.clone_from(&p.base);
        base_transaction(root, &o, &state, &p.base, &p.extras, || {
            remove_options(root, &o, None, Some(&p.extras))?;
            if o.base != ["none"] {
                deploy(&root.join("current"), &o, "remove", false)?;
            }
            Ok(())
        })?;
    } else {
        let legacy = state == format!("{} migrate\n", active.id);
        if !legacy && state != format!("{} core\n", active.id) {
            return Err("Release changed during removal".into());
        }
        remove_options(root, &o, None, None)?;
        deploy(&root.join("current"), &o, "remove", legacy)?;
    }
    remove_file(&root.join("pending"))?;
    remove_file(&root.join("removing"))?;
    sync_dir(root)?;
    remove_file(&root.join("optional-layers"))?;
    sync_dir(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Home(PathBuf);
    impl Home {
        fn new() -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "doro-transaction-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn options(&self) -> Options {
            Options {
                home: self.0.clone(),
                ..Options::default()
            }
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn release(id: &str, channel: &str) -> Selection {
        Selection {
            rev: "0123456789abcdef0123456789abcdef01234567".into(),
            id: id.into(),
            channel: channel.into(),
        }
    }
    fn stage(root: &Path, next: &Selection, previous: Option<&Selection>, core: &str) {
        let dir = root.join(&next.id).join("activation");
        fs::create_dir_all(dir.join("bin")).unwrap();
        symlink(core, dir.join("bin/doroshell-core")).unwrap();
        fs::write(dir.join(".doroshell-release"), encode(next)).unwrap();
        let pending = Change {
            release: next.clone(),
            previous: previous.map_or("none", |p| &p.id).into(),
            stage: next.id.clone(),
            refresh: previous.is_some(),
            legacy: false,
            panel: String::new(),
            extras: vec![],
            base: vec![],
        };
        fs::write(root.join("pending"), record(&pending)).unwrap();
    }
    fn program(path: &Path, script: &str) {
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn rc2_receipt_bytes_and_optional_scope_are_strict() {
        let old = release("build-A1b2C3", "stable");
        let body = "0123456789abcdef0123456789abcdef01234567\nstable\nbuild-A1b2C3\n";
        let text = format!(
            "build-xxxxXX build-A1b2C3 refresh core panel2 kate @menu @screenshots\n{body}"
        );
        let p = change(&text).unwrap();
        assert_eq!(decode(body).unwrap(), old);
        assert_eq!(record(&p), text);
        for bad in [
            body.trim_end().to_owned(),
            body.replace("stable", "build"),
            body.replace("build-A1b2C3", "../escape"),
            format!("{body}\n"),
        ] {
            assert!(decode(&bad).is_err());
        }
        for bad in [
            text.replace("build-xxxxXX", "../source"),
            text.replace("build-xxxxXX", "none"),
            text.replace("refresh", "pending"),
            text.replace("core panel2", "migrate panel2"),
            text.replace("panel2", "panel0"),
            text.replace("kate @menu", "@menu kate"),
            text.replace("@menu", "@unknown"),
            text.replace("kate", "kate kate"),
            text.replace("@menu", "@menu @menu"),
        ] {
            assert!(change(&bad).is_err(), "{bad:?}");
        }
        let home = Home::new();
        let file = home.0.join("optional-selections");
        fs::write(
            &file,
            "kate build-A1b2C3 pending\nclipboard build-xxX123 selected\n",
        )
        .unwrap();
        let valid = selections(&home.0).unwrap();
        assert!(valid[0].pending && !valid[1].pending);
        for invalid in [
            "kate build-A1b2C3 other\n",
            "kate build-A1b2C3 pending\nkate build-xxX123 selected\n",
            "unknown build-A1b2C3 pending\n",
            "kate ../other pending\n",
            "kate build-xxX123 selected",
        ] {
            fs::write(&file, invalid).unwrap();
            assert!(selections(&home.0).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn failed_switch_retries_and_rollback_restores_exact_runtime_once() {
        let home = Home::new();
        let root = &home.0;
        let o = home.options();
        let one = release("build-000001", "development");
        let two = release("build-000002", "stable");
        stage(root, &one, None, "/usr/bin/true");
        resume(root, &o).unwrap();
        let current = root.join("current");
        assert_eq!(selected(&current).unwrap(), Some(one.clone()));
        assert!(rollback(root, &o).is_err());

        stage(root, &two, Some(&one), "/usr/bin/false");
        let next = root.join(&two.id).join("activation");
        assert!(resume(root, &o).is_err());
        assert_eq!(selected(&next).unwrap(), Some(one.clone()));
        assert_eq!(selected(&current).unwrap(), Some(two.clone()));
        assert!(root.join("pending").exists());
        fs::remove_file(current.join("bin/doroshell-core")).unwrap();
        symlink("/usr/bin/true", current.join("bin/doroshell-core")).unwrap();
        resume(root, &o).unwrap();
        assert!(!root.join("pending").exists());
        rollback(root, &o).unwrap();
        rollback(root, &o).unwrap();
        assert_eq!(selected(&current).unwrap(), Some(one));
        assert_eq!(selected(&next).unwrap(), Some(two));
    }

    #[test]
    fn folder_defaults_are_released_before_an_older_helper_is_selected() {
        let home = Home::new();
        let root = &home.0;
        let opts = home.options();
        let old = release("build-000001", "development");
        let new = release("build-000002", "development");
        stage(root, &old, None, "/usr/bin/true");
        resume(root, &opts).unwrap();
        stage(root, &new, Some(&old), "/usr/bin/true");
        let next = root.join(&new.id).join("activation");
        fs::write(next.join(FOLDERS), "1\n").unwrap();
        program(
            &next.join("bin/doroshell-modules"),
            r#"#!/bin/sh
set -eu
[ "$1" = file-manager ] && [ "$3" = --claim ] && [ "$4" = desktop ] && [ "$5" = --home ] || exit 4
printf '%s\n' "$2" >> "$6/folder-calls"
[ "$2" = --recover ] || [ -f "$6/allow-undo" ]
"#,
        );
        resume(root, &opts).unwrap();
        let state = root.join(".local/state/doroshell-native/modules");
        fs::create_dir_all(&state).unwrap();
        fs::write(state.join("file-manager.json"), "{}").unwrap();
        assert!(rollback(root, &opts).is_err());
        assert_eq!(selected(&root.join("current")).unwrap(), Some(new));
        fs::write(root.join("allow-undo"), "").unwrap();
        resume(root, &opts).unwrap();
        assert_eq!(selected(&root.join("current")).unwrap(), Some(old));
        assert_eq!(
            fs::read_to_string(root.join("folder-calls")).unwrap(),
            "--recover\n--undo\n--recover\n--undo\n"
        );
    }

    #[test]
    fn rollback_restores_rc2_session_before_exchanging_only_across_formats() {
        for pred_is_rust in [false, true] {
            let home = Home::new();
            let root = &home.0;
            let o = home.options();
            let one = release("build-ABC123", "stable");
            let two = release("build-ABC456", "development");
            let marker = ".doroshell-rust-session-v1";
            stage(root, &one, None, "/usr/bin/true");
            if pred_is_rust {
                fs::write(root.join(&one.id).join("activation").join(marker), "1\n").unwrap();
            }
            resume(root, &o).unwrap();
            stage(root, &two, Some(&one), "/usr/bin/true");
            let next = root.join(&two.id).join("activation");
            fs::write(next.join(marker), "1\n").unwrap();
            program(&next.join("bin/doroshell-setup"),
                "#!/bin/sh\nset -eu\ntest \"$1\" = --restore-rc2-session && test \"$2\" = --home || exit 2\nprintf 'restore\\n' >> \"$3/calls\"\ntest -f \"$3/ready\"\n");
            resume(root, &o).unwrap();
            let current = root.join("current");
            if !pred_is_rust {
                assert!(rollback(root, &o).is_err());
                assert_eq!(selected(&current).unwrap(), Some(two.clone()));
                assert_eq!(selected(&next).unwrap(), Some(one.clone()));
                assert!(root.join("pending").exists());
                fs::write(root.join("ready"), "").unwrap();
                resume(root, &o).unwrap();
                assert_eq!(
                    fs::read_to_string(root.join("calls")).unwrap(),
                    "restore\nrestore\n"
                );
            } else {
                rollback(root, &o).unwrap();
                assert!(!root.join("calls").exists());
            }
            assert_eq!(selected(&current).unwrap(), Some(one));
            assert_eq!(selected(&next).unwrap(), Some(two));
            assert!(!root.join("pending").exists());
        }
    }

    #[test]
    fn interrupted_theme_downgrade_can_be_cancelled_before_exchange_or_finished_afterwards() {
        for cancel in [true, false] {
            let home = Home::new();
            let root = &home.0;
            let o = home.options();
            let rust = release("build-000001", "development");
            let cpp = release("build-000002", "development");
            stage(root, &rust, None, "/usr/bin/true");
            let dir = root.join(&rust.id).join("activation");
            for name in [SESSION, THEME] {
                fs::write(dir.join(name), "1\n").unwrap();
            }
            program(
                &dir.join("bin/doroshell-setup"),
                r#"#!/bin/sh
set -eu
current=$(tail -1 "$3/current/.doroshell-release")
printf '%s %s\n' "$1" "$current" >> "$3/actions"
if [ "$1" = --restore-rc2-session ]; then test -f "$3/ready"; fi
"#,
            );
            resume(root, &o).unwrap();
            stage(root, &cpp, Some(&rust), "/usr/bin/true");
            assert!(resume(root, &o).is_err());
            assert_eq!(selected(&root.join("current")).unwrap(), Some(rust.clone()));
            if cancel {
                rollback(root, &o).unwrap();
                assert_eq!(selected(&root.join("current")).unwrap(), Some(rust));
            } else {
                fs::write(root.join("ready"), "").unwrap();
                resume(root, &o).unwrap();
                assert_eq!(selected(&root.join("current")).unwrap(), Some(cpp));
            }
            assert!(!root.join("pending").exists());
            let log = fs::read_to_string(root.join("actions")).unwrap();
            assert!(log.starts_with(
                "--prepare-rc2-theme build-000001\n--restore-rc2-session build-000001\n"
            ));
            if cancel {
                assert!(log.ends_with(
                    "--cancel-rc2-session build-000001\n--cancel-rc2-theme build-000001\n"
                ));
            } else {
                assert!(log.ends_with("--finish-rc2-theme build-000002\n"));
            }
        }
    }

    #[test]
    fn workspace_migration_surrounds_the_release_exchange_in_both_directions() {
        let home = Home::new();
        let root = &home.0;
        let o = home.options();
        let one = release("build-000001", "stable");
        let two = release("build-000002", "stable");
        stage(root, &one, None, "/usr/bin/true");
        resume(root, &o).unwrap();
        let receipts = root.join(".local/state/doroshell-native/modules");
        fs::create_dir_all(&receipts).unwrap();
        fs::write(receipts.join("single-desktop.json"), "fixture").unwrap();
        stage(root, &two, Some(&one), "/usr/bin/true");
        let staged = root.join(&two.id).join("activation");
        for marker in [".doroshell-rust-session-v1", ".doroshell-rust-modules-v1"] {
            fs::write(staged.join(marker), "1\n").unwrap();
        }
        program(&staged.join("bin/doroshell-modules"),
            "#!/bin/sh\nset -eu\ntest \"$1\" = single-desktop && test \"$4\" = --home\nprintf '%s %s %s\\n' \"$2\" \"$3\" \"$(tail -1 \"$5/current/.doroshell-release\")\" >> \"$5/calls\"\n");
        program(&staged.join("bin/doroshell-setup"), "#!/bin/sh\nexit 0\n");
        resume(root, &o).unwrap();
        rollback(root, &o).unwrap();
        assert_eq!(fs::read_to_string(root.join("calls")).unwrap(),
            "--prepare-session xfwm4 build-000001\n--finish-session xfwm4 build-000002\n--prepare-session openbox build-000002\n--finish-session openbox build-000001\n");
    }

    #[test]
    fn unsafe_or_conflicting_stage_never_replaces_incumbent() {
        let home = Home::new();
        let root = &home.0;
        let o = home.options();
        let one = release("build-110000", "stable");
        let two = release("build-220000", "development");
        stage(root, &one, None, "/usr/bin/true");
        resume(root, &o).unwrap();
        stage(root, &two, Some(&one), "/usr/bin/true");
        let stage = root.join(&two.id);
        fs::rename(&stage, root.join("different")).unwrap();
        symlink(root.join("different"), &stage).unwrap();
        assert!(resume(root, &o).is_err());
        assert_eq!(selected(&root.join("current")).unwrap(), Some(one.clone()));
        fs::remove_file(&stage).unwrap();
        fs::rename(root.join("different"), &stage).unwrap();
        fs::write(stage.join("activation/.doroshell-release"), encode(&one)).unwrap();
        assert!(resume(root, &o).is_err());
        assert_eq!(selected(&root.join("current")).unwrap(), Some(one));
        assert!(root.join("pending").exists());
    }

    #[test]
    fn partial_removal_replays_recorded_scope_and_layer_order() {
        let home = Home::new();
        let root = &home.0;
        let mut o = home.options();
        let release = release("build-abc123", "stable");
        stage(root, &release, None, "/usr/bin/true");
        resume(root, &o).unwrap();
        let bin = root.join("current/bin");
        fs::remove_file(bin.join("doroshell-core")).unwrap();
        program(&bin.join("doroshell-core"),
            "#!/bin/sh\nset -eu\nprintf '%s %s %s\\n' \"$3\" \"$4\" \"$5\" >> \"$2/calls\"\ntest -f \"$2/ready\"\n");
        program(
            &bin.join("doroshell-modules"),
            "#!/bin/sh\nprintf '%s %s %s\\n' \"$1\" \"$4\" \"$6\" >> \"$3/calls\"\n",
        );
        let choices = "start-shortcut build-abc123 selected\nkate build-one123 selected\n";
        fs::write(root.join("optional-selections"), choices).unwrap();
        o.explicit_scope = true;
        o.base = vec!["screenshots".into()];
        assert!(begin_removal(root, &release, true, &o).is_err());
        assert!(!root.join("removing").exists());
        begin_removal(root, &release, false, &o).unwrap();
        let saved = read_text(&root.join("removing")).unwrap().unwrap();
        assert!(
            saved.starts_with("partial\nbuild-abc123 build-abc123 refresh core - @screenshots\n")
        );
        assert!(finish_removal(root, &o, &release).is_err());
        assert_eq!(
            read_text(&root.join("optional-layers")).unwrap(),
            Some(format!("base\n{saved}"))
        );
        o.base = vec!["core".into()];
        fs::write(root.join("ready"), "").unwrap();
        finish_removal(root, &o, &release).unwrap();
        assert_eq!(fs::read_to_string(root.join("calls")).unwrap(),
            "start-shortcut --recover build-abc123\nstart-shortcut --suspend build-abc123\n--remove --modules screenshots\n--remove --modules screenshots\nstart-shortcut --recover build-abc123\nstart-shortcut --resume build-abc123\n");
        assert_eq!(
            fs::read_to_string(root.join("optional-selections")).unwrap(),
            choices
        );
        assert!(!root.join("removing").exists() && !root.join("optional-layers").exists());
    }
}
