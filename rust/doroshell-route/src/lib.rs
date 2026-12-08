// SPDX-License-Identifier: GPL-2.0-or-later
use std::{
    path::Path,
    process::{Command, Stdio},
};

pub fn executable(path: &Path) -> bool {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    path.is_file()
        && CString::new(path.as_os_str().as_bytes())
            .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::X_OK) == 0 })
}

pub fn healthy(binary: &Path) -> bool {
    if !executable(binary) {
        return false;
    }
    // Bound the dependency check on the login path, including a stuck loader.
    let Ok(out) = Command::new("/usr/bin/timeout")
        .args(["--kill-after=1", "7", "/usr/bin/ldd", "-r"])
        .arg(binary)
        .env("LC_ALL", "C")
        .output()
    else {
        return false;
    };
    out.status.success()
        && [&out.stdout, &out.stderr].iter().all(|bytes| {
            let text = String::from_utf8_lossy(bytes);
            !text.contains("not found") && !text.contains("undefined symbol")
        })
}

pub fn request_repair(maintenance: &Path, kind: &str, binary: &Path, home: Option<&Path>) {
    // setsid forks once and exits; the long-lived panel does not inherit a repair child.
    let mut cmd = Command::new("/usr/bin/setsid");
    cmd.arg("--fork").arg("--").arg(maintenance);
    cmd.args(["repair", "--kind", kind, "--current"])
        .arg(binary);
    if let Some(h) = home {
        cmd.arg("--home").arg(h);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match cmd.status() {
        Ok(status) if status.success() => (),
        Ok(status) => eprintln!("Cannot detach component repair: {status}"),
        Err(error) => eprintln!("Cannot start component repair: {error}"),
    }
}

pub fn selection(args: Vec<String>, stock: &Path) -> Vec<String> {
    let target = Path::new(&args[0]);
    let kind = match target.file_name().and_then(|s| s.to_str()) {
        Some("lxqt-panel") => "panel",
        Some("lxqt-config-input") => "input",
        _ => return args,
    };
    if healthy(target) {
        return args;
    }
    if let Some(parent) = target.parent() {
        request_repair(&parent.join("doroshell-maintenance"), kind, target, None);
    }
    vec![stock
        .join(target.file_name().unwrap())
        .to_string_lossy()
        .into_owned()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, time::Duration};
    #[test]
    fn broken_component_requests_repair_and_discards_private_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("lxqt-panel");
        fs::write(&p, "unloadable").unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        let repair = tmp.path().join("doroshell-maintenance");
        fs::write(
            &repair,
            "#!/bin/sh\ncd \"$(dirname \"$0\")\" && printf '%s\\n' \"$@\" > args\n",
        )
        .unwrap();
        fs::set_permissions(&repair, fs::Permissions::from_mode(0o755)).unwrap();
        let path = p.to_str().unwrap();
        assert_eq!(
            selection(
                vec![path.into(), "--config".into(), "private".into()],
                Path::new("/stock")
            ),
            vec!["/stock/lxqt-panel"]
        );
        let want = format!("repair\n--kind\npanel\n--current\n{path}\n");
        for _ in 0..100 {
            if fs::read_to_string(tmp.path().join("args")).ok().as_ref() == Some(&want) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("missing repair request");
    }
}
