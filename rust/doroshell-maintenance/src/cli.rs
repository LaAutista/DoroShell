// SPDX-License-Identifier: GPL-2.0-or-later
use crate::Result;
use std::{
    env,
    path::{Path, PathBuf},
};

pub(crate) const BASE: &[&str] = &[
    "core",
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
];
pub(crate) const OPTIONAL: &[&str] = &[
    "single-desktop",
    "clipboard",
    "wallpaper-glass",
    "start-shortcut",
    "taskbar-size",
    "taskbar",
    "taskbar-drag",
    "dolphin",
    "kate",
    "kate-dark",
    "dolphin-dark",
];

#[derive(Default, Clone, Debug)]
pub(crate) struct Options {
    pub action: String,
    pub channel: String,
    pub r#ref: String,
    pub kind: String,
    pub panel: String,
    pub rc2_revision: String,
    pub home: PathBuf,
    pub current: PathBuf,
    pub packages: bool,
    pub force: bool,
    pub explicit_scope: bool,
    pub base: Vec<String>,
    pub extras: Vec<String>,
}

pub(crate) fn revision(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
pub(crate) fn panel_valid(s: &str) -> bool {
    s.strip_prefix("panel").is_some_and(|n| {
        !n.is_empty() && !n.starts_with('0') && n.bytes().all(|c| c.is_ascii_digit())
    })
}
fn valid_ref(s: &str) -> bool {
    (1..=200).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._/-".contains(&c))
        && !s.contains("..")
        && !s.contains("//")
        && !s.ends_with('/')
}
fn add(list: &mut Vec<String>, s: &str) {
    if !list.iter().any(|item| item == s) {
        list.push(s.into());
    }
}

pub(crate) fn scope(o: &Options, installed: bool) -> Vec<String> {
    let mut base = o.base.clone();
    if !installed && !o.explicit_scope {
        add(&mut base, "core");
    }
    for name in &o.extras {
        if matches!(
            name.as_str(),
            "clipboard" | "single-desktop" | "start-shortcut"
        ) || name.starts_with("taskbar")
        {
            add(&mut base, name);
        }
    }
    if base.is_empty() && o.explicit_scope {
        base.push("none".into());
    }
    base
}

pub(crate) fn prepare(o: &mut Options, legacy: bool, installed: bool) -> Result<()> {
    if legacy {
        if o.explicit_scope || !o.base.is_empty() {
            return Err(
                "RC2 migration retains its installed base selection. Omit --modules.".into(),
            );
        }
    } else {
        if !installed && (!o.explicit_scope || o.base.iter().any(|s| s == "core")) {
            // A full installation includes these; they remain optional and removable.
            for (at, name) in ["single-desktop", "clipboard"].into_iter().enumerate() {
                if !o.extras.iter().any(|s| s == name) {
                    o.extras.insert(at.min(o.extras.len()), name.into());
                }
            }
        }
        o.base = scope(o, installed);
    }
    Ok(())
}

fn choose(o: &mut Options, name: &str, with: bool) -> Result<()> {
    if BASE.contains(&name) {
        if with && !matches!(name, "wallpaper" | "display" | "input-settings") {
            return Err(format!("Use --modules to select a base module: {name}").into());
        }
        add(&mut o.base, name);
    } else if OPTIONAL.contains(&name) {
        add(&mut o.extras, name);
    } else {
        return Err(format!("Unsupported module: {name}").into());
    }
    Ok(())
}

pub(crate) fn parse(argv: &[String]) -> Result<Options> {
    let mut iter = argv.iter().skip(1).map(String::as_str).peekable();
    let exe = Path::new(argv.first().ok_or("Missing program")?)
        .file_name()
        .and_then(|n| n.to_str());
    let command = match exe {
        Some("doroshell-update") => "update",
        Some("doroshell-remove") => "remove",
        _ if iter.peek().is_some_and(|a| !a.starts_with('-')) => iter.next().unwrap(),
        _ => "bootstrap",
    };
    let action = match command {
        "bootstrap" => "plan",
        "update" => "apply",
        "remove" | "repair" | "rollback" => command,
        _ => return Err(format!("Unknown maintenance command: {command}").into()),
    };
    let mut o = Options {
        action: action.into(),
        packages: true,
        home: env::var_os("HOME").unwrap_or_default().into(),
        ..Options::default()
    };
    let (mut mode, mut removing) = (false, false);
    while let Some(key) = iter.next() {
        let mut value = || {
            iter.next()
                .filter(|s| !s.is_empty() && !s.starts_with('-'))
                .ok_or_else(|| format!("Missing value for {key}"))
        };
        match key {
            "--apply" | "--plan" | "--recover" | "--prerequisites" => {
                if mode || matches!(command, "remove" | "repair" | "rollback") {
                    return Err("Conflicting actions".into());
                }
                mode = true;
                o.action = key[2..].into();
            }
            "--remove" if command == "bootstrap" => removing = true,
            "--channel" if o.channel.is_empty() => o.channel = value()?.into(),
            "--ref" if o.r#ref.is_empty() => o.r#ref = value()?.into(),
            "--rc2-revision" if command == "bootstrap" && o.rc2_revision.is_empty() => {
                o.rc2_revision = value()?.into();
                if !revision(&o.rc2_revision) {
                    return Err("Invalid RC2 revision".into());
                }
            }
            "--kind" => o.kind = value()?.into(),
            "--current" => o.current = value()?.into(),
            "--home" => o.home = value()?.into(),
            "--panel" => o.panel = value()?.into(),
            "--with" => choose(&mut o, value()?, true)?,
            "--modules" => {
                if !iter.peek().is_some_and(|s| !s.starts_with('-')) {
                    return Err("--modules requires at least one module name".into());
                }
                o.explicit_scope = true;
                while let Some(name) = iter.next_if(|s| !s.starts_with('-')) {
                    choose(&mut o, name, false)?;
                }
            }
            "--force" => o.force = true,
            "--no-packages" => o.packages = false,
            "--help" | "-h" => o.action = "help".into(),
            _ => return Err(format!("Unsupported or repeated option: {key}").into()),
        }
    }
    if removing {
        o.action = match o.action.as_str() {
            "apply" => "remove",
            "plan" => "plan-remove",
            _ => return Err("Conflicting removal action".into()),
        }
        .into();
    }
    if !o.rc2_revision.is_empty() && !o.r#ref.is_empty() {
        if o.rc2_revision != o.r#ref {
            return Err("Conflicting RC2 release revision".into());
        }
        o.r#ref.clear();
    }
    if !matches!(o.channel.as_str(), "" | "stable" | "development") {
        return Err("Invalid channel".into());
    }
    if !o.r#ref.is_empty() && (!valid_ref(&o.r#ref) || o.channel == "stable") {
        return Err("Invalid revision or stable override".into());
    }
    if !o.panel.is_empty()
        && (!panel_valid(&o.panel) || !matches!(o.action.as_str(), "apply" | "plan"))
    {
        return Err("Invalid panel selection".into());
    }
    if (!o.extras.is_empty() || !o.base.is_empty())
        && !matches!(o.action.as_str(), "apply" | "plan")
        && !(o.explicit_scope && matches!(o.action.as_str(), "remove" | "plan-remove"))
    {
        return Err("Invalid action for selected modules".into());
    }
    if o.action == "repair" {
        if !matches!(o.kind.as_str(), "desktop" | "input" | "panel")
            || !o.current.is_absolute()
            || !o.r#ref.is_empty()
            || !o.channel.is_empty()
            || !o.panel.is_empty()
        {
            return Err("Invalid repair selection".into());
        }
    } else if !o.kind.is_empty() || !o.current.as_os_str().is_empty() || o.force {
        return Err("Repair options require repair".into());
    }
    Ok(o)
}
