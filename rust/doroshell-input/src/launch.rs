// SPDX-License-Identifier: GPL-2.0-or-later
//! Starts the DoroShell build of LXQt's Keyboard and Mouse dialog, or the stock one while ours is broken.
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Whether the dynamic loader can resolve every library and symbol of `target`.
fn healthy(target: &Path) -> bool {
    let Ok((mut reader, writer)) = std::io::pipe() else { return false };
    let Ok(error_writer) = writer.try_clone() else { return false };
    let spawned = Command::new("/usr/bin/ldd").arg("-r").arg(target).env("LC_ALL", "C").stdin(Stdio::null()).stdout(writer).stderr(error_writer).spawn();
    let Ok(mut loader) = spawned else { return false };
    let report = std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = reader.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let deadline = Instant::now() + Duration::from_secs(7);
    let status = loop {
        match loader.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = loader.kill();
                let _ = loader.wait();
                break None;
            }
        }
    };
    let report = report.join().unwrap_or_default();
    let executable = target.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    status.is_some_and(|s| s.success()) && executable && !report.contains("not found") && !report.contains("undefined symbol")
}

/// The program to run for `target`: itself, or the stock one from `stock_directory` after asking
/// doroshell-maintenance (next to the target) to repair a build an upgrade has broken.
pub fn select(target: &str, stock_directory: &str) -> String {
    let path = Path::new(target);
    let leaf = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if (leaf != "lxqt-panel" && leaf != "lxqt-config-input") || healthy(path) {
        return target.into();
    }
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.into());
    let maintenance = absolute.parent().unwrap_or(Path::new("/")).join("doroshell-maintenance");
    let kind = if leaf == "lxqt-panel" { "panel" } else { "input" };
    // Not waited for: the repair outlives this launcher.
    let _ = Command::new(maintenance).args(["repair", "--kind", kind, "--current"]).arg(&absolute).stdin(Stdio::null()).process_group(0).spawn();
    format!("{stock_directory}/{leaf}")
}

/// Runs the dialog from `bundle` and returns its exit code. The stock directory is injectable for tests.
pub fn launch(bundle: &str, arguments: &[String], stock_directory: &str) -> i32 {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let mut offscreen = false;
    if !set("DISPLAY") && !set("WAYLAND_DISPLAY") && !set("QT_QPA_PLATFORM") && !arguments.iter().any(|a| a == "-platform") {
        if arguments.len() == 1 && ["-h", "--help", "--help-all", "-v", "--version"].contains(&arguments[0].as_str()) {
            offscreen = true;
        } else {
            eprintln!("Open Keyboard and Mouse Settings from your graphical desktop session.");
            return 1;
        }
    }
    let target = format!("{bundle}/lxqt-config-input");
    let executable = select(&target, stock_directory);
    if executable != target {
        eprintln!("The DoroShell input dialog is unavailable. Opening LXQt Keyboard and Mouse Settings.");
    }
    let mut dialog = Command::new(&executable);
    dialog.args(arguments);
    if offscreen {
        dialog.env("QT_QPA_PLATFORM", "offscreen");
    }
    // Safety: setrlimit is async-signal-safe. A crashing dialog must not leave a core dump behind.
    unsafe {
        dialog.pre_exec(|| {
            libc::setrlimit(libc::RLIMIT_CORE, &libc::rlimit { rlim_cur: 0, rlim_max: 0 });
            Ok(())
        });
    }
    match dialog.status() {
        Err(error) => {
            eprintln!("Cannot start Keyboard and Mouse Settings: {error}");
            1
        }
        Ok(status) if status.signal().is_some() => {
            eprintln!("Keyboard and Mouse Settings exited unexpectedly. Check your graphical session and Qt platform plugin.");
            1
        }
        Ok(status) => status.code().unwrap_or(1),
    }
}
