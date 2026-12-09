// SPDX-License-Identifier: GPL-2.0-or-later
//! What the hub offers and how it starts it. No window code here.
use gio::prelude::*;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Theme presets: id passed to doroshell-theme, label shown.
pub const PRESETS: [(&str, &str); 4] = [("windows", "Windows Doro"), ("polar", "Polar Doro"), ("heretic", "Heretic Doro"), ("spring", "Spring Doro")];
/// Cursor animation sources: id passed to doroshell-cursor, label shown.
pub const SOURCES: [(&str, &str); 3] = [("apng", "Doro (transparent)"), ("gif", "Doro (original GIF)"), ("custom", "Choose animation…")];
pub const ANIMATIONS: [&str; 4] = ["png", "apng", "gif", "webp"];

pub enum Target {
    /// A sibling program (None: not installed) and its fixed arguments.
    Command(Option<PathBuf>, &'static [&'static str]),
    /// Desktop entry ids; the first installed one is opened.
    Desktop(&'static [&'static str]),
}

pub struct Link {
    pub page: usize,
    pub label: &'static str,
    pub target: Target,
}

/// Absolute path of `path` if it is a regular file someone may execute.
pub fn executable(path: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(path).ok()?;
    (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then(|| std::path::absolute(path).ok()).flatten()
}

/// DoroShell's own build of an upstream program beside the hub; a link to the system copy does not count.
pub fn upstream(bin: &Path, name: &str) -> Option<PathBuf> {
    let local = executable(&bin.join(name))?;
    (std::fs::canonicalize(&local).ok() != std::fs::canonicalize(Path::new("/usr/bin").join(name)).ok()).then_some(local)
}

/// Control panel categories: title, description and icon names (the first the icon theme has wins).
/// The index is the page number; the window draws pages 1 (appearance), 2 (display) and 6 (pointers) itself.
pub const CATEGORIES: [(&str, &str, &[&str]); 9] = [
    ("Control Panel Home", "", &["preferences-system", "preferences-desktop"]),
    ("Appearance and Personalization", "Change the theme, colours, scaling and the look of applications", &["preferences-desktop-theme", "preferences-desktop-color", "preferences-desktop"]),
    ("Display", "Make text and windows larger, change monitors and refresh rate", &["preferences-desktop-display", "video-display"]),
    ("Desktop", "Wallpaper, desktop icons and desktop folders", &["preferences-desktop-wallpaper", "user-desktop"]),
    ("Start Menu", "Folder links, the Start portrait and portable Start", &["start-here", "applications-other"]),
    ("Network and Internet", "Wi-Fi, network adapters and connection settings", &["preferences-system-network", "network-wireless", "network-wired"]),
    ("Mouse Pointers", "The Doro loading cursor and pointer colour", &["preferences-desktop-cursors", "input-mouse"]),
    ("Hardware", "Mouse, touchpad and device overrides", &["preferences-desktop-peripherals", "input-mouse", "input-touchpad"]),
    ("Programs", "Default applications and clipboard history", &["preferences-desktop-default-applications", "applications-system", "system-run"]),
];
const APPEARANCE: usize = 1;
const DISPLAY: usize = 2;
const DESKTOP: usize = 3;
const START: usize = 4;
const NETWORK: usize = 5;
const HARDWARE: usize = 7;
const PROGRAMS: usize = 8;

/// Every link of the category pages, in display order.
pub fn links(bin: &Path) -> Vec<Link> {
    let native = |name: &str| executable(&bin.join(name));
    let command = |page, label, path: Option<PathBuf>, args: &'static [&'static str]| Link { page, label, target: Target::Command(path, args) };
    let desktop = |page, label, ids: &'static [&'static str]| Link { page, label, target: Target::Desktop(ids) };
    let (start, network) = (native("doroshell-start"), native("doroshell-network"));
    let mut links = vec![
        command(START, "Open Start menu", start.clone(), &[]),
        command(START, "Edit folder links…", start.clone(), &["--settings"]),
        command(START, "Choose Start portrait…", start, &["--portrait"]),
        command(START, "Portable Start preferences…", native("doroshell-portable"), &[]),
    ];
    if let Some(pc) = upstream(bin, "pcmanfm-qt") {
        links.push(command(DESKTOP, "Desktop and wallpaper preferences…", Some(pc.clone()), &["--profile", "lxqt", "--desktop-pref=general"]));
        links.push(command(DISPLAY, "Advanced display controls…", Some(pc), &["--profile", "lxqt", "--desktop-pref=advanced"]));
    } else {
        links.push(desktop(DESKTOP, "Desktop preferences…", &["pcmanfm-qt-desktop-pref.desktop"]));
        links.push(desktop(DISPLAY, "Display settings…", &["lxqt-config-monitor.desktop"]));
    }
    // DoroShell runs Xfwm4; the Openbox tool is only the fallback for old installs.
    links.push(desktop(APPEARANCE, "Window manager settings…", &["xfce-wm-settings.desktop", "obconf-qt.desktop"]));
    links.push(match native("doroshell-config-input") {
        Some(unified) => command(HARDWARE, "Mouse and Touchpad settings…", Some(unified), &[]),
        None => desktop(HARDWARE, "Keyboard and Mouse settings…", &["lxqt-config-input.desktop"]),
    });
    links.extend([
        command(HARDWARE, "Device overrides…", native("doroshell-input-overrides"), &[]),
        desktop(PROGRAMS, "Choose default applications…", &["lxqt-config-file-associations.desktop"]),
        command(NETWORK, "Network and Sharing Center…", network.clone(), &["--center"]),
        command(NETWORK, "Wi-Fi & Network…", network, &[]),
        command(PROGRAMS, "Clipboard history…", native("doroshell-clipboard"), &["--show"]),
        desktop(APPEARANCE, "LXQt appearance settings…", &["lxqt-config-appearance.desktop"]),
    ]);
    links
}

