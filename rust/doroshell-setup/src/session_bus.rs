// SPDX-License-Identifier: GPL-2.0-or-later
//! Establish which HOME a session bus belongs to before starting a desktop
//! helper. Setting HOME for a child does not move it onto the target's bus.
use crate::files::Result;
use std::{env, fs, os::unix::ffi::OsStrExt, path::Path, process::Command};

pub fn call(method: &str, args: &[&str]) -> Result<String> {
    let output = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--timeout",
            "3",
            "--dest",
            "org.freedesktop.DBus",
            "--object-path",
            "/org/freedesktop/DBus",
            "--method",
        ])
        .arg(format!("org.freedesktop.DBus.{method}"))
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err("Cannot inspect the current session bus".into());
    }
    Ok(std::str::from_utf8(&output.stdout)?.trim().to_owned())
}
fn peer_pid(name: &str) -> Result<u32> {
    let text = call("GetConnectionUnixProcessID", &[name])?;
    Ok(text
        .strip_prefix("(uint32 ")
        .and_then(|s| s.strip_suffix(",)"))
        .ok_or("Invalid session bus peer process")?
        .parse()?)
}
pub fn peer_uses_home(home: &Path, name: &str) -> Result<bool> {
    if env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none_or(|a| a.is_empty()) {
        return Ok(false);
    }
    let pid = peer_pid(name)?;
    let data = fs::read(format!("/proc/{pid}/environ"))?;
    let value = |prefix: &[u8]| data.split(|b| *b == 0).find_map(|v| v.strip_prefix(prefix));
    Ok(value(b"HOME=") == Some(home.as_os_str().as_bytes())
        && value(b"XDG_CONFIG_HOME=")
            .is_none_or(|v| v.is_empty() || v == home.join(".config").as_os_str().as_bytes()))
}
pub fn isolate_if_foreign(cmd: &mut Command, home: &Path) {
    if !peer_uses_home(home, "org.freedesktop.DBus").unwrap_or(false) {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null");
        for k in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "SESSION_MANAGER",
            "DBUS_STARTER_ADDRESS",
            "DBUS_STARTER_BUS_TYPE",
        ] {
            cmd.env_remove(k);
        }
    }
}

const KEYS_BUS: &str = "org.lxqt.global_key_shortcuts";

/// lxqt-globalkeysd reads its file only when it starts and writes its own copy over the file on
/// its next change, so a daemon running for this home is stopped while the file changes and
/// started again to read it. It does not save on exit.
pub fn with_shortcut_daemon_stopped<T>(
    file: &Path,
    change: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let ours = file.ends_with(".config/lxqt/globalkeyshortcuts.conf")
        && file
            .ancestors()
            .nth(3)
            .is_some_and(|home| peer_uses_home(home, KEYS_BUS).unwrap_or(false));
    if !ours {
        return change();
    }
    let pid = peer_pid(KEYS_BUS)?;
    // A daemon started outside the session's module list is started again as it was.
    let environ = fs::read(format!("/proc/{pid}/environ"))?;
    let exe = fs::read_link(format!("/proc/{pid}/exe"))?;
    let pause = || std::thread::sleep(std::time::Duration::from_millis(100));
    let stopped = || {
        (0..30).any(|_| {
            let gone = unsafe { libc::kill(pid as i32, 0) } == -1;
            if !gone {
                pause();
            }
            gone
        })
    };
    session_module("stopModule");
    if !stopped() {
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        if !stopped() {
            return Err("The LXQt shortcut daemon did not stop".into());
        }
    }
    let result = change();
    session_module("startModule");
    let running = || {
        pause();
        call("NameHasOwner", &[KEYS_BUS]).is_ok_and(|s| s == "(true,)")
    };
    if !(0..20).any(|_| running()) {
        use std::os::unix::process::CommandExt;
        let mut cmd = Command::new(exe);
        cmd.env_clear();
        for entry in environ.split(|b| *b == 0) {
            if let Some(eq) = entry.iter().position(|b| *b == b'=') {
                let text = |b: &[u8]| std::ffi::OsStr::from_bytes(b).to_owned();
                cmd.env(text(&entry[..eq]), text(&entry[eq + 1..]));
            }
        }
        let started = cmd
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn();
        if started.is_err() || !(0..30).any(|_| running()) {
            eprintln!("Start lxqt-globalkeysd again to use the new shortcuts.");
        }
    }
    result
}
fn session_module(method: &str) {
    let _ = Command::new("gdbus")
        .args([
            "call",
            "--session",
            "--timeout",
            "3",
            "--dest",
            "org.lxqt.session",
        ])
        .args(["--object-path", "/LXQtSession", "--method"])
        .arg(format!("org.lxqt.session.{method}"))
        .arg("lxqt-globalkeyshortcuts.desktop")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// D-Bus addresses may contain alternate transports and percent-encoded
/// names. Only classify an address as offline if every transport is a Unix
/// socket that the kernel reports absent or closed.
pub(crate) fn definitely_offline() -> bool {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr, UnixStream},
        },
    };
    fn unescape(name: &str) -> Option<Vec<u8>> {
        let mut input = name.bytes();
        let mut out = vec![];
        while let Some(b) = input.next() {
            if b != b'%' {
                out.push(b);
            } else {
                let a = (input.next()? as char).to_digit(16)?;
                let b = (input.next()? as char).to_digit(16)?;
                out.push((a * 16 + b) as u8);
            }
        }
        Some(out)
    }
    let Some(address) = env::var_os("DBUS_SESSION_BUS_ADDRESS") else {
        return true;
    };
    let Some(address) = address.to_str() else {
        return false;
    };
    address.split(';').all(|part| {
        let Some(params) = part.strip_prefix("unix:") else {
            return false;
        };
        let Some(socket) = params.split(',').find_map(|param| {
            let (kind, name) = param.split_once('=')?;
            let bytes = unescape(name)?;
            match kind {
                "path" => SocketAddr::from_pathname(std::ffi::OsStr::from_bytes(&bytes)).ok(),
                "abstract" => SocketAddr::from_abstract_name(&bytes).ok(),
                _ => None,
            }
        }) else {
            return false;
        };
        matches!(
            UnixStream::connect_addr(&socket)
                .err()
                .and_then(|e| e.raw_os_error()),
            Some(libc::ENOENT | libc::ECONNREFUSED | libc::ENOTSOCK | libc::ENOTDIR)
        )
    })
}
