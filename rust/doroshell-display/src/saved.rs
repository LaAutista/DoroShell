// SPDX-License-Identifier: GPL-2.0-or-later
//! Choices that outlive the session: VSync, refresh rates and UI scale, plus how they are reapplied.
use serde_json::{json, Map, Value};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const SCALES: [i64; 9] = [100, 125, 150, 175, 200, 225, 250, 275, 300];
/// Session variables this program owns in LXQt's session.conf [Environment].
const VARIABLES: [&str; 4] = ["QT_FONT_DPI", "WINIT_X11_SCALE_FACTOR", "GDK_SCALE", "GDK_DPI_SCALE"];

pub fn config_home() -> Result<PathBuf, String> {
    let absolute = |name| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config"))).ok_or_else(|| "No home directory".to_string())
}

/// Replace a file through a synced temporary in the same directory; symlinks are refused.
pub fn write_atomic(path: &Path, content: &[u8], mode: u32) -> Result<(), String> {
    let fail = |error: std::io::Error| format!("Cannot save {}: {error}", path.display());
    let directory = path.parent().ok_or("Invalid path")?;
    std::fs::create_dir_all(directory).map_err(fail)?;
    if path.symlink_metadata().is_ok_and(|meta| !meta.is_file()) {
        return Err(format!("Refusing to replace {}: not a regular file", path.display()));
    }
    let temporary = directory.join(format!(".doroshell-display-{}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&temporary)?;
        file.write_all(content)?;
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)?;
        std::fs::File::open(directory)?.sync_all()
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(fail)
}

fn saved_path() -> Result<PathBuf, String> {
    Ok(config_home()?.join("doroshell/display.json"))
}

/// The saved choices; empty when nothing was saved or the file is not ours to trust.
pub fn load() -> Map<String, Value> {
    let read = || -> Option<Map<String, Value>> {
        let path = saved_path().ok()?;
        let meta = path.symlink_metadata().ok()?;
        if !meta.is_file() || meta.len() > 65536 {
            return None;
        }
        serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok()?.as_object().cloned()
    };
    read().unwrap_or_default()
}

fn store(saved: &Map<String, Value>) -> Result<(), String> {
    write_atomic(&saved_path()?, format!("{}\n", Value::Object(saved.clone())).as_bytes(), 0o600)
}

/// Remember what the user just kept. `rate` is (output name, mode) for a changed refresh rate.
pub fn remember(vsync: Option<&Value>, rate: Option<(&str, &Value)>) -> Result<(), String> {
    let mut saved = load();
    if let Some(value) = vsync.filter(|value| !value.is_null()) {
        saved.insert("vsync".into(), value.clone());
    }
    if let Some((output, mode)) = rate {
        let mut rates = saved.get("rates").and_then(Value::as_object).cloned().unwrap_or_default();
        // Mode ids change between sessions; size and rate identify the mode again at login.
        rates.insert(output.into(), json!({"width": mode["width"], "height": mode["height"], "hz": mode["hz"]}));
        saved.insert("rates".into(), Value::Object(rates));
    }
    store(&saved)
}

pub fn scale() -> i64 {
    load().get("scale").and_then(Value::as_i64).filter(|percent| SCALES.contains(percent)).unwrap_or(100)
}

/// The [Environment] lines for a scale. Xft.dpi carries the scale for every toolkit that reads it;
/// these cover programs LXQt starts before the X resource is set at login.
fn variables(percent: i64) -> Vec<(&'static str, String)> {
    if percent == 100 {
        return Vec::new();
    }
    let whole = percent / 100;
    let mut out = vec![("QT_FONT_DPI", (96 * percent / 100).to_string()), ("WINIT_X11_SCALE_FACTOR", format!("{}", percent as f64 / 100.0))];
    if whole > 1 {
        // GTK scales by whole numbers only; undo that factor on its fonts so Xft.dpi alone sizes text.
        out.push(("GDK_SCALE", whole.to_string()));
        out.push(("GDK_DPI_SCALE", format!("{}", 1.0 / whole as f64)));
    }
    out
}

/// Rewrite session.conf text so [Environment] holds exactly our variables for this scale.
pub fn with_environment(text: &str, percent: i64) -> String {
    let mut lines: Vec<String> = Vec::new();
    let (mut inside, mut end) = (false, None);
    for line in text.lines() {
        if line.trim_start().starts_with('[') {
            inside = line.trim() == "[Environment]";
        } else if inside && VARIABLES.iter().any(|name| line.split('=').next().map(str::trim) == Some(name)) {
            continue;
        }
        lines.push(line.to_string());
        if inside && !line.trim().is_empty() {
            end = Some(lines.len());
        }
    }
    let ours: Vec<String> = variables(percent).into_iter().map(|(name, value)| format!("{name}={value}")).collect();
    if !ours.is_empty() {
        match end {
            Some(at) => {
                lines.splice(at..at, ours);
            }
            None => {
                if lines.last().is_some_and(|last| !last.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push("[Environment]".into());
                lines.extend(ours);
            }
        }
    }
    lines.join("\n") + "\n"
}

/// Set or replace Xft.dpi in the X server's resource database (what `xrdb -merge` would do).
pub fn set_xft_dpi(dpi: i64) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;
    let fail = |error: &dyn std::fmt::Display| format!("Cannot update X resources: {error}");
    let (connection, screen) = x11rb::connect(None).map_err(|e| fail(&e))?;
    let root = connection.setup().roots[screen].root;
    let reply = connection.get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, u32::MAX / 4).map_err(|e| fail(&e))?.reply().map_err(|e| fail(&e))?;
    let old = String::from_utf8_lossy(&reply.value).into_owned();
    let mut resources: String = old.lines().filter(|line| !line.trim_start().starts_with("Xft.dpi:")).map(|line| format!("{line}\n")).collect();
    resources += &format!("Xft.dpi:\t{dpi}\n");
    connection.change_property8(PropMode::REPLACE, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, resources.as_bytes()).map_err(|e| fail(&e))?;
    // Wait for the server to answer, so a program started right after this one already sees the value.
    let answered = connection.get_input_focus().map_err(|e| fail(&e))?.reply();
    answered.map(drop).map_err(|e| fail(&e))
}