/// The first installed desktop entry among `ids`.
pub fn entry(ids: &[&str]) -> Option<gio::AppInfo> {
    let all = gio::AppInfo::all();
    ids.iter().find_map(|id| all.iter().find(|app| app.id().as_deref() == Some(*id)).cloned())
}

/// Start what a link button stands for, without waiting for it.
pub fn open(target: &Target) -> Result<(), String> {
    match target {
        Target::Command(None, _) => Ok(()),
        Target::Command(Some(path), args) => {
            // Own process group: the program outlives the hub and a Ctrl-C aimed at it.
            let mut child = Command::new(path).args(*args).process_group(0).spawn().map_err(|_| format!("Cannot open {}", path.file_name().unwrap_or_default().to_string_lossy()))?;
            std::thread::spawn(move || child.wait()); // no zombie while the hub stays open
            Ok(())
        }
        Target::Desktop(ids) => entry(ids).ok_or("The application is unavailable.")?.launch(&[], gio::AppLaunchContext::NONE).map_err(|error| error.to_string()),
    }
}

/// Run a helper to its end. Ok: its output (stdout and stderr merged). Err: the text to show instead.
pub fn run(exe: &Path, args: &[String]) -> Result<String, String> {
    let text = |error: std::io::Error| error.to_string();
    let (mut reader, writer) = std::io::pipe().map_err(text)?;
    // The Command is dropped at the end of this statement, closing our copies of the write end.
    let mut child = Command::new(exe).args(args).stdin(Stdio::null()).stdout(writer.try_clone().map_err(text)?).stderr(writer).spawn().map_err(text)?;
    let output = Arc::new(Mutex::new(Vec::new()));
    let sink = output.clone();
    let reading = std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        while let Ok(count @ 1..) = reader.read(&mut chunk) {
            sink.lock().unwrap().extend_from_slice(&chunk[..count]);
        }
    });
    let status = child.wait().map_err(text)?;
    // A daemon the helper started may keep the pipe open: give the reader a moment, not forever.
    let deadline = Instant::now() + Duration::from_millis(300);
    while !reading.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let output = String::from_utf8_lossy(&output.lock().unwrap()).into_owned();
    if status.success() {
        Ok(output)
    } else {
        Err(format!("Operation failed ({}).\n{output}", status.code().or(status.signal()).unwrap_or(-1)))
    }
}

/// `doroshell-theme --status` output: index of the active preset, whether DoroShell manages the theme,
/// and whether applications are dark (older helpers do not say: dark, the default).
pub fn theme_status(output: &str) -> Option<(usize, bool, bool)> {
    let value: serde_json::Value = serde_json::from_str(output).ok()?;
    let preset = value.get("preset")?.as_str()?;
    let dark = value.get("apps").and_then(|apps| apps.as_str()) != Some("light");
    Some((PRESETS.iter().position(|(id, _)| *id == preset)?, value.get("managed")?.as_bool()?, dark))
}

