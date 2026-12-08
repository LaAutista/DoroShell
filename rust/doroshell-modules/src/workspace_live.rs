// SPDX-License-Identifier: GPL-2.0-or-later
//! When explicitly undoing, an already-running xfconfd would later flush its
//! stale workspace count back to disk. Address its unique bus name so losing
//! that daemon can never activate a new one.
use doroshell_setup::files::{uid, Result};
use std::{
    env,
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
    process::Command,
};
type Count = Option<(String, String)>;
const BUS: &str = "org.freedesktop.DBus";
const XFCONF: &str = "org.xfce.Xfconf";
const KEY: &str = "/general/workspace_count";

fn call(
    address: &str,
    dest: &str,
    path: &str,
    iface: &str,
    method: &str,
    args: &[&str],
) -> Result<String> {
    let output = Command::new("gdbus")
        .args([
            "call",
            "--address",
            address,
            "--timeout",
            "3",
            "--dest",
            dest,
            "--object-path",
            path,
            "--method",
            &format!("{iface}.{method}"),
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "Cannot query the current workspace session: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
struct Daemon {
    address: String,
    owner: String,
}
impl Daemon {
    fn existing(home: &Path) -> Result<Option<Self>> {
        if env::var_os("HOME").as_deref() != Some(home.as_os_str()) {
            return Ok(None);
        }
        let Ok(address) = env::var("DBUS_SESSION_BUS_ADDRESS") else {
            return Ok(None);
        };
        if !address.starts_with("unix:") || address.contains(';') {
            return Ok(None);
        }
        let dbus = |method: &str, name: &str| {
            call(&address, BUS, "/org/freedesktop/DBus", BUS, method, &[name])
        };
        // An absent bus or name is an offline undo. Neither query contacts xfconfd.
        match dbus("NameHasOwner", XFCONF) {
            Ok(v) if v == "(true,)" => (),
            Ok(v) if v == "(false,)" => return Ok(None),
            Err(e) if e.to_string().contains("Could not connect") => return Ok(None),
            Err(e) => return Err(e),
            Ok(_) => return Err("Unexpected D-Bus name owner response".into()),
        }
        let name = dbus("GetNameOwner", XFCONF)?;
        let owner = name
            .strip_prefix("('")
            .and_then(|v| v.strip_suffix("',)"))
            .filter(|v| {
                v.starts_with(':') && v[1..].bytes().all(|b| b.is_ascii_digit() || b == b'.')
            })
            .ok_or("Unexpected XFConf owner")?
            .to_owned();
        let raw = dbus("GetConnectionUnixProcessID", &owner)?;
        let pid: u32 = raw
            .strip_prefix("(uint32 ")
            .and_then(|v| v.strip_suffix(",)"))
            .ok_or("Unexpected XFConf process")?
            .parse()?;
        let proc = Path::new("/proc").join(pid.to_string());
        if fs::metadata(&proc)?.uid() != uid() {
            return Ok(None);
        }
        let environ = fs::read(proc.join("environ"))?;
        let field = |name: &[u8]| {
            environ
                .split(|b| *b == 0)
                .find_map(|v| v.strip_prefix(name))
        };
        if field(b"HOME=") != Some(home.as_os_str().as_bytes()) {
            return Ok(None);
        }
        if let Some(config) = field(b"XDG_CONFIG_HOME=") {
            if !config.is_empty() && Path::new(OsStr::from_bytes(config)) != home.join(".config") {
                return Ok(None);
            }
        }
        Ok(Some(Daemon { address, owner }))
    }
    fn method(&self, name: &str, extra: &[&str]) -> Result<String> {
        let mut args = vec!["xfwm4", KEY];
        args.extend_from_slice(extra);
        call(
            &self.address,
            &self.owner,
            "/org/xfce/Xfconf",
            XFCONF,
            name,
            &args,
        )
    }
    fn count(&self) -> Result<Count> {
        match self.method("PropertyExists", &[])?.as_str() {
            "(false,)" => return Ok(None),
            "(true,)" => (),
            _ => return Err("Unexpected XFConf property response".into()),
        }
        let reply = self.method("GetProperty", &[])?;
        let raw = reply
            .strip_prefix("(<")
            .and_then(|v| v.strip_suffix(">,)"))
            .ok_or("Unsupported XFConf workspace count")?;
        let (ty, n) = if let Some(v) = raw.strip_prefix("uint32 ") {
            ("uint", v)
        } else {
            ("int", raw.strip_prefix("int32 ").unwrap_or(raw))
        };
        Ok(Some((ty.into(), n.parse::<u32>()?.to_string())))
    }
}

pub fn restore(home: &Path, from: &Count, to: &Count, already_restored: bool) -> Result<()> {
    let canonical = |c: &Count| -> Result<Count> {
        c.as_ref()
            .map(|(ty, n)| Ok((ty.clone(), n.parse::<u32>()?.to_string())))
            .transpose()
    };
    let from = canonical(from)?;
    let to = canonical(to)?;
    if from == to {
        return Ok(());
    }
    let Some(daemon) = Daemon::existing(home)? else {
        return Ok(());
    };
    let live = daemon.count()?;
    if live == to {
        return Ok(());
    }
    if live != from {
        // A reset can expose a distribution default even when the user's file
        // has no value. After that checkpoint there is no owned override to clear.
        if to.is_none() && already_restored {
            return Ok(());
        }
        return Err("The live workspace count changed since installation; restore refused".into());
    }
    if let Some((ty, n)) = &to {
        let ty = match ty.as_str() {
            "int" => "int32",
            "uint" => "uint32",
            _ => return Err("Unsupported saved workspace count type".into()),
        };
        let number = n.parse::<u32>()?;
        daemon.method("SetProperty", &[&format!("<{ty} {number}>")])?;
        if daemon.count()? != to {
            return Err("Xfwm4 did not restore the saved workspace count".into());
        }
    } else {
        daemon.method("ResetProperty", &["false"])?;
    }
    Ok(())
}

pub fn holds(home: &Path, count: &Count) -> Result<bool> {
    match Daemon::existing(home)? {
        Some(daemon) => Ok(daemon.count()? == *count),
        None => Ok(false),
    }
}
