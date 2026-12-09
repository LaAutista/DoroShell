// SPDX-License-Identifier: GPL-2.0-or-later
//! Choices that outlive the session: VSync, refresh rates and UI scale, plus how they are reapplied.
use serde_json::{json, Map, Value};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    explicit_scale(&load()).unwrap_or(100)
}

/// The scale the user saved, if it is one this program offers; None when unset or invalid.
pub fn explicit_scale(saved: &Map<String, Value>) -> Option<i64> {
    saved.get("scale").and_then(Value::as_i64).filter(|percent| SCALES.contains(percent))
}

/// The [Environment] lines for a scale. Xft.dpi carries the scale for every toolkit that reads it;
/// these cover programs LXQt starts before the X resource is set at login.
fn variables(percent: i64) -> Vec<(&'static str, String)> {
    if percent == 100 {
        return Vec::new();
    }
    let whole = percent / 100;
    // Winit windows follow Xft.dpi live; WINIT_X11_SCALE_FACTOR would pin them to the login value.
    let mut out = vec![("QT_FONT_DPI", (96 * percent / 100).to_string())];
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
    update_xft_dpi(dpi, false).map(drop)
}

/// Set Xft.dpi only when the resource database has none; an existing value, the user's own, stays.
/// Returns whether it was set. Without any Xft.dpi, winit windows (Start, Settings, Wi-Fi) guess a
/// scale from the monitor's physical size instead: about 192% on a 2560x1600 laptop panel, while Qt
/// and GTK keep 96 dpi.
pub fn default_xft_dpi(dpi: i64) -> Result<bool, String> {
    update_xft_dpi(dpi, true)
}

fn update_xft_dpi(dpi: i64, keep_existing: bool) -> Result<bool, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::wrapper::ConnectionExt as _;
    let fail = |error: &dyn std::fmt::Display| format!("Cannot update X resources: {error}");
    let (connection, screen) = x11rb::connect(None).map_err(|e| fail(&e))?;
    let root = connection.setup().roots[screen].root;
    // Read and write without another client editing the database in between; closing the
    // connection on any early return releases the grab.
    connection.grab_server().map_err(|e| fail(&e))?;
    let reply = connection.get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, u32::MAX / 4).map_err(|e| fail(&e))?.reply().map_err(|e| fail(&e))?;
    let old = String::from_utf8_lossy(&reply.value).into_owned();
    let changed = !(keep_existing && has_xft_dpi(&old));
    if changed {
        connection.change_property8(PropMode::REPLACE, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, with_xft_dpi(&old, dpi).as_bytes()).map_err(|e| fail(&e))?;
    }
    connection.ungrab_server().map_err(|e| fail(&e))?;
    // Wait for the server to answer, so a program started right after this one already sees the value.
    let answered = connection.get_input_focus().map_err(|e| fail(&e))?.reply();
    answered.map(|_| changed).map_err(|e| fail(&e))
}

/// Whether resource text already holds an Xft.dpi line.
fn has_xft_dpi(resources: &str) -> bool {
    resources.lines().any(|line| line.trim_start().starts_with("Xft.dpi:"))
}

/// Resource text with its Xft.dpi lines replaced by one for this dpi.
fn with_xft_dpi(resources: &str, dpi: i64) -> String {
    let mut out: String = resources.lines().filter(|line| !line.trim_start().starts_with("Xft.dpi:")).map(|line| format!("{line}\n")).collect();
    out += &format!("Xft.dpi:\t{dpi}\n");
    out
}

/// Save a UI scale: next-login environment, the saved choice, and the live X resource.
pub fn set_scale(percent: i64) -> Result<(), String> {
    if !SCALES.contains(&percent) {
        return Err("Choose a scale between 100% and 300% in steps of 25%".into());
    }
    write_environment(percent)?;
    let mut saved = load();
    saved.insert("scale".into(), json!(percent));
    store(&saved)?;
    set_xft_dpi(96 * percent / 100)?;
    // The window frame is part of the session too; a frame that cannot follow does not undo the scale.
    for problem in [redraw_frame(), scale_title_font(percent)].into_iter().filter_map(Result::err) {
        eprintln!("doroshell-display: {problem}");
    }
    Ok(())
}

/// Make LXQt's session.conf [Environment] carry this scale's variables for the next login.
pub fn write_environment(percent: i64) -> Result<(), String> {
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
    Ok(())
}

/// The configuration directory of the process that owns a name on this session bus.
fn bus_owner_config(name: &str) -> Option<PathBuf> {
    let out = Command::new("gdbus")
        .args(["call", "--session", "--dest", "org.freedesktop.DBus", "--object-path", "/org/freedesktop/DBus"])
        .args(["--method", "org.freedesktop.DBus.GetConnectionUnixProcessID", name])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let pid: String = String::from_utf8_lossy(&out.stdout).chars().filter(char::is_ascii_digit).skip(2).collect(); // "(uint32 N,)"
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let value = |key: &str| environ.split(|b| *b == 0).find_map(|v| v.strip_prefix(key.as_bytes())).map(|v| PathBuf::from(String::from_utf8_lossy(v).into_owned()));
    value("XDG_CONFIG_HOME=").filter(|p| !p.as_os_str().is_empty()).or_else(|| value("HOME=").map(|home| home.join(".config")))
}

/// Settings services on this bus may belong to another login (a test, another profile): leave those alone.
fn ours(name: &str) -> bool {
    let clean = |p: &Path| p.components().collect::<PathBuf>();
    config_home().ok().map(|c| clean(&c)).is_some_and(|c| bus_owner_config(name).map(|p| clean(&p)) == Some(c))
}

