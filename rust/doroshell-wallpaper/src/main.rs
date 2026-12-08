// SPDX-License-Identifier: GPL-2.0-or-later
//! doroshell-wallpaper [gui|off|pause|resume|status]
//! The patched PCManFM desktop reads ~/.config/doroshell/wallpaper.json; this edits only its
//! enabled/paused switches and reports what the running video worker says about itself.
use serde_json::{json, Map, Value};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn status() -> String {
    let mut active = Vec::new();
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    if runtime.starts_with('/') {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&runtime).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
        entries.sort();
        for path in entries {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("");
            let Some(stem) = name.strip_suffix(".json").filter(|_| name.starts_with("doroshell-wallpaper-")) else { continue };
            let Ok(meta) = path.symlink_metadata() else { continue };
            // The worker rewrites its record every second; an old one is from a dead worker.
            let fresh = meta.modified().ok().and_then(|at| SystemTime::now().duration_since(at).ok()).is_some_and(|age| age <= Duration::from_secs(5));
            if !meta.is_file() || !fresh || meta.len() > 65536 {
                continue;
            }
            let Some(record) = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()) else { continue };
            let binary = record["binary"].as_str().and_then(|binary| std::fs::canonicalize(binary).ok());
            let running = record["pid"].as_i64().filter(|pid| *pid > 0).and_then(|pid| std::fs::canonicalize(format!("/proc/{pid}/exe")).ok());
            if binary.is_none() || binary != running || record["display"].as_str() != std::env::var("DISPLAY").ok().as_deref() {
                continue;
            }
            let mut activity = if record["playing"].as_bool() == Some(true) {
                "playing".to_string()
            } else {
                record["reasons"].as_array().map(|list| list.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default()
            };
            if let Some(error) = record["error"].as_str().filter(|error| !error.is_empty()) {
                activity += &format!(" — {error}");
            }
            active.push(format!("{stem}: {activity}"));
        }
    }
    if !active.is_empty() {
        return format!("Native wallpaper renderer active\n{}", active.join("\n"));
    }
    let state = PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/state");
    if state.join("doroshell/wallpaper.json").exists() || state.join("doroshell-native/desktop.json").exists() {
        return "Staged for next desktop startup. Current desktop animation is not active.".into();
    }
    "No staged wallpaper desktop or active renderer was found.".into()
}

/// The file's bytes, or None when absent. Anything but a small plain file of ours is refused.
fn read(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(format!("Cannot inspect {}", path.display())),
    };
    if !meta.is_file() || meta.uid() != unsafe { libc::getuid() } || meta.len() > 1024 * 1024 || meta.mode() & 0o7000 != 0 {
        return Err(format!("Unsupported existing file: {}", path.display()));
    }
    std::fs::read(path).map(Some).map_err(|_| format!("Cannot read {}", path.display()))
}

