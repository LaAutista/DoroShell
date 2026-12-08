// SPDX-License-Identifier: GPL-2.0-or-later
//! doroshell-check [--json] [--home PATH] [--sysroot PATH] [--panel panelN]
//! Exit 0 ready, 1 blocked, 2 usage. Changes nothing.
mod check;
mod packages;

use std::{
    io::Read,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Run a tool with a deadline. None if it is not installed, crashed, or did not answer in time.
fn run(tool: &str, arguments: &[&str]) -> Option<(i32, String)> {
    let limit = Duration::from_secs(if tool == "pacman" { 10 } else { 3 });
    let mut child = Command::new(tool).args(arguments).env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    // Read on a thread and wait for it with the same deadline: a grandchild holding the pipe open
    // must not stall the check after the tool itself has exited. Output is capped at 1 MiB.
    let pipe = child.stdout.take()?;
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        pipe.take(1024 * 1024).read_to_end(&mut out).ok();
        let _ = send.send(out);
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait().ok()? {
            Some(status) => break status,
            None if Instant::now() > deadline => {
                child.kill().ok();
                child.wait().ok();
                return None;
            }
            None => thread::sleep(Duration::from_millis(5)),
        }
    };
    let out = receive.recv_timeout(deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(200))).ok()?;
    Some((status.code()?, String::from_utf8_lossy(&out).into_owned()))
}

fn usage(code: i32) -> ! {
    eprintln!("Usage: doroshell-check [--json] [--home PATH] [--sysroot PATH] [--panel panelN]\nChecks whether this computer can run DoroShell. Changes nothing.");
    std::process::exit(code)
}

fn main() {
    let (mut json, mut home, mut sysroot, mut panel) = (false, std::env::var("HOME").unwrap_or_default(), String::new(), String::new());
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (argument, None),
        };
        let mut value = || inline.clone().or_else(|| arguments.next()).unwrap_or_else(|| usage(2));
        match name.as_str() {
            "--json" if inline.is_none() => json = true,
            "--home" => home = value(),
            "--sysroot" => sysroot = value(),
            "--panel" => panel = value(),
            "--help" | "-h" => usage(0),
            _ => usage(2),
        }
    }
    let home = home.trim_end_matches('/').to_string();
    let report = check::inspect(&check::Machine { home, sysroot, panel, env: &|name| std::env::var(name).ok(), run: &run });
    print!("{}", if json { report.to_json() } else { report.to_text() });
    std::process::exit(if report.ok() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    #[test]
    fn run_reports_missing_tools_and_real_answers() {
        assert_eq!(super::run("doroshell-no-such-tool", &[]), None);
        assert_eq!(super::run("printf", &["hello"]), Some((0, "hello".to_string())));
        assert_eq!(super::run("false", &[]).map(|r| r.0), Some(1));
        // The tool exits at once but a background child keeps its output pipe open for 20 s.
        let started = std::time::Instant::now();
        assert_eq!(super::run("sh", &["-c", "sleep 20 & echo early"]), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "the deadline covers reading output too");
    }
}
