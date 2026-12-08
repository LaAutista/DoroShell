// SPDX-License-Identifier: GPL-2.0-or-later
use super::Result;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn uid() -> u32 {
    unsafe { libc::getuid() }
}

pub(crate) fn ensure_dir(path: &Path, create: bool) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && create => {
            ensure_dir(path.parent().ok_or("Invalid directory")?, true)?;
            match DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
            fs::symlink_metadata(path)?
        }
        other => other?,
    };
    if !metadata.is_dir() || metadata.uid() != uid() {
        return Err(format!("Expected a user-owned directory: {}", path.display()).into());
    }
    Ok(())
}

pub(crate) fn read_text(path: &Path) -> Result<Option<String>> {
    let mut opts = OpenOptions::new();
    opts.read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = match opts.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    if !m.is_file() || m.uid() != uid() || m.len() > 1_048_576 {
        return Err(format!("Unexpected state file {}", path.display()).into());
    }
    let mut data = String::new();
    file.take(1_048_577).read_to_string(&mut data)?;
    if data.len() > 1_048_576 {
        return Err("State file too large".into());
    }
    Ok(Some(data))
}

fn suffix() -> Result<String> {
    let alphabet = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut bytes = [0; 6];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes
        .iter()
        .map(|b| alphabet[*b as usize % alphabet.len()] as char)
        .collect())
}

pub(crate) fn temp_dir(parent: &Path, prefix: &str) -> Result<PathBuf> {
    loop {
        let path = parent.join(format!("{prefix}{}", suffix()?));
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

pub(crate) fn sync_dir(path: &Path) -> Result<()> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?
        .sync_all()?;
    Ok(())
}

pub(crate) fn atomic_text(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().ok_or("Missing journal parent")?;
    loop {
        let tmp = dir.join(format!(".write-{}", suffix()?));
        let mut f = match OpenOptions::new()
            .mode(0o600)
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        };
        let result = (|| -> Result<()> {
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, path)?;
            sync_dir(dir)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        return result;
    }
}

pub(crate) fn remove_file(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn lock(path: &Path) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.uid() != uid() || m.nlink() != 1 {
        return Err("Unsafe update lock".into());
    }
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("Another update is active".into());
    }
    Ok(f)
}

pub(crate) fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.env("GIT_TERMINAL_PROMPT", "0").status()?;
    if !status.success() {
        return Err(format!("{} failed ({status})", cmd.get_program().to_string_lossy()).into());
    }
    Ok(())
}

pub(crate) fn capture(cmd: &mut Command) -> Result<(std::process::ExitStatus, String)> {
    let mut child = cmd
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("piped stdout")
        .take(1_048_577)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > 1_048_576 {
        let _ = child.kill();
        let _ = child.wait();
        read?;
        return Err(format!(
            "Excessive output from {}",
            cmd.get_program().to_string_lossy()
        )
        .into());
    }
    Ok((child.wait()?, String::from_utf8_lossy(&bytes).into_owned()))
}

pub(crate) fn redirect_repair_log(path: &Path) -> Result<()> {
    let log = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let m = log.metadata()?;
    if !m.is_file() || m.uid() != uid() || m.nlink() != 1 {
        return Err("Unsafe repair log".into());
    }
    log.set_len(0)?;
    for stream in [libc::STDERR_FILENO, libc::STDOUT_FILENO] {
        if unsafe { libc::dup2(log.as_raw_fd(), stream) } < 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    unsafe {
        libc::nice(10);
    }
    Ok(())
}
