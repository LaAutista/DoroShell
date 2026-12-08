// SPDX-License-Identifier: GPL-2.0-or-later
//! The dialog launcher against fixture programs. This binary copies itself to act as the private
//! dialog, the stock dialog and doroshell-maintenance, each recording the arguments it received.
use doroshell_input::launch::launch;
use std::path::Path;
use std::process::Command;

fn log(name: &str) -> String {
    format!("{}/{name}", std::env::var("DOROSHELL_LAUNCH_LOG").unwrap())
}
fn read_args(name: &str) -> Vec<String> {
    std::fs::read(log(name)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn main() {
    let invoked = std::env::args().next().unwrap();
    let invoked = Path::new(&invoked);
    let leaf = invoked.file_name().unwrap().to_str().unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if leaf == "lxqt-config-input" && std::env::var_os("DOROSHELL_TEST_QT_GUI").is_some() {
        std::process::abort(); // what Qt does when its platform plugin is unavailable
    }
    if leaf == "doroshell-maintenance" || leaf == "lxqt-config-input" {
        let name = if leaf == "doroshell-maintenance" { "repair" } else { invoked.parent().unwrap().file_name().unwrap().to_str().unwrap() };
        std::fs::write(log(name), serde_json::to_vec(&args).unwrap()).unwrap();
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let path = |name: &str| root.path().join(name).display().to_string();
    let (bin, stock) = (path("private"), path("stock"));
    for directory in [&bin, &stock, &path("logs")] {
        std::fs::create_dir(directory).unwrap();
    }
    let target = format!("{bin}/lxqt-config-input");
    let runner = format!("{bin}/doroshell-config-input");
    let this = std::env::current_exe().unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_doroshell-config-input"), &runner).unwrap();
    for copy in [&target, &format!("{stock}/lxqt-config-input"), &format!("{bin}/doroshell-maintenance")] {
        std::fs::copy(&this, copy).unwrap();
    }
    std::env::set_var("HOME", root.path());
    std::env::set_var("DOROSHELL_LAUNCH_LOG", path("logs"));
    for name in ["DISPLAY", "WAYLAND_DISPLAY", "QT_QPA_PLATFORM", "DOROSHELL_TEST_QT_GUI"] {
        std::env::remove_var(name);
    }
    let run = |args: &[&str]| Command::new(&runner).args(args).status().unwrap().code();

    assert_eq!(run(&[]), Some(1), "headless startup was not refused");
    assert!(!Path::new(&log("repair")).exists() && !Path::new(&log("private")).exists());
    assert_eq!(run(&["--version"]), Some(0), "--version must work without a display");
    assert_eq!(read_args("private"), ["--version"]);

    let requested = ["--demo", "path with spaces", "$(false)"];
    std::env::set_var("QT_QPA_PLATFORM", "offscreen");
    assert_eq!(run(&requested), Some(0));
    assert_eq!(read_args("private"), requested, "healthy private dialog lost arguments");

    std::env::set_var("DOROSHELL_TEST_QT_GUI", "yes");
    assert_eq!(run(&[]), Some(1), "a crashing dialog must be reported, not crash the launcher");
    assert!(!Path::new(&log("repair")).exists(), "a crash is not a reason to rebuild");
    std::env::remove_var("DOROSHELL_TEST_QT_GUI");

    // Reproduce an upgrade that removed a library the private dialog was linked against.
    let mut elf = std::fs::read(&target).unwrap();
    let soname = b"libc.so.6";
    let mut found = false;
    for start in 0..elf.len() - soname.len() {
        if &elf[start..start + soname.len()] == soname {
            elf[start + 3] = b'X';
            found = true;
        }
    }
    assert!(found, "soname not found in fixture");
    std::fs::write(&target, elf).unwrap();
    let requested: Vec<String> = requested.iter().map(|s| s.to_string()).collect();
    assert_eq!(launch(&bin, &requested, &stock), 0);
    assert_eq!(read_args("stock"), requested, "stock fallback did not receive the exact arguments");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while read_args("repair").is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(read_args("repair"), ["repair", "--kind", "input", "--current", &target], "wrong native repair target");
    println!("launch: ok");
}