/// The UI scale doroshell-display saved, in percent (100 when unset or unreadable).
pub fn saved_scale() -> i32 {
    let saved = std::fs::read(gio::glib::user_config_dir().join("doroshell/display.json")).ok().and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    saved.and_then(|value| value.get("scale")?.as_i64()).filter(|percent| (100..=300).contains(percent) && percent % 25 == 0).unwrap_or(100) as i32
}

/// Palette roles a preset tile and the window use, in `Swatch` order.
pub const ROLES: [&str; 8] = ["base", "window", "ink", "muted", "accent", "selection", "side", "edge"];

/// `doroshell-theme --palettes` output: the role colours of every preset, in `PRESETS` order.
pub fn palettes(output: &str) -> Option<Vec<[[u8; 3]; 8]>> {
    let value: serde_json::Value = serde_json::from_str(output).ok()?;
    let colour = |text: &str| -> Option<[u8; 3]> {
        let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6)?;
        let byte = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        Some([byte(0)?, byte(2)?, byte(4)?])
    };
    PRESETS
        .iter()
        .map(|(id, _)| {
            let preset = value.get(id)?;
            let mut row = [[0; 3]; 8];
            for (slot, role) in row.iter_mut().zip(ROLES) {
                *slot = colour(preset.get(role)?.as_str()?)?;
            }
            Some(row)
        })
        .collect()
}

/// Arguments for doroshell-cursor, or the message to show when the choice is incomplete.
pub fn cursor_args(operation: &str, source: &str, file: &str, pink: bool) -> Result<Vec<String>, &'static str> {
    let mut args = vec![operation.to_string()];
    if operation != "--rollback" {
        if source == "custom" {
            if !Path::new(file).is_file() {
                return Err("Choose an animation file first.");
            }
            args.extend(["--image".into(), file.into()]);
        } else {
            args.extend(["--asset".into(), source.into()]);
        }
        if pink {
            args.push("--pink-pointer".into());
        }
    }
    Ok(args)
}

