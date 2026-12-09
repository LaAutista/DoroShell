// SPDX-License-Identifier: GPL-2.0-or-later
mod bundle;
mod cli;
mod gamer;
mod io;
mod transaction;
use cli::Options;
use io::{atomic_text, ensure_dir, read_text, remove_file, run, sync_dir, temp_dir};
use std::{
    env, fs,
    path::Path,
    process::{Command, ExitCode},
    time::Duration,
};
use transaction::{Change, Selection};

pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HELP:&str="doroshell-maintenance bootstrap [--apply|--plan|--recover|--prerequisites] [--channel development|stable] [--ref REV] [--no-packages] [--home PATH] [--panel panelN] [--modules NAME...] [--with MODULE]...\ndoroshell-maintenance update | remove | rollback | repair --kind panel|desktop|input --current PATH [--force]";

fn perform(mut o: Options, os_release: &Path) -> Result<()> {
    if o.action == "help" {
        println!("{HELP}");
        return Ok(());
    }
    if io::uid() == 0 {
        return Err("Run as your normal desktop user".into());
    }
    if o.home.to_str().is_none() {
        return Err("DoroShell requires UTF-8 paths for the home and installer arguments.".into());
    }
    if !o.home.is_absolute() || o.home.canonicalize()? != o.home {
        return Err("Expected canonical home path".into());
    }
    ensure_dir(&o.home, false)?;
    let legacy = transaction::migrated(&o.home);
    if legacy && !o.panel.is_empty() {
        return Err("RC2 migration preserves the existing panel selection. Omit --panel.".into());
    }
    let root = o.home.join(".local/share/doroshell/native");
    let current = root.join("current");
    let mut ancestor = o.home.clone();
    for part in [".local", "share", "doroshell", "native"] {
        ancestor.push(part);
        match fs::symlink_metadata(&ancestor) {
            Ok(_) => ensure_dir(&ancestor, false)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    let state = o.home.join(".local/state/doroshell-native");
    let receipt = state.join(if legacy {
        "migration.json"
    } else {
        "core.json"
    });
    let installed = receipt.is_file();
    if matches!(o.action.as_str(), "apply" | "plan")
        && !state.join("core.json").exists()
        && !state.join("migration.json").exists()
    {
        let issues = bundle::install_blockers(&o.home, os_release)?;
        if !issues.is_empty() {
            return Err(issues.join("\n").into());
        }
    }
    if matches!(o.action.as_str(), "plan" | "prerequisites") {
        bundle::prerequisites(false, false)?;
        println!("Build the selected DoroShell release and stage it for next login.");
        if o.action == "plan" {
            let active = transaction::selected(&current)?;
            cli::prepare(&mut o, legacy, installed)?;
            for n in &o.base {
                println!("Base module: {n}");
            }
            if active.is_some() {
                transaction::deploy(&current, &o, "plan", legacy)?;
            }
            for n in &o.extras {
                println!("Optional module: {n}");
                if active.is_some() {
                    run(Command::new(current.join("bin/doroshell-modules"))
                        .arg(n)
                        .arg("--plan")
                        .arg("--home")
                        .arg(&o.home))?;
                }
            }
        }
        return Ok(());
    }
    if o.action == "plan-remove" {
        if transaction::selected(&current)?.is_none() {
            println!("No native installation selected.");
            return Ok(());
        }
        if o.explicit_scope && legacy {
            return Err("RC2 partial removal requires its original installer".into());
        }
        if o.explicit_scope {
            println!("Selected modules will be removed:");
            for n in cli::scope(&o, true) {
                println!("Base module: {n}");
            }
        } else {
            println!("The native installation will be removed.");
        }
        for c in transaction::selections(&root)? {
            if !o.explicit_scope || o.extras.contains(&c.name) {
                println!("Optional module: {}", c.name);
            }
        }
        return Ok(());
    }
    if o.action != "apply" && !root.exists() {
        return Err("No installed native build".into());
    }
    ensure_dir(&root, true)?;
    let _lock = io::lock(&root.join("update.lock"))?;
    if read_text(&root.join("removing"))?.is_some() {
        if !matches!(o.action.as_str(), "remove" | "recover") {
            return Err("Finish the pending removal with --recover.".into());
        }
        let active =
            transaction::selected(&current)?.ok_or("The bundle selected for removal is missing")?;
        return transaction::finish_removal(&root, &o, &active);
    }
    if o.action == "rollback" {
        return transaction::rollback(&root, &o);
    }
    if let Some(text) = read_text(&root.join("pending"))? {
        if o.action == "remove" {
            if o.explicit_scope {
                return Err(
                    "Recover the pending installation before requesting partial removal.".into(),
                );
            }
            let p = transaction::change(&text)?;
            if let Some(active) = transaction::selected(&current)? {
                if active.id != p.release.id && active.id != p.previous {
                    return Err("Unexpected selection during interrupted install".into());
                }
                transaction::prepare_pending_removal(&root, &p, &o, &active)?;
                transaction::begin_removal(&root, &active, p.legacy, &o)?;
                transaction::finish_removal(&root, &o, &active)?;
            }
            remove_file(&root.join("pending"))?;
            return sync_dir(&root);
        }
        if !matches!(o.action.as_str(), "apply" | "recover") {
            return Err("Complete the pending update with --recover first".into());
        }
        // A native RC2 updater can have prepared this release with its older package list.
        let pending = transaction::change(&text)?;
        if o.action == "apply" && pending.stage == pending.release.id {
            bundle::prerequisites(true, o.packages)?;
        }
        return transaction::resume(&root, &o);
    }
    let active = transaction::selected(&current)?;
    if matches!(o.action.as_str(), "remove" | "recover") {
        let a = active.as_ref().ok_or("No installed native build")?;
        if o.action == "remove" {
            transaction::begin_removal(&root, a, legacy, &o)?;
            return transaction::finish_removal(&root, &o, a);
        }
        return transaction::deploy(&current, &o, "recover", legacy);
    }
    let sources = root.join("sources");
    ensure_dir(&sources, true)?;
    if o.action == "apply" {
        cli::prepare(&mut o, legacy, installed)?;
    }
    if installed && !o.panel.is_empty() && o.base.is_empty() {
        return Err(
            "This installation already selected its panel. Omit --panel when updating it.".into(),
        );
    }
    let channel = if !o.channel.is_empty() {
        o.channel.clone()
    } else {
        active
            .as_ref()
            .map_or("development", |s| s.channel.as_str())
            .into()
    };
    if channel == "stable" && !o.r#ref.is_empty() {
        return Err("A stable installation must use the stable tag".into());
    }
    let rev = if o.action == "repair" {
        let a = active.as_ref().ok_or("No selected component")?;
        let name = match o.kind.as_str() {
            "desktop" => "pcmanfm-qt",
            "input" => "lxqt-config-input",
            _ => "lxqt-panel",
        };
        let expected = current.join("bin").join(name);
        // A broken/missing selected binary must still be repairable; compare its directory if it is absent.
        if o.current != expected
            && !(o.current.exists()
                && expected.exists()
                && o.current.canonicalize()? == expected.canonicalize()?)
        {
            return Err("Component selection changed".into());
        }
        if !installed {
            return Err("Native install removed".into());
        }
        if !o.force
            && bundle::healthy(&o.current)
            && (o.kind != "desktop"
                || ["doroshell-video-worker", "doroshell-display"]
                    .iter()
                    .all(|s| bundle::healthy(&current.join("bin").join(s))))
        {
            return Ok(());
        }
        let stamp = root.join(format!("repair-{}", a.id));
        if read_text(&stamp)?.is_some()
            && !o.force
            && fs::metadata(&stamp)?
                .modified()?
                .elapsed()
                .unwrap_or_default()
                < Duration::from_secs(86400)
        {
            return Err("Rebuild was attempted within the last day".into());
        }
        io::redirect_repair_log(&root.join("repair.log"))?;
        atomic_text(&stamp, "attempt\n")?;
        let _ = Command::new("notify-send")
            .args([
                "DoroShell",
                "Rebuilding desktop components for the next login.",
            ])
            .status();
        a.rev.clone()
    } else {
        bundle::prerequisites(true, o.packages)?;
        if o.action == "apply"
            && o.packages
            && !installed
            && !legacy
            && active.is_none()
            && env::var_os("HOME").as_deref() == Some(o.home.as_os_str())
        {
            if let Err(e) = gamer::offer(&o.home, os_release) {
                eprintln!("Skipped Gamer Essentials: {e}");
            }
        }
        let reference = if channel == "stable" {
            "refs/tags/stable"
        } else if !o.rc2_revision.is_empty() {
            &o.rc2_revision
        } else if !o.r#ref.is_empty() {
            &o.r#ref
        } else {
            "refs/heads/main"
        };
        let rev = bundle::fetch(&sources, reference)?;
        if !o.rc2_revision.is_empty() && rev != o.rc2_revision {
            return Err("The selected revision changed. Retry the update.".into());
        }
        if let Some(a) = active
            .as_ref()
            .filter(|a| a.rev == rev && a.channel == channel)
        {
            if o.extras.is_empty() && o.base.is_empty() {
                return transaction::deploy(
                    &current,
                    &o,
                    if installed { "refresh" } else { "apply" },
                    legacy,
                );
            }
            let p = Change {
                release: a.clone(),
                previous: a.id.clone(),
                stage: a.id.clone(),
                refresh: installed,
                legacy,
                panel: o.panel.clone(),
                extras: o.extras.clone(),
                base: o.base.clone(),
            };
            atomic_text(&root.join("pending"), &transaction::record(&p))?;
            return transaction::resume(&root, &o);
        }
        rev
    };
    let source = sources.join(&rev);
    bundle::verify_source(&source, &rev)?;
    let build = temp_dir(&root, "build-")?;
    bundle::build(&source, &build, channel == "stable")?;
    let id = build
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid build ID")?
        .to_owned();
    let release = Selection {
        rev,
        channel,
        id: id.clone(),
    };
    atomic_text(
        &build.join("activation/.doroshell-release"),
        &transaction::encode(&release),
    )?;
    if installed && !receipt.is_file() {
        return Err("Native install removed during build; leaving it unstaged".into());
    }
    let p = Change {
        release,
        previous: active.as_ref().map_or("none", |a| a.id.as_str()).into(),
        stage: id,
        refresh: installed && active.is_some(),
        legacy,
        panel: o.panel.clone(),
        extras: o.extras.clone(),
        base: o.base.clone(),
    };
    atomic_text(&root.join("pending"), &transaction::record(&p))?;
    transaction::resume(&root, &o)?;
    if o.action == "repair" {
        let _ = Command::new("notify-send")
            .args([
                "DoroShell",
                "Rebuilt desktop components are ready for your next login.",
            ])
            .status();
    }
    println!("DoroShell is staged for your next login.");
    Ok(())
}

fn main() -> ExitCode {
    let result = env::args_os()
        .map(|a| {
            a.into_string()
                .map_err(|_| "DoroShell requires UTF-8 paths for the home and installer arguments.")
        })
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
        .and_then(|a| cli::parse(&a))
        .and_then(|o| perform(o, Path::new("/etc/os-release")));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
