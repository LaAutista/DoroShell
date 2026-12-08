// SPDX-License-Identifier: GPL-2.0-or-later
//! The session helper binary against private Xvfb servers and temporary homes. Xvfb has no
//! identified (udev) devices, so this covers the transport, the watcher lifecycle and persistence;
//! applying to devices is covered with in-memory devices in tests/preferences.rs.
use doroshell_input::preferences::*;
use doroshell_input::xinput::XInput;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Child(std::process::Child);
impl Drop for Child {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Child {
    fn exit_code_within(&mut self, limit: Duration) -> Option<i32> {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.code();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// A private server on a display number it picks itself.
fn xvfb(program: &str) -> (Child, String) {
    let mut server = Command::new(program).args(["-displayfd", "1", "-screen", "0", "800x600x24", "-nolisten", "tcp", "-noreset"]).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(server.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let display: u32 = line.trim().parse().expect("private Xvfb did not provide a display number");
    (Child(server), format!(":{display}"))
}

const BINARY: &str = env!("CARGO_BIN_EXE_doroshell-input-preferences");
fn helper(home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(BINARY);
    command.args(args).env("HOME", home).stdout(Stdio::null());
    command
}
fn watching(prefs: &Preferences) -> bool {
    matches!(Lock::new(&prefs.watch_lock().unwrap(), false), Err(Error::Busy))
}
fn set_global(home: &Path, prefs: &Preferences, state: &str) {
    // The watcher may hold the preferences lock for an instant; the dialogs retry the same way.
    assert!(until(Duration::from_secs(3), || helper(home, &["--global-set", state, &prefs.read().unwrap().revision()]).status().unwrap().success()), "--global-set {state} failed");
}

#[test]
fn watcher_lifecycle_and_persistence_on_private_servers() {
    let program = std::env::var("DOROSHELL_TEST_XVFB").ok().or_else(|| std::env::split_paths(&std::env::var_os("PATH")?).map(|dir| dir.join("Xvfb")).find(|p| p.is_file()).map(|p| p.display().to_string()));
    let Some(program) = program else {
        eprintln!("skipped: no Xvfb (set DOROSHELL_TEST_XVFB)");
        return;
    };
    let (server, display) = xvfb(&program);
    // This file has a single test, so nothing else reads the environment concurrently.
    std::env::set_var("DISPLAY", &display);
    std::env::set_var("XDG_SESSION_TYPE", "x11");
    std::env::remove_var("XAUTHORITY");
    let autostart = ".config/autostart/doroshell-input.desktop";

    {
        let mut backend = XInput::new().unwrap();
        assert!(backend.devices().unwrap().is_empty(), "unexpected identified udev devices on the private Xvfb");
        let token = backend.token().unwrap();
        assert!(token.len() == 32 && token == backend.token().unwrap() && token == XInput::new().unwrap().token().unwrap(), "session token changed");
        // Verify the marker request and its readback on an Xvfb-only pointer.
        use x11rb::protocol::xinput::{ConnectionExt, DeviceType};
        let (connection, _) = x11rb::connect(None).unwrap();
        let infos = connection.xinput_xi_query_device(0u16).unwrap().reply().unwrap().infos;
        let pointer = infos.iter().find(|info| info.type_ == DeviceType::SLAVE_POINTER).expect("no Xvfb pointer available for the marker check");
        backend.mark(&Device { id: pointer.deviceid, ..Default::default() }, &"a".repeat(32)).unwrap();
        let atom = x11rb::protocol::xproto::ConnectionExt::intern_atom(&connection, true, MARKER_PROP.as_bytes()).unwrap().reply().unwrap().atom;
        let stored = connection.xinput_xi_get_property(pointer.deviceid, false, atom, 0u32, 0, 64).unwrap().reply().unwrap();
        assert_eq!(stored.items.as_data8().unwrap(), "a".repeat(32).as_bytes(), "marker not stored on the device");
    }

    // First login seeds the default and watches; opting out ends the watcher and removes the autostart entry.
    let home = tempfile::tempdir().unwrap();
    let prefs = Preferences::new(&home.path().display().to_string(), BINARY).unwrap();
    let mut watcher = Child(helper(home.path(), &["--first-login"]).spawn().unwrap());
    assert!(until(Duration::from_secs(5), || prefs.read().unwrap().data["startup"] == "installed" && watching(&prefs)), "watcher did not claim its lock");
    assert!(helper(home.path(), &["--login"]).status().unwrap().success(), "duplicate watcher failed");
    set_global(home.path(), &prefs, "off");
    assert_eq!(watcher.exit_code_within(Duration::from_millis(7500)), Some(0), "watcher did not exit after opt-out");
    assert!(!Preferences::needed(&prefs.read().unwrap().data), "first-login state failed to restore");
    assert!(!home.path().join(autostart).exists(), "unmanaged watcher left autostart installed");

    // Removing the dialog undoes an untouched first-login default without an X connection.
    let fresh = tempfile::tempdir().unwrap();
    let defaults = Preferences::new(&fresh.path().display().to_string(), BINARY).unwrap();
    let mut fresh_watcher = Child(helper(fresh.path(), &["--first-login"]).spawn().unwrap());
    assert!(until(Duration::from_secs(5), || defaults.read().unwrap().data["startup"] == "installed"), "defaults did not initialize");
    assert!(helper(fresh.path(), &["--remove-first-login", "--offline"]).status().unwrap().success(), "could not undo seeded default");
    assert_eq!(fresh_watcher.exit_code_within(Duration::from_millis(7500)), Some(0));
    assert!(defaults.read().unwrap().raw.is_none() && !fresh.path().join(autostart).exists(), "removing defaults left a watcher or preferences");

    // A choice survives into a new session: saved under one X server, the helper started by the
    // autostart entry under the next server reads it and keeps managing.
    let kept = tempfile::tempdir().unwrap();
    let choice = Preferences::new(&kept.path().display().to_string(), BINARY).unwrap();
    set_global(kept.path(), &choice, "on");
    assert!(until(Duration::from_secs(5), || watching(&choice)), "saving did not start the watcher");
    let saved = choice.read().unwrap().raw.unwrap();
    assert_eq!(String::from_utf8_lossy(&saved), r#"{"all_mice":true,"receipts":{},"rules":{},"startup":"installed","version":1}"#);
    let entry = std::fs::read_to_string(kept.path().join(autostart)).unwrap();
    assert_eq!(entry, format!("[Desktop Entry]\nType=Application\nName=DoroShell input preferences\nExec=\"{BINARY}\" --login\nOnlyShowIn=LXQt;\n"));
    drop(server); // the session ends
    assert!(until(Duration::from_secs(8), || !watching(&choice)), "the watcher outlived its X server");
    let (_next_server, next_display) = xvfb(&program);
    let mut next = Child(helper(kept.path(), &["--login"]).env("DISPLAY", &next_display).spawn().unwrap());
    assert!(until(Duration::from_secs(5), || watching(&choice)), "the next session's helper is not managing");
    std::thread::sleep(Duration::from_millis(300));
    assert!(next.0.try_wait().unwrap().is_none(), "the helper stopped although a choice is saved");
    assert_eq!(choice.read().unwrap().raw.unwrap(), saved, "the saved choice changed across sessions");
    let status = helper(kept.path(), &["--global-status"]).env("DISPLAY", &next_display).stdout(Stdio::piped()).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&status.stdout), format!("{{\"enabled\":true,\"revision\":\"{}\"}}\n", digest(&saved)));
    std::env::set_var("DISPLAY", &next_display);
    set_global(kept.path(), &choice, "off");
    assert_eq!(next.exit_code_within(Duration::from_millis(7500)), Some(0), "watcher did not exit after opt-out");
}
