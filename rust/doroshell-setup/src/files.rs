// SPDX-License-Identifier: GPL-2.0-or-later
//! The same byte-and-mode snapshots used by the native RC2 receipts.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn uid() -> u32 {
    unsafe { libc::getuid() }
}

pub fn home_ok(home: &Path) -> Result<()> {
    if !home.is_absolute()
        || fs::canonicalize(home)?.as_os_str() != home.as_os_str()
        || !home.is_dir()
        || fs::metadata(home)?.uid() != uid()
    {
        return Err("Choose an existing canonical user-owned home directory".into());
    }
    Ok(())
}

pub fn path(home: &Path, rel: &str) -> Result<PathBuf> {
    let mut out = home.to_owned();
    for part in rel.split('/') {
        if matches!(part, "" | "." | "..") {
            return Err("Invalid relative path".into());
        }
        out.push(part);
        match fs::symlink_metadata(&out) {
            Ok(m) if m.is_symlink() => {
                return Err(format!("Refusing symbolic link: {}", out.display()).into())
            }
            Ok(_) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(out)
}
pub fn absent() -> Value {
    json!({"exists": false})
}
pub fn present(data: &[u8], mode: u32) -> Value {
    json!({"exists":true,"mode":mode,"data":STANDARD.encode(data)})
}
pub fn bytes(state: &Value) -> Result<Vec<u8>> {
    if state == &absent() {
        return Ok(vec![]);
    }
    Ok(STANDARD.decode(state["data"].as_str().ok_or("Missing backup data")?)?)
}
pub fn validate(state: &Value) -> Result<()> {
    if state == &absent() {
        return Ok(());
    }
    if state.as_object().map(|x| x.len()) != Some(3)
        || state["exists"] != true
        || !matches!(state["mode"].as_u64(), Some(0..=0o777))
    {
        return Err("Invalid backup state".into());
    }
    bytes(state)?;
    Ok(())
}
pub fn read(name: &Path) -> Result<Value> {
    read_limit(name, 1024 * 1024)
}
pub fn read_limit(name: &Path, max: u64) -> Result<Value> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(name)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(absent()),
        Err(e) => return Err(format!("Cannot read {}: {e}", name.display()).into()),
    };
    let m = file.metadata()?;
    if !m.is_file() || m.uid() != uid() || m.mode() & 0o7000 != 0 || m.len() > max {
        return Err(format!("Unsupported existing file: {}", name.display()).into());
    }
    let mut data = Vec::new();
    file.take(max + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max {
        return Err("File exceeded size limit while reading".into());
    }
    Ok(present(&data, m.mode() & 0o777))
}
pub fn sync_parent(name: &Path) -> Result<()> {
    File::open(name.parent().ok_or("Missing parent directory")?)?.sync_all()?;
    Ok(())
}
fn stage_file(name: &Path, data: &[u8], mode: u32) -> Result<NamedTempFile> {
    if mode > 0o777 {
        return Err("Invalid file mode".into());
    }
    let parent = name.parent().ok_or("Missing parent directory")?;
    fs::create_dir_all(parent)?;
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(data)?;
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}
use crate::session_bus::with_shortcut_daemon_stopped as reloading;
pub fn atomic(name: &Path, data: &[u8], mode: u32) -> Result<()> {
    let tmp = stage_file(name, data, mode)?;
    reloading(name, || Ok(tmp.persist(name)?))?;
    sync_parent(name)
}
pub(crate) fn create_new(name: &Path, state: &Value) -> Result<()> {
    let mode = state["mode"].as_u64().ok_or("Missing launcher mode")? as u32;
    let tmp = stage_file(name, &bytes(state)?, mode)?;
    reloading(name, || Ok(tmp.persist_noclobber(name)?))?;
    sync_parent(name)
}
pub fn write(name: &Path, state: &Value) -> Result<()> {
    validate(state)?;
    if state == &absent() {
        return match reloading(name, || Ok(fs::remove_file(name)?)) {
            Ok(()) => sync_parent(name),
            Err(e)
                if e.downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
            {
                Ok(())
            }
            Err(e) => Err(e),
        };
    }
    atomic(name, &bytes(state)?, state["mode"].as_u64().unwrap() as u32)
}
pub fn native_route(file: &Path, args: &[String]) -> Result<Vec<u8>> {
    if fs::metadata(file)?.len() > 512 * 1024 {
        return Err("Native route loader exceeds 512 KiB".into());
    }
    let mut data = fs::read(file)?;
    let payload = serde_json::to_vec(args)?;
    if !data.starts_with(b"\x7fELF") || data.len() > 512 * 1024 || payload.len() > 65536 {
        return Err("Invalid native route payload".into());
    }
    data.extend(&payload);
    data.extend(format!("{:08x}", payload.len()).bytes());
    Ok(data)
}
pub fn desktop_quote(token: &str) -> Result<String> {
    if token.bytes().any(|c| c < 32 || c == 127) {
        return Err("Unsupported control character in desktop path".into());
    }
    let mut out = String::from("\"");
    for c in token.chars() {
        match c {
            '%' => out.push_str("%%"),
            '\\' => out.push_str("\\\\\\\\"),
            '"' | '$' | '\x60' => {
                out.push_str("\\\\");
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out.push('"');
    Ok(out)
}

/// Quote the executable in a freedesktop Exec line. GIO checks the first
/// token for existence before expanding %% there. Giving the program to
/// nice as an argument preserves literal percent signs and process priority.
pub fn desktop_program(exe: &str) -> Result<String> {
    let quoted = desktop_quote(exe)?;
    Ok(if exe.contains('%') {
        format!("/usr/bin/nice -n 0 -- {quoted}")
    } else {
        quoted
    })
}

/// Retained flock files match the panel/modules/migration lock protocol.
pub struct Lock(File);
impl Lock {
    pub fn acquire(name: &Path) -> Result<Self> {
        fs::create_dir_all(name.parent().ok_or("Missing lock directory")?)?;
        let f = OpenOptions::new()
            .create(true)
            .write(true)
            .read(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600)
            .open(name)?;
        let m = f.metadata()?;
        if !m.is_file() || m.uid() != uid() {
            return Err("Unsafe installer lock".into());
        }
        f.try_lock().map_err(|e| {
            format!(
                "Another installer operation is active for {}: {e}",
                name.display()
            )
        })?;
        Ok(Self(f))
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Core and setup also interoperate with RC2's create-exclusive QLockFile.
pub struct QtLock {
    file: File,
    name: PathBuf,
}
impl QtLock {
    pub fn acquire(name: &Path) -> Result<Self> {
        fs::create_dir_all(name.parent().ok_or("Missing lock directory")?)?;
        for _ in 0..3 {
            match OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .mode(0o600)
                .open(name)
            {
                Ok(mut file) => {
                    file.try_lock()?;
                    let this = Self {
                        file: file.try_clone()?,
                        name: name.to_owned(),
                    };
                    let exe = std::env::current_exe()?;
                    writeln!(
                        file,
                        "{}\n{}\n{}\n{}\n{}",
                        std::process::id(),
                        exe.file_name()
                            .and_then(|x| x.to_str())
                            .unwrap_or("doroshell"),
                        host().trim(),
                        machine().trim(),
                        boot().trim()
                    )?;
                    file.sync_all()?;
                    return Ok(this);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let mut f = OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                        .open(name)?;
                    let meta = f.metadata()?;
                    if !meta.is_file() || meta.uid() != uid() || meta.len() > 1024 {
                        return Err("Unsafe transaction lock".into());
                    }
                    f.try_lock()
                        .map_err(|_| "Another native transaction is active")?;
                    let mut s = String::new();
                    f.read_to_string(&mut s)?;
                    let lines: Vec<_> = s.lines().collect();
                    let pid: i32 = lines
                        .first()
                        .and_then(|x| x.parse().ok())
                        .filter(|p| *p > 0)
                        .ok_or("Unrecognized native lock")?;
                    let local = lines.get(2) == Some(&host().trim())
                        && lines
                            .get(3)
                            .is_none_or(|m| m.is_empty() || *m == machine().trim());
                    let stale_boot = lines
                        .get(4)
                        .is_some_and(|b| !b.is_empty() && *b != boot().trim());
                    let gone = unsafe { libc::kill(pid, 0) } == -1
                        && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
                    if !local || (!stale_boot && !gone) {
                        return Err("Another native transaction is active".into());
                    }
                    let named = fs::symlink_metadata(name)?;
                    if (named.dev(), named.ino()) == (meta.dev(), meta.ino()) {
                        fs::remove_file(name)?;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err("Another native transaction is active".into())
    }
}
fn host() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default()
}
fn machine() -> String {
    fs::read_to_string("/etc/machine-id").unwrap_or_default()
}
fn boot() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default()
}
impl Drop for QtLock {
    fn drop(&mut self) {
        if let (Ok(cur), Ok(held)) = (fs::symlink_metadata(&self.name), self.file.metadata()) {
            if (cur.dev(), cur.ino()) == (held.dev(), held.ino()) {
                let _ = fs::remove_file(&self.name);
            }
        }
    }
}