fn change(root: &Path, action: &str) -> Result<(), String> {
    let directory = root.join("doroshell");
    for part in [root.join("doroshell"), directory.join("wallpaper.json")] {
        if part.symlink_metadata().is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(format!("Refusing symbolic link: {}", part.display()));
        }
    }
    std::fs::create_dir_all(&directory).map_err(|_| "Cannot create the settings directory".to_string())?;
    let name = directory.join("wallpaper.json");
    let lock = std::fs::OpenOptions::new().write(true).create(true).mode(0o600).open(directory.join("wallpaper.json.lock")).map_err(|_| "Wallpaper settings are busy".to_string())?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err("Wallpaper settings are busy".into());
    }
    let current = read(&name)?;
    let mut values: Map<String, Value> = match &current {
        Some(bytes) => serde_json::from_slice::<Value>(bytes).ok().and_then(|doc| doc.as_object().cloned()).ok_or("Cannot read wallpaper settings")?,
        None => Map::new(),
    };
    let defaults = json!({"enabled": false, "file": "", "fit": "crop", "monitor": "all", "fps": 30, "muted": true, "volume": 100, "paused": false, "pause_fullscreen": true, "generation": 0});
    for (key, default) in defaults.as_object().unwrap() {
        match values.get(key) {
            None => drop(values.insert(key.clone(), default.clone())),
            Some(value) if std::mem::discriminant(value) != std::mem::discriminant(default) => return Err(format!("Invalid wallpaper setting: {key}")),
            Some(_) => {}
        }
    }
    if action == "off" {
        values.insert("enabled".into(), json!(false));
    } else {
        values.insert("paused".into(), json!(action == "pause"));
    }
    let media = Path::new(values["file"].as_str().unwrap_or(""));
    let valid = ["fit", "crop", "stretch"].contains(&values["fit"].as_str().unwrap_or(""))
        && [15, 30, 60].contains(&values["fps"].as_i64().unwrap_or(-1))
        && (0..=100).contains(&values["volume"].as_i64().unwrap_or(-1))
        && values["generation"].as_i64().unwrap_or(-1) >= 0
        && (values["enabled"] != json!(true) || (media.is_absolute() && media.is_file()));
    if !valid {
        return Err("Invalid wallpaper settings".into());
    }
    if read(&name)? != current {
        return Err("Wallpaper settings changed elsewhere".into());
    }
    let temporary = directory.join(format!(".doroshell-{}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temporary)?;
        file.write_all(format!("{:#}\n", Value::Object(values)).as_bytes())?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.sync_all()?;
        std::fs::rename(&temporary, &name)?;
        std::fs::File::open(&directory)?.sync_all()
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(|_| format!("Could not atomically write {}", name.display()))
}

fn config_root() -> Result<PathBuf, String> {
    let absolute = |name| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    let root = absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config"))).ok_or("Invalid config directory")?;
    // A path with ".." or doubled separators is not one a normal session would hand us.
    if root.components().collect::<PathBuf>() != root || root.components().any(|part| part == std::path::Component::ParentDir) {
        return Err("Invalid config directory".into());
    }
    Ok(root)
}

fn run(args: &[String]) -> Result<(), String> {
    const USAGE: &str = "Expected gui, off, pause, resume or status";
    if args.len() > 1 {
        return Err(USAGE.into());
    }
    match args.first().map_or("gui", String::as_str) {
        "--help" | "-h" => println!("doroshell-wallpaper [gui|off|pause|resume|status]"),
        "gui" => {
            let exe = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join("pcmanfm-qt"))).unwrap_or_default();
            let _ = std::process::Command::new(exe).args(["--profile", "lxqt", "--desktop-pref=general"]).exec();
            return Err("Cannot launch the native desktop preferences".into());
        }
        "status" => println!("{}", status()),
        action @ ("pause" | "resume" | "off") => change(&config_root()?, action)?,
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn main() {
    if let Err(error) = run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_change_only_their_field_and_bad_settings_are_refused() {
        let root = std::env::temp_dir().join(format!("doroshell-wallpaper-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("doroshell/wallpaper.json");
        let load = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap();

        change(&root, "pause").unwrap();
        assert_eq!(load(), json!({"enabled": false, "file": "", "fit": "crop", "monitor": "all", "fps": 30, "muted": true, "volume": 100, "paused": true, "pause_fullscreen": true, "generation": 0}));
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

        let media = root.join("clip.mp4");
        std::fs::write(&media, b"x").unwrap();
        std::fs::write(&file, json!({"enabled": true, "file": media, "fps": 60, "extra": "kept", "generation": 7}).to_string()).unwrap();
        change(&root, "resume").unwrap();
        assert_eq!((load()["paused"].clone(), load()["enabled"].clone(), load()["extra"].clone(), load()["generation"].clone()), (json!(false), json!(true), json!("kept"), json!(7)));
        change(&root, "off").unwrap();
        assert_eq!(load()["enabled"], json!(false));

        for bad in [json!({"fps": 24}), json!({"volume": 101}), json!({"fit": "tile"}), json!({"enabled": "yes"}), json!({"enabled": true, "file": "/nonexistent/clip.mp4"}), json!([1])] {
            std::fs::write(&file, bad.to_string()).unwrap();
            assert!(change(&root, "pause").is_err(), "{bad} must be refused");
            assert_eq!(load(), bad, "a refused file is left untouched");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
