// SPDX-License-Identifier: GPL-2.0-or-later
use crate::edit::{ini, text, Edit, Key};
use doroshell_setup::{
    files::{desktop_program, present, Result},
    xfconf,
};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path};

pub const NAMES: &[&str] = &[
    "single-desktop",
    "wallpaper-glass",
    "taskbar",
    "taskbar-size",
    "taskbar-drag",
    "file-manager",
    "dolphin",
    "kate",
    "dolphin-dark",
    "kate-dark",
    "start-shortcut",
    "clipboard",
];
pub const PANEL: &str = ".config/doroshell/panel.conf";
const STOCK: &str = ".config/lxqt/panel.conf";
pub const SHORTCUT: &str = ".config/lxqt/globalkeyshortcuts.conf";
pub const MIME: &str = ".config/mimeapps.list";
pub const OPENBOX: &str = ".config/openbox/rc.xml";
const GLASS: &str = ".config/doroshell/wallpaper-glass.json";
const CLIP: &str = ".config/autostart/doroshell-clipboard.desktop";
pub const WORKSPACE_LOGIN: &str = ".config/autostart/doroshell-workspace-count.desktop";
pub const CLIP_ENTRY: &str = ".local/share/applications/doroshell-clipboard.desktop";
pub type Data = BTreeMap<&'static str, Option<Vec<u8>>>;

