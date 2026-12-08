// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::files::Result;

pub const STATE: &str = ".local/state/doroshell-native";
pub const RC: &str = ".config/openbox/rc.xml";
pub const PRESETS: [&str; 4] = ["windows", "polar", "heretic", "spring"];
pub const NAMES: &[&str] = &[
    "core",
    "none",
    "menu",
    "native-panel",
    "theme",
    "cursor",
    "snapping",
    "screenshots",
    "maintenance",
    "wallpaper",
    "display",
    "input-settings",
    "clipboard",
    "start-shortcut",
    "single-desktop",
    "taskbar",
    "taskbar-size",
    "taskbar-drag",
];
pub const FULL: &[&str] = &[
    "menu",
    "native-panel",
    "theme",
    "cursor",
    "snapping",
    "screenshots",
    "maintenance",
    "wallpaper",
    "display",
    "input-settings",
    "default-start-key",
    "default-clipboard-entry",
];
pub const OLD_STEPS: &[&str] = &[
    "openbox-default",
    "update-command",
    "remove-command",
    "launchers",
    "theme",
    "cursor",
    "session",
    "panel",
    "desktop",
    "input",
];
pub const GROUPS: &[&str] = &[
    "menu-entries",
    "clipboard-entry",
    "screenshot-entry",
    "recent",
    "snap",
    "print-key",
    "start-key",
];
#[derive(Clone)]
pub struct Stage {
    pub name: String,
    pub receipt: String,
    pub program: &'static str,
    pub options: Vec<String>,
}
pub fn stage(name: &str) -> Result<Stage> {
    let mut receipt = format!("{STATE}/{name}.json");
    let (program, options) = match name {
        "openbox-default" => {
            receipt = RC.into();
            ("", vec![])
        }
        "update-command" | "remove-command" => {
            receipt = format!(".local/bin/doroshell-{}", name.split_once('-').unwrap().0);
            ("doroshell-maintenance", vec![])
        }
        "theme" => {
            receipt = ".local/state/doroshell/theme.json".into();
            ("doroshell-theme", vec![])
        }
        "cursor" => {
            receipt = ".local/state/lxqt-comfort/cursor-install.json".into();
            ("doroshell-cursor", vec![])
        }
        "panel" => ("doroshell-panel-profile", vec![]),
        "launchers" => ("doroshell-setup", vec![]),
        "session" | "desktop" | "input" => ("doroshell-setup", vec![format!("--{name}")]),
        n if GROUPS.contains(&n) => ("doroshell-setup", vec!["--scope".into(), n.into()]),
        _ => return Err(format!("Unknown saved stage: {name}").into()),
    };
    Ok(Stage {
        name: name.into(),
        receipt,
        program,
        options,
    })
}
pub fn group(name: &str) -> Option<&'static str> {
    match name {
        "menu-entries" | "clipboard-entry" | "screenshot-entry" => Some("launchers"),
        "snap" | "recent" | "print-key" | "start-key" => Some("session"),
        _ => None,
    }
}
pub fn valid_panel(s: &str) -> bool {
    s.strip_prefix("panel").is_some_and(|n| {
        !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
    })
}
pub fn wanted(mods: &[String]) -> Result<Vec<&'static str>> {
    use std::collections::BTreeSet;
    let mut m: BTreeSet<&str> = mods.iter().map(String::as_str).collect();
    for name in &m {
        if !NAMES.contains(name) && !FULL.contains(name) {
            return Err(format!("Unknown core module: {name}").into());
        }
    }
    if m.contains("core") {
        m.extend(FULL);
    }
    if ["clipboard", "taskbar", "taskbar-size", "taskbar-drag"]
        .iter()
        .any(|s| m.contains(s))
    {
        m.insert("native-panel");
    }
    if ["native-panel", "input-settings", "start-shortcut"]
        .iter()
        .any(|s| m.contains(s))
    {
        m.insert("menu");
    }
    if m.contains("display") {
        m.insert("wallpaper");
    }
    let mut stages = vec![];
    for (conditions, steps) in [
        (
            &["snapping", "theme", "single-desktop"][..],
            &["openbox-default"][..],
        ), // placeholder keeps v2 receipts readable by RC2
        (&["maintenance"], &["update-command", "remove-command"]),
        (&["menu"], &["menu-entries", "recent"]),
        (
            &["clipboard", "default-clipboard-entry"],
            &["clipboard-entry"],
        ),
        (&["screenshots"], &["screenshot-entry"]),
        (&["theme"], &["theme"]),
        (&["cursor"], &["cursor"]),
        (&["snapping"], &["snap"]),
        (&["default-start-key"], &["start-key"]),
        (&["screenshots"], &["print-key"]),
        (&["native-panel"], &["panel"]),
        (&["wallpaper"], &["desktop"]),
        (&["input-settings"], &["input"]),
    ] {
        if conditions.iter().any(|c| m.contains(c)) {
            stages.extend_from_slice(steps);
        }
    }
    Ok(stages)
}
pub fn shared(name: &str) -> &'static [&'static str] {
    match name {
        "session" => &["openbox", "shortcuts"],
        "snap" | "theme" | "openbox-default" => &["openbox"],
        "print-key" | "start-key" => &["shortcuts"],
        _ => &[],
    }
}