/// File chooser rows for `dir`: the way up, folders, then animation files. (name, is a folder)
pub fn listing(dir: &Path) -> Vec<(String, bool)> {
    let mut rows: Vec<(String, bool)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|item| {
            let name = item.file_name().into_string().ok()?; // shortcut: names that are not UTF-8 are not listed; type such a path by hand
            let folder = item.path().is_dir();
            let animation = Path::new(&name).extension().is_some_and(|ext| ANIMATIONS.iter().any(|known| ext.eq_ignore_ascii_case(known)));
            (!name.starts_with('.') && (folder || animation)).then_some((name, folder))
        })
        .collect();
    rows.sort_by_key(|(name, folder)| (!folder, name.to_lowercase()));
    if dir.parent().is_some() {
        rows.insert(0, ("..".into(), true));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("doroshell-settings-test-{name}")); // fixed name: reruns reuse it
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn script(path: &Path) {
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn only_executable_regular_files_are_launchable() {
        let dir = temp("exe");
        script(&dir.join("tool"));
        std::fs::write(dir.join("data"), "x").unwrap();
        assert_eq!(executable(&dir.join("tool")), Some(dir.join("tool")));
        assert_eq!(executable(&dir.join("data")), None); // not executable
        assert_eq!(executable(&dir), None); // a directory has the x bit but is no program
        assert_eq!(executable(&dir.join("absent")), None);
    }

    #[test]
    fn upstream_program_must_not_be_the_system_copy() {
        let dir = temp("upstream");
        symlink("/usr/bin/sh", dir.join("sh")).unwrap();
        assert_eq!(upstream(&dir, "sh"), None);
        script(&dir.join("pcmanfm-qt"));
        assert_eq!(upstream(&dir, "pcmanfm-qt"), Some(dir.join("pcmanfm-qt")));
        assert_eq!(upstream(&dir, "absent"), None);
    }

    #[test]
    fn links_name_the_sibling_programs_and_their_fixed_arguments() {
        let dir = temp("links");
        for name in ["doroshell-start", "doroshell-clipboard", "pcmanfm-qt"] {
            script(&dir.join(name));
        }
        let found = links(&dir);
        let command = |label: &str| match &found.iter().find(|link| link.label == label).unwrap().target {
            Target::Command(path, args) => (path.as_ref().map(|p| p.file_name().unwrap().to_str().unwrap().to_string()), args.to_vec()),
            Target::Desktop(_) => panic!("{label} is a desktop entry"),
        };
        assert_eq!(command("Open Start menu"), (Some("doroshell-start".into()), vec![]));
        assert_eq!(command("Edit folder links…"), (Some("doroshell-start".into()), vec!["--settings"]));
        assert_eq!(command("Choose Start portrait…"), (Some("doroshell-start".into()), vec!["--portrait"]));
        assert_eq!(command("Desktop and wallpaper preferences…"), (Some("pcmanfm-qt".into()), vec!["--profile", "lxqt", "--desktop-pref=general"]));
        assert_eq!(command("Clipboard history…"), (Some("doroshell-clipboard".into()), vec!["--show"]));
        assert_eq!(command("Wi-Fi & Network…"), (None, vec![]));
        assert_eq!(command("Network and Sharing Center…"), (None, vec!["--center"]));
        // Without the native input dialog and the patched file manager the LXQt entries stand in.
        let labels: Vec<&str> = links(&temp("links-empty")).iter().map(|link| link.label).collect();
        assert!(labels.contains(&"Keyboard and Mouse settings…") && labels.contains(&"Desktop preferences…") && labels.contains(&"Display settings…"));
        assert!(!labels.contains(&"Mouse and Touchpad settings…"));
    }

    #[test]
    fn helper_output_is_merged_and_failures_are_reported() {
        let dir = temp("run");
        let tool = dir.join("tool");
        std::fs::write(&tool, "#!/bin/sh\necho out; echo err >&2; exit \"$1\"\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(run(&tool, &["0".into()]).unwrap(), "out\nerr\n");
        assert_eq!(run(&tool, &["3".into()]).unwrap_err(), "Operation failed (3).\nout\nerr\n");
        assert!(run(&dir.join("absent"), &[]).is_err());
        assert_eq!(open(&Target::Command(Some(dir.join("absent")), &[])).unwrap_err(), "Cannot open absent");
    }

    #[test]
    fn theme_status_needs_a_known_preset_and_a_boolean() {
        assert_eq!(theme_status(r#"{"preset":"heretic","managed":true}"#), Some((2, true, true)));
        assert_eq!(theme_status(r#"{"preset":"windows","managed":false,"apps":"light"}"#), Some((0, false, false)));
        assert_eq!(theme_status(r#"{"preset":"other","managed":true}"#), None);
        assert_eq!(theme_status(r#"{"preset":"polar","managed":"yes"}"#), None);
        assert_eq!(theme_status("Fixture finished"), None);
    }

    #[test]
    fn palettes_need_every_preset_and_role() {
        let row = |base: &str| format!(r##"{{"base":"{base}","window":"#221a1a","ink":"#f2f2f2","muted":"#b4b4b4","accent":"#ef4444","selection":"#b91c1c","side":"#260000","edge":"#8b0000"}}"##);
        let all = format!(r#"{{"windows":{},"polar":{},"heretic":{},"spring":{}}}"#, row("#fff5fb"), row("#f4fbff"), row("#181818"), row("#fffdf0"));
        let parsed = palettes(&all).unwrap();
        assert_eq!((parsed[2][0], parsed[2][5]), ([0x18, 0x18, 0x18], [0xb9, 0x1c, 0x1c]));
        assert_eq!(palettes(&all.replace(r#""spring""#, r#""other""#)), None);
        assert_eq!(palettes(&all.replace("#fffdf0", "red")), None);
        assert_eq!(palettes("Fixture finished"), None);
    }

    #[test]
    fn cursor_arguments_follow_the_choice() {
        let dir = temp("cursor");
        let file = dir.join("a.gif");
        std::fs::write(&file, "x").unwrap();
        let file = file.to_str().unwrap();
        assert_eq!(cursor_args("--plan", "gif", "", true).unwrap(), ["--plan", "--asset", "gif", "--pink-pointer"]);
        assert_eq!(cursor_args("--apply", "apng", "", false).unwrap(), ["--apply", "--asset", "apng"]);
        assert_eq!(cursor_args("--apply", "custom", file, false).unwrap(), ["--apply", "--image", file]);
        assert_eq!(cursor_args("--plan", "custom", "", true), Err("Choose an animation file first."));
        assert_eq!(cursor_args("--rollback", "custom", "", true).unwrap(), ["--rollback"]);
    }

    #[test]
    fn chooser_lists_folders_then_animations() {
        let dir = temp("listing");
        std::fs::create_dir(dir.join("sub")).unwrap();
        for name in ["b.GIF", "a.png", "notes.txt", ".hidden.gif"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let names: Vec<(String, bool)> = listing(&dir);
        assert_eq!(names, [("..".into(), true), ("sub".into(), true), ("a.png".into(), false), ("b.GIF".into(), false)]);
    }
}