/// Save a UI scale: next-login environment, the saved choice, and the live X resource.
pub fn set_scale(percent: i64) -> Result<(), String> {
    if !SCALES.contains(&percent) {
        return Err("Choose a scale between 100% and 300% in steps of 25%".into());
    }
    let session = config_home()?.join("lxqt/session.conf");
    let (text, mode) = match std::fs::read_to_string(&session) {
        Ok(text) => (text, session.metadata().map_or(0o644, |meta| meta.permissions().mode() & 0o777)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (String::new(), 0o644),
        Err(error) => return Err(format!("Cannot read {}: {error}", session.display())),
    };
    let updated = with_environment(&text, percent);
    if updated != text && !(text.is_empty() && percent == 100) {
        write_atomic(&session, updated.as_bytes(), mode)?;
    }
    let mut saved = load();
    saved.insert("scale".into(), json!(percent));
    store(&saved)?;
    set_xft_dpi(96 * percent / 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_edit_keeps_everything_else_and_is_repeatable() {
        let original = "[General]\n__userfile__=true\n\n[Environment]\nGTK_CSD=0\nQT_FONT_DPI=96\n\n[Mouse]\ncursor_size=30\n";
        let scaled = with_environment(original, 250);
        assert_eq!(scaled, "[General]\n__userfile__=true\n\n[Environment]\nGTK_CSD=0\nQT_FONT_DPI=240\nWINIT_X11_SCALE_FACTOR=2.5\nGDK_SCALE=2\nGDK_DPI_SCALE=0.5\n\n[Mouse]\ncursor_size=30\n");
        assert_eq!(with_environment(&scaled, 250), scaled, "applying twice changes nothing");
        assert_eq!(with_environment(&scaled, 125), "[General]\n__userfile__=true\n\n[Environment]\nGTK_CSD=0\nQT_FONT_DPI=120\nWINIT_X11_SCALE_FACTOR=1.25\n\n[Mouse]\ncursor_size=30\n");
        assert_eq!(with_environment(&scaled, 100), "[General]\n__userfile__=true\n\n[Environment]\nGTK_CSD=0\n\n[Mouse]\ncursor_size=30\n", "100% removes only our variables");
        assert_eq!(with_environment("[General]\na=1\n", 150), "[General]\na=1\n\n[Environment]\nQT_FONT_DPI=144\nWINIT_X11_SCALE_FACTOR=1.5\n");
        assert_eq!(with_environment("", 100), "\n");
    }
}