/// The DoroShell frame pixmaps are drawn at the saved scale, so the theme program draws them again.
pub fn redraw_frame() -> Result<(), String> {
    let theme = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("doroshell-theme");
    // --frame does nothing unless DoroShell manages the theme, and leaves the application appearance alone.
    let out = Command::new(&theme).arg("--frame").stdin(Stdio::null()).output().map_err(|e| format!("Cannot run {}: {e}", theme.display()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("Window frame not redrawn: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

fn title_property(args: &[&str]) -> Option<String> {
    let out = Command::new("xfconf-query").args(["-c", "xfwm4", "-p", "/general/title_font"]).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
}

/// "Sans Bold 9" at 150% gives "Sans Bold 18px": points (at 96 dpi) or pixels, times the scale.
/// Pixels keep titles right whatever resolution Xfwm4 started with.
pub fn title_font(base: &str, percent: i64) -> String {
    let (name, size) = base.rsplit_once(' ').unwrap_or((base, ""));
    let pixels = size.strip_suffix("px").and_then(|n| n.parse::<f64>().ok()).or_else(|| size.parse::<f64>().ok().map(|points| points * 96.0 / 72.0));
    let (name, pixels) = pixels.filter(|p| *p > 0.0).map_or((base, 12.0), |p| (name, p));
    format!("{name} {}px", (pixels * percent as f64 / 100.0).round())
}

/// Xfwm4 titles use their own font setting. The font chosen at 100% is kept to return to; one changed
/// elsewhere since DoroShell last set it becomes the new 100% choice.
pub fn scale_title_font(percent: i64) -> Result<(), String> {
    let current = title_property(&[]);
    if !ours("org.xfce.Xfconf") {
        return Ok(());
    }
    let mut saved = load();
    let record = saved.get("titleFont").cloned().unwrap_or_default();
    let base = if record["after"].as_str().is_some() && record["after"].as_str() == current.as_deref() { record["before"].as_str().map(String::from) } else { current.clone() };
    let wanted = if percent == 100 { base.clone() } else { Some(title_font(base.as_deref().unwrap_or("Sans Bold 9"), percent)) };
    if wanted != current {
        let set = match &wanted {
            Some(font) => title_property(&["--create", "-t", "string", "-s", font]),
            None => title_property(&["-r"]),
        };
        set.ok_or("Cannot change the window title font")?;
    }
    saved.insert("titleFont".into(), json!({"before": base, "after": wanted}));
    store(&saved)
}

#[cfg(test)]
mod tests {
    #[test]
    fn xft_dpi_lines_are_found_and_replaced_once() {
        assert!(!super::has_xft_dpi(""));
        assert!(!super::has_xft_dpi("Xcursor.theme:\tDoroShell\n"));
        assert!(super::has_xft_dpi("Xcursor.theme:\tDoroShell\nXft.dpi:\t120\n"));
        assert_eq!(super::with_xft_dpi("", 96), "Xft.dpi:\t96\n");
        assert_eq!(super::with_xft_dpi("Xft.dpi:\t120\nXcursor.size:\t24\nXft.dpi: 144\n", 96), "Xcursor.size:\t24\nXft.dpi:\t96\n");
    }

    use super::*;

    #[test]
    fn environment_edit_keeps_everything_else_and_is_repeatable() {
        let original = "[General]\n__userfile__=true\n\n[Environment]\nGTK_CSD=0\nQT_FONT_DPI=96\n\n[Mouse]\ncursor_size=30\n";
        let scaled = with_environment(original, 250);
        assert_eq!(scaled, "[General]\n__userfile__=true\n\n[Environment]\nGTK_CSD=0\nQT_FONT_DPI=240\nGDK_SCALE=2\nGDK_DPI_SCALE=0.5\n\n[Mouse]\ncursor_size=30\n");
        let older = "[Environment]\nQT_FONT_DPI=144\nWINIT_X11_SCALE_FACTOR=1.5\n";
        assert_eq!(with_environment(older, 150), "[Environment]\nQT_FONT_DPI=144\n", "an earlier release's winit pin is removed");
        assert_eq!(with_environment(&scaled, 250), scaled, "applying twice changes nothing");
        assert_eq!(with_environment(&scaled, 125), "[General]\n__userfile__=true\n\n[Environment]\nGTK_CSD=0\nQT_FONT_DPI=120\n\n[Mouse]\ncursor_size=30\n");
        assert_eq!(with_environment(&scaled, 100), "[General]\n__userfile__=true\n\n[Environment]\nGTK_CSD=0\n\n[Mouse]\ncursor_size=30\n", "100% removes only our variables");
        assert_eq!(with_environment("[General]\na=1\n", 150), "[General]\na=1\n\n[Environment]\nQT_FONT_DPI=144\n");
        assert_eq!(with_environment("", 100), "\n");
    }

    #[test]
    fn only_a_valid_saved_scale_is_explicit() {
        let saved = |text: &str| serde_json::from_str::<Map<String, Value>>(text).unwrap();
        assert_eq!(explicit_scale(&saved(r#"{"scale":100}"#)), Some(100));
        assert_eq!(explicit_scale(&saved(r#"{"scale":175,"vsync":true}"#)), Some(175));
        for unset in [r#"{}"#, r#"{"scale":110}"#, r#"{"scale":"150"}"#, r#"{"scale":400}"#] {
            assert_eq!(explicit_scale(&saved(unset)), None, "{unset}");
        }
    }

    #[test]
    fn title_font_scales_points_and_pixels() {
        assert_eq!(title_font("Sans Bold 9", 150), "Sans Bold 18px");
        assert_eq!(title_font("Noto Sans 10.5", 200), "Noto Sans 28px");
        assert_eq!(title_font("Sans Bold 18px", 125), "Sans Bold 23px");
        assert_eq!(title_font("Cantarell", 200), "Cantarell 24px", "no size: the 9-point default");
    }
}
