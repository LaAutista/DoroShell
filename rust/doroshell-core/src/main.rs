// SPDX-License-Identifier: GPL-2.0-or-later
mod catalog;
mod record;
mod transaction;
use catalog::{valid_panel, NAMES};
use doroshell_setup::files::Result;
use std::{env, path::PathBuf, process::ExitCode};
fn main() -> ExitCode {
    let mut mode = None;
    let mut panel = None;
    let mut modules = vec![];
    let mut home = env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let args: Vec<_> = env::args().skip(1).collect();
    let mut iter = args.iter().peekable();
    while let Some(a) = iter.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("doroshell-core [--plan|--apply|--refresh|--remove|--recover|--packages] [--modules NAME ...] [--panel panelN] [--home PATH]");
                return ExitCode::SUCCESS;
            }
            "--home" => {
                if let Some(p) = iter.next() {
                    home = PathBuf::from(p)
                } else {
                    return ExitCode::from(2);
                }
            }
            "--panel" if panel.is_none() => {
                if let Some(p) = iter.next() {
                    panel = Some(p.as_str())
                } else {
                    return ExitCode::from(2);
                }
            }
            "--modules" => {
                let n = modules.len();
                while iter.peek().is_some_and(|s| !s.starts_with('-')) {
                    modules.push(iter.next().unwrap().to_string());
                }
                if n == modules.len() {
                    return ExitCode::from(2);
                }
            }
            "--plan" | "--apply" | "--refresh" | "--remove" | "--recover" | "--packages"
                if mode.is_none() =>
            {
                mode = Some(&a[2..])
            }
            _ => return ExitCode::from(2),
        }
    }
    let mode = mode.unwrap_or("plan");
    let go = || -> Result<()> {
        if panel.is_some_and(|p| !valid_panel(p) || !matches!(mode, "plan" | "apply" | "refresh")) {
            return Err(
                "--panel requires a panel name such as panel2 and --plan or --apply".into(),
            );
        }
        if !modules.is_empty() && !matches!(mode, "plan" | "apply" | "refresh" | "remove") {
            return Err("Select modules for plan, apply, refresh or removal".into());
        }
        for m in &modules {
            if !NAMES.contains(&m.as_str()) {
                return Err(format!("Unknown core module: {m}").into());
            }
        }
        let exe = env::current_exe()?;
        let core = transaction::Core {
            home: &home,
            bin: exe.parent().ok_or("Missing binary directory")?,
        };
        core.run(mode, panel.unwrap_or(""), &modules)
    };
    match go() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