pub fn paths(module: &str, openbox: bool) -> &'static [&'static str] {
    match module {
        "single-desktop" if openbox => &[OPENBOX],
        "single-desktop" => &[xfconf::FILE, WORKSPACE_LOGIN],
        "wallpaper-glass" => &[GLASS],
        "taskbar" => &[STOCK],
        "taskbar-size" | "taskbar-drag" => &[PANEL],
        "file-manager" => &[MIME, SHORTCUT],
        "dolphin" | "kate" => &[MIME, ".config/lxqt-mimeapps.list"],
        "dolphin-dark" => &[".config/dolphinrc"],
        "kate-dark" => &[".config/katerc"],
        "start-shortcut" => &[SHORTCUT],
        "clipboard" => &[PANEL, CLIP],
        _ => unreachable!(),
    }
}
pub fn inherited(name: &str) -> bool {
    matches!(name, OPENBOX | SHORTCUT | STOCK)
}
pub(crate) fn groups(s: &str) -> Result<Vec<&str>> {
    let mut out = Vec::new();
    for line in s.lines().map(str::trim).filter(|l| l.starts_with('[')) {
        let g = line
            .strip_prefix('[')
            .unwrap()
            .strip_suffix(']')
            .filter(|g| !g.contains(']'))
            .ok_or("Malformed configuration section")?;
        if out.contains(&g) {
            return Err(format!("Duplicate configuration section {g}").into());
        }
        out.push(g);
    }
    Ok(out)
}
fn plugins(s: &str, g: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for p in ini(s, g, "plugins")?
        .unwrap_or("")
        .split(',')
        .filter(|p| !p.is_empty())
        .map(str::trim)
    {
        if p.is_empty()
            || !p
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || out.iter().any(|i| i == p)
        {
            return Err("Invalid or duplicate panel plugin".into());
        }
        out.push(p.to_owned());
    }
    Ok(out)
}
pub fn task_panel(s: &str) -> Result<(&str, String)> {
    let mut task = None;
    for p in groups(s)? {
        if !p.strip_prefix("panel").is_some_and(|v| {
            !v.starts_with('0') && !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())
        }) {
            continue;
        }
        for g in plugins(s, p)? {
            if g.starts_with("doroshellTasks") && ini(s, &g, "type")? == Some("taskbar") {
                if task.replace((p, g)).is_some() {
                    return Err("Multiple DoroShell task widgets".into());
                }
            }
        }
    }
    task.ok_or("Stage the DoroShell panel before changing taskbar settings".into())
}
pub(crate) fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(x) = s
                .get(i + 1..i + 3)
                .and_then(|s| u8::from_str_radix(s, 16).ok())
            {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
pub(crate) fn ini_edit(file: &'static str, group: &str, key: &str, value: Value) -> Edit {
    Edit {
        file,
        key: Key::Ini(group.into(), key.into()),
        desired: value,
    }
}
pub fn edits(
    home: &Path,
    module: &str,
    openbox: bool,
    o: &Value,
    base: &Data,
) -> Result<Vec<Edit>> {
    let mut out = Vec::new();
    match module {
        "file-manager" => return crate::folders::edits(home, o, base),
        "single-desktop" if openbox => {
            for key in ["number", "firstdesk"] {
                out.push(Edit {
                    file: OPENBOX,
                    key: Key::Openbox(key),
                    desired: json!("1"),
                });
            }
        }
        "single-desktop" => {
            out.push(Edit {
                file: xfconf::FILE,
                key: Key::Workspace,
                desired: json!(["int", "1"]),
            });
            if base[WORKSPACE_LOGIN].is_some() {
                return Err("Preserving an existing workspace autostart entry".into());
            }
            let exe = desktop_program(o["modules"].as_str().ok_or("Missing module executable")?)?;
            let entry=format!("[Desktop Entry]\nType=Application\nName=DoroShell workspace preference\nExec={exe} single-desktop --login\nOnlyShowIn=LXQt;\n");
            out.push(Edit {
                file: WORKSPACE_LOGIN,
                key: Key::File,
                desired: present(entry.as_bytes(), 0)["data"].clone(),
            });
        }
        "wallpaper-glass" => {
            for (key, desired) in [("version", json!(1)), ("enabled", json!(true))] {
                out.push(Edit {
                    file: GLASS,
                    key: Key::Json(key),
                    desired,
                });
            }
        }
        "kate" | "dolphin" => {
            for f in paths(module, false) {
                out.push(ini_edit(
                    f,
                    "Default Applications",
                    if module == "kate" {
                        "text/plain"
                    } else {
                        "inode/directory"
                    },
                    json!(format!("org.kde.{module}.desktop;")),
                ));
            }
        }
        "dolphin-dark" | "kate-dark" => out.push(ini_edit(
            paths(module, false)[0],
            "UiSettings",
            "ColorScheme",
            json!("BreezeDark"),
        )),
        "taskbar-size" => {
            let (size, width) = match o["size"].as_str() {
                Some("small") => ("20", "36"),
                Some("medium") => ("28", "48"),
                Some("large") => ("36", "56"),
                _ => return Err("Unknown taskbar size".into()),
            };
            let (p, g) = task_panel(text(base[PANEL].as_deref())?)?;
            out.push(ini_edit(PANEL, p, "iconSize", json!(size)));
            out.push(ini_edit(PANEL, &g, "buttonWidth", json!(width)));
        }
        "taskbar" => {
            let s = text(base[STOCK].as_deref())?;
            let previous = plugins(s, "panel1")?;
            let mut list = Vec::new();
            let mut task = None;
            if previous.is_empty() {
                return Err("An initialized stock LXQt panel1 layout is required".into());
            }
            for g in &previous {
                let kind = ini(s, g, "type")?;
                if g == "dockbarx" || kind == Some("dockbarx") {
                    continue;
                }
                if (g == "taskbar" || kind == Some("taskbar")) && task.replace(g.as_str()).is_some()
                {
                    return Err("Ambiguous stock taskbar".into());
                }
                list.push(g.clone());
            }
            let task = if let Some(t) = task {
                t
            } else {
                let t = "doroshelltaskbar";
                if groups(s)?.contains(&t) || list.iter().any(|g| g == t) {
                    return Err("Conflicting taskbar section".into());
                }
                list.push(t.into());
                out.push(ini_edit(STOCK, t, "type", json!("taskbar")));
                t
            };
            if list != previous {
                out.push(ini_edit(STOCK, "panel1", "plugins", json!(list.join(", "))));
            }
            let style = match o["style"].as_str() {
                Some("icons") => "Icon",
                Some("standard") => "IconText",
                _ => return Err("Unknown taskbar style".into()),
            };
            for (k, v) in [
                ("buttonStyle", style),
                ("groupingEnabled", "true"),
                ("iconByClass", "true"),
                ("showOnlyOneDesktopTasks", "false"),
            ] {
                out.push(ini_edit(STOCK, task, k, json!(v)));
            }
        }
        "clipboard" => {
            let s = text(base[PANEL].as_deref())?;
            let (p, _) = task_panel(s)?;
            let mut list = plugins(s, p)?;
            let mut at = None;
            for (i, g) in list.iter().enumerate() {
                if (g == "statusnotifier" || ini(s, g, "type")? == Some("statusnotifier"))
                    && at.replace(i).is_some()
                {
                    return Err("Ambiguous tray widgets".into());
                }
            }
            if groups(s)?.contains(&"doroClipboard") || list.iter().any(|g| g == "doroClipboard") {
                return Err("Preserving an existing personal clipboard panel widget".into());
            }
            list.insert(
                at.ok_or("Cannot find the notification area in the selected panel")?,
                "doroClipboard".into(),
            );
            out.push(ini_edit(PANEL, p, "plugins", json!(list.join(", "))));
            let app = home.join(CLIP_ENTRY);
            let app = app.to_str().ok_or("Unsupported shortcut path")?;
            for (k, v) in [
                ("type", "quicklaunch"),
                ("alignment", "Right"),
                ("apps\\1\\desktop", app),
                ("apps\\size", "1"),
            ] {
                out.push(ini_edit(PANEL, "doroClipboard", k, json!(v)));
            }
            if base[CLIP].is_some() {
                return Err("Preserving an existing clipboard autostart entry".into());
            }
            let cmd = desktop_program(
                o["clipboard"]
                    .as_str()
                    .ok_or("Missing clipboard executable")?,
            )?;
            let entry=format!("[Desktop Entry]\nType=Application\nName=DoroClipboard\nExec={cmd}\nOnlyShowIn=LXQt;\n");
            out.push(Edit {
                file: CLIP,
                key: Key::File,
                desired: present(entry.as_bytes(), 0)["data"].clone(),
            });
        }
        "start-shortcut" => {
            let s = text(base[SHORTCUT].as_deref())?;
            let mut group = None;
            for g in groups(s)? {
                let dec = percent_decode(g).to_ascii_lowercase();
                if dec != "alt+f1" && !dec.starts_with("alt+f1.") {
                    continue;
                }
                let num = ["Alt+F1.", "Alt%2BF1.", "Alt%2bF1."]
                    .into_iter()
                    .find_map(|p| g.strip_prefix(p));
                if group.replace(g).is_some()
                    || !num.is_some_and(|n| {
                        !n.is_empty()
                            && !n.starts_with('0')
                            && n.bytes().all(|b| b.is_ascii_digit())
                    })
                {
                    return Err("Ambiguous Alt+F1 binding".into());
                }
            }
            let exe = o["start"].as_str().ok_or("Missing Start executable")?;
            if !exe.starts_with('/')
                || !exe
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
            {
                return Err("Unsupported shortcut executable path".into());
            }
            if let Some(g) = group {
                let e = ini(s, g, "Exec")?;
                let p = ini(s, g, "path")?;
                let enabled = ini(s, g, "Enabled")?;
                let standard = e.is_none() && p == Some("/panel/fancymenu/show_hide");
                let own = e == Some(exe) && p.is_none();
                if ((!own && !standard) || enabled.is_some_and(|v| v != "true"))
                    && o["replace"] != true
                {
                    return Err(
                        "Personal Alt+F1 binding; choose --replace-start-shortcut explicitly"
                            .into(),
                    );
                }
                let mut active = false;
                for line in s.lines().map(str::trim) {
                    if line.starts_with('[') {
                        active = line == format!("[{g}]");
                    } else if active
                        && !line.is_empty()
                        && !line.starts_with(['#', ';'])
                        && !line.split_once('=').is_some_and(|(k, _)| {
                            matches!(k.trim(), "Exec" | "Comment" | "Enabled" | "path")
                        })
                    {
                        return Err("Unsupported Alt+F1 setting".into());
                    }
                }
            }
            let g = group.unwrap_or("Alt%2BF1.1");
            for (k, v) in [
                ("path", Value::Null),
                ("Exec", json!(exe)),
                ("Comment", json!("DoroShell Start")),
                ("Enabled", json!("true")),
            ] {
                out.push(ini_edit(SHORTCUT, g, k, v));
            }
        }
        "taskbar-drag" => (),
        _ => unreachable!(),
    }
    Ok(out)
}
