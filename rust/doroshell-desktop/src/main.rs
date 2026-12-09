// SPDX-License-Identifier: GPL-2.0-or-later
//! doroshell-desktop [--dolphin-service] SHA256 SHA256 SHA256
//! The digests are those of pcmanfm-qt, doroshell-video-worker and doroshell-display beside this
//! program. If any is missing, changed or cannot load, the distribution desktop runs instead.
use sha2::{Digest, Sha256};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const COMPONENTS: [&str; 3] = ["pcmanfm-qt", "doroshell-video-worker", "doroshell-display"];

fn healthy(path: &Path, expected: &str) -> bool {
    let executable = path.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
    let Ok(bytes) = std::fs::read(path) else { return false };
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if !executable || digest != expected {
        return false;
    }
    // A library update can leave the private build unloadable; ask the loader before trusting it.
    let Ok(mut loader) = Command::new("/usr/bin/ldd").arg("-r").arg(path).env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return false };
    let mut pipe = loader.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = std::io::Read::read_to_string(&mut pipe, &mut out);
        out
    });
    let limit = Instant::now() + Duration::from_secs(5);
    let status = loop {
        match loader.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = loader.kill();
                let _ = loader.wait();
                return false;
            }
        }
    };
    let output = reader.join().unwrap_or_default();
    status.success() && !output.contains("not found") && !output.contains("undefined symbol")
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let hook = args.iter().position(|arg| arg == "--dolphin-service").map(|at| args.remove(at)).is_some();
    let digest = |text: &String| text.len() == 64 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if args.len() != 3 || !args.iter().all(digest) {
        eprintln!("Expected the three configured desktop build digests.");
        std::process::exit(2);
    }
    let base = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)).unwrap_or_default();
    let available = COMPONENTS.iter().zip(&args).all(|(name, hash)| healthy(&base.join(name), hash));
    if hook && Command::new("/usr/bin/xdg-mime").args(["query", "default", "inode/directory"])
        .output().is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"org.kde.dolphin.desktop")
    {
        let _ = Command::new("/usr/bin/systemctl").args(["--user", "start", "plasma-dolphin.service"]).status();
    }
    if available && Command::new(base.join(COMPONENTS[0])).args(["--desktop", "--profile=lxqt"]).status().is_ok_and(|status| status.success()) {
        return;
    }
    eprintln!("Loading the distribution desktop after a native component failed its check or exited with an error.");
    if !available {
        let _ = Command::new(base.join("doroshell-maintenance")).args(["repair", "--kind", "desktop", "--current"]).arg(base.join(COMPONENTS[0])).stdin(Stdio::null()).process_group(0).spawn();
    }
    let error = Command::new("/usr/bin/pcmanfm-qt").args(["--desktop", "--profile=lxqt"]).exec();
    eprintln!("pcmanfm-qt: {error}");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_an_unchanged_loadable_executable_is_healthy() {
        let copy = std::env::temp_dir().join(format!("doroshell-desktop-test-{}", std::process::id()));
        let bytes = std::fs::read("/usr/bin/true").unwrap();
        std::fs::write(&copy, &bytes).unwrap();
        let digest: String = <sha2::Sha256 as sha2::Digest>::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        assert!(!super::healthy(&copy, &digest), "not executable yet");
        std::fs::set_permissions(&copy, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        assert!(super::healthy(&copy, &digest));
        assert!(!super::healthy(&copy, &"0".repeat(64)), "digest mismatch");
        std::fs::remove_file(&copy).unwrap();
        assert!(!super::healthy(&copy, &digest), "missing");
    }
}
