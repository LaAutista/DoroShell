// SPDX-License-Identifier: GPL-2.0-or-later
use crate::{files::*, xfconf};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Read, os::unix::fs::PermissionsExt, path::Path};

pub const SESSION: &str = ".config/lxqt/session.conf";
pub const KEYS: &str = ".config/lxqt/globalkeyshortcuts.conf";
pub const OLD_RC: &str = ".config/openbox/rc.xml";
pub const OLD_SNAP: &str = ".config/autostart/doroshell-snap.desktop";
pub const WM_LAUNCHER: &str = ".local/share/doroshell/xfwm-launch/doroshell-xfwm4";
pub const WM_LOGIN: &str = ".config/autostart/doroshell-xfwm-settings.desktop";
pub fn wm_props(workspace: bool) -> &'static [(&'static str, &'static str, &'static str)] {
    const PROPS: [(&str, &str, &str); 3] = [
        ("/general/use_compositing", "bool", "false"),
        ("/general/tile_on_move", "bool", "true"),
        ("/general/workspace_count", "int", "1"),
    ];
    if workspace {
        &PROPS
    } else {
        &PROPS[..2]
    }
}
const RECENT: &str = ".config/autostart/doroshell-recent-programs.desktop";
pub const UPDATE_COMMAND: &str = ".local/bin/doroshell-update";
pub const REMOVE_COMMAND: &str = ".local/bin/doroshell-remove";
pub const MIGRATION_COMMANDS: &[(&str, &str)] = &[
    (UPDATE_COMMAND, "migration-update"),
    (REMOVE_COMMAND, "migration-remove"),
];
pub const DISPLAY_LOGIN: &str = ".config/autostart/doroshell-display-restore.desktop";
pub const DESKTOP: &str = ".config/autostart/lxqt-desktop.desktop";
const INPUT_AUTO: &str = ".config/autostart/doroshell-input-defaults.desktop";
#[derive(Clone, Copy)]
pub struct Entry {
    pub name: &'static str,
    exe: &'static str,
    title: &'static str,
    icon: &'static str,
    category: &'static str,
    option: &'static str,
}
impl Entry {
    pub fn key(&self) -> String {
        if self.name.starts_with(".config/") || self.name.starts_with(".local/") {
            self.name.to_owned()
        } else {
            format!(".local/share/applications/{}.desktop", self.name)
        }
    }
}
const fn ent(
    name: &'static str,
    exe: &'static str,
    title: &'static str,
    icon: &'static str,
    category: &'static str,
    option: &'static str,
) -> Entry {
    Entry {
        name,
        exe,
        title,
        icon,
        category,
        option,
    }
}
const START: Entry = ent(
    "lxqt-comfort",
    "doroshell-start",
    "DoroShell Start",
    "start-here",
    "Utility",
    "",
);
const NETWORK: Entry = ent(
    "doroshell-network",
    "doroshell-network",
    "Wi-Fi & Network",
    "network-wireless",
    "Network",
    "",
);
pub fn network_entry(home: &Path, bin: &Path) -> Result<Value> {
    desired(NETWORK, home, bin, &absent(), false)
}
const SETTINGS: Entry = ent(
    "doroshell-settings",
    "doroshell-settings",
    "DoroShell Settings",
    "preferences-desktop",
    "Settings",
    "",
);
const CLIP: Entry = ent(
    "doroshell-clipboard",
    "doroshell-clipboard",
    "DoroClipboard",
    "edit-paste",
    "Utility",
    " --show",
);
const CAP: Entry = ent(
    "doroshell-screenshot",
    "doroshell-screenshot",
    "DoroShell Screenshot",
    "camera-photo",
    "Utility",
    "",
);
const REC: Entry = ent(
    RECENT,
    "doroshell-start",
    "DoroShell recent programs",
    "",
    "",
    " --background",
);
const DISPLAY: Entry = ent(
    DISPLAY_LOGIN,
    "doroshell-display",
    "DoroShell saved display settings",
    "",
    "",
    " restore",
);
const BIND: Entry = ent(KEYS, "doroshell-start", "", "", "", "");
const WM: [Entry; 4] = [
    ent(WM_LAUNCHER, "", "", "", "", ""),
    ent(SESSION, "", "", "", "", ""),
    ent(xfconf::FILE, "", "", "", "", ""),
    ent(
        WM_LOGIN,
        "doroshell-setup",
        "DoroShell window manager settings",
        "",
        "",
        " --wm-login",
    ),
];
pub fn entries(scope: &str) -> Result<Vec<Entry>> {
    Ok(match scope {
        "launchers" => vec![START, NETWORK, SETTINGS, CLIP, CAP],
        "menu-entries" => vec![START, NETWORK, SETTINGS],
        "clipboard-entry" => vec![CLIP],
        "screenshot-entry" => vec![CAP],
        "recent" => vec![REC],
        "snap" | "wm" => WM.to_vec(),
        "session" => [&WM[..], &[BIND, REC]].concat(),
        "print-key" => vec![Entry {
            exe: "doroshell-screenshot",
            option: "print-only",
            ..BIND
        }],
        "start-key" => vec![Entry {
            option: "start-only",
            ..BIND
        }],
        "desktop" => vec![ent(DESKTOP, "doroshell-desktop", "", "", "", ""), DISPLAY],
        "display-restore" => vec![DISPLAY],
        crate::appearance_upgrade::SCOPE => vec![ent(
            crate::appearance_upgrade::ENTRY,
            "doroshell-setup",
            "Apply saved application appearance",
            "",
            "",
            " --appearance-login",
        )],
        "migration-update" => vec![ent(
            UPDATE_COMMAND,
            "doroshell-maintenance",
            "",
            "",
            "",
            "update",
        )],
        "migration-remove" => vec![ent(
            REMOVE_COMMAND,
            "doroshell-maintenance",
            "",
            "",
            "",
            "remove",
        )],
        "input" => vec![
            ent(
                "lxqt-config-input",
                "doroshell-config-input",
                "Keyboard and Mouse Settings",
                "preferences-desktop-peripherals",
                "Settings",
                "",
            ),
            ent(
                INPUT_AUTO,
                "doroshell-input-preferences",
                "DoroShell mouse defaults",
                "",
                "",
                " --first-login",
            ),
        ],
        _ => return Err(format!("Unknown setup group: {scope}").into()),
    })
}
pub fn old_names(scope: &str) -> Vec<String> {
    let mut k = match scope {
        "desktop" => vec![DESKTOP],
        "snap" => vec![OLD_RC, OLD_SNAP],
        "session" => vec![OLD_RC, KEYS, OLD_SNAP, RECENT],
        _ => vec![],
    };
    k.sort_unstable();
    k.into_iter().map(str::to_owned).collect()
}
pub fn utf8(bytes: &[u8]) -> Result<&str> {
    let s = std::str::from_utf8(bytes)?;
    if s.contains('\0') {
        return Err("Unsupported configuration encoding".into());
    }
    Ok(s)
}
fn executable(path: &Path) -> Result<&str> {
    if !path.is_file() || path.metadata()?.permissions().mode() & 0o111 == 0 {
        return Err(format!("Missing installed executable: {}", path.display()).into());
    }
    path.to_str()
        .ok_or_else(|| "Unrepresentable desktop executable path".into())
}
fn sections(lines: &[&str]) -> Result<Vec<(usize, usize, String)>> {
    let mut secs: Vec<(usize, usize, String)> = vec![];
    for (i, line) in lines.iter().enumerate() {
        let s = line.trim();
        if s.starts_with('[') {
            let label = s.strip_suffix(']').ok_or("Malformed LXQt section")?;
            if let Some(last) = secs.last_mut() {
                last.1 = i;
            }
            secs.push((i, lines.len(), label[1..].to_owned()));
        }
    }
    Ok(secs)
}
fn decode(s: &str) -> String {
    let mut out = vec![];
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(a), Some(c)) = (
                (b[i + 1] as char).to_digit(16),
                (b[i + 2] as char).to_digit(16),
            ) {
                out.push((a * 16 + c) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
fn shortcuts(base: &str, start: Option<&str>, capture: Option<&str>) -> Result<String> {
    let nl = if base.contains("\r\n") { "\r\n" } else { "\n" };
    let orig: Vec<_> = base.split(nl).collect();
    let secs = sections(&orig)?;
    let mut lines: Vec<Option<String>> = orig.iter().map(|s| Some(s.to_string())).collect();
    for (key, app, label, new) in [
        ("Alt+F1", start, "Start", "Alt%2BF1.1"),
        ("Print", capture, "screenshot", "Print.1"),
    ] {
        let Some(app) = app else { continue };
        if !Path::new(app).is_absolute() || app.chars().any(|c| c < ' ') {
            return Err("Invalid executable path for LXQt shortcut".into());
        }
        let cmd = app.replace('\\', "\\\\").replace('"', "\\\"");
        let mut found = None;
        for (first, last, name) in &secs {
            let lower = decode(name).to_ascii_lowercase();
            let key = key.to_ascii_lowercase();
            if lower == key || lower.starts_with(&(key.clone() + ".")) {
                let number = lower.strip_prefix(&(key + ".")).unwrap_or("");
                if number.is_empty()
                    || number.starts_with('0')
                    || !number.bytes().all(|b| b.is_ascii_digit())
                    || found.is_some()
                {
                    return Err("Ambiguous LXQt shortcut".into());
                }
                found = Some((*first, *last, name));
            }
        }
        let block = |name: &str| {
            format!("[{name}]{nl}Comment=DoroShell {label}{nl}Enabled=true{nl}Exec=\"{cmd}\"")
        };
        if let Some((first, last, name)) = found {
            let mut fields = BTreeMap::new();
            for i in first + 1..last {
                let l = orig[i].trim();
                if l.is_empty() || l.starts_with([';', '#']) {
                    continue;
                }
                let (k, v) = l.split_once('=').ok_or("Invalid shortcut setting")?;
                if !matches!(k, "path" | "Comment" | "Enabled" | "Exec")
                    || fields.insert(k, v).is_some()
                {
                    return Err(format!("Unrecognized shortcut setting for {key}").into());
                }
                lines[i] = None;
            }
            let stock = if key == "Print" {
                fields.get("Exec") == Some(&"screengrab, -f") && !fields.contains_key("path")
            } else {
                fields.get("path") == Some(&"/panel/fancymenu/show_hide")
                    && !fields.contains_key("Exec")
            };
            if !stock || fields.get("Enabled").is_some_and(|v| *v != "true") {
                return Err(format!("Personal {key} shortcut preserved").into());
            }
            lines[first] = Some(block(name));
        } else {
            lines.push(Some(block(new) + nl));
        }
    }
    Ok(lines.into_iter().flatten().collect::<Vec<_>>().join(nl))
}
fn session_lines<'a>(
    text: &'a str,
    section: &str,
    field: &str,
) -> Result<(Vec<&'a str>, Option<usize>, Option<usize>)> {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<_> = text.split(nl).collect();
    let mut group = None;
    let mut key = None;
    for (first, last, name) in sections(&lines)? {
        if name != section {
            continue;
        }
        if group.replace(first).is_some() {
            return Err(format!("Duplicate [{section}] in LXQt session settings").into());
        }
        for (i, line) in lines.iter().enumerate().take(last).skip(first + 1) {
            if line.split_once('=').is_some_and(|(k, _)| k.trim() == field)
                && key.replace(i).is_some()
            {
                return Err(format!("Duplicate LXQt setting {section}/{field}").into());
            }
        }
    }
    Ok((lines, group, key))
}
fn session_value(text: &str, section: &str, field: &str) -> Result<Option<String>> {
    let (lines, _, key) = session_lines(text, section, field)?;
    Ok(key.map(|i| lines[i].split_once('=').unwrap().1.trim().to_owned()))
}
fn with_session_value(text: &str, section: &str, field: &str, v: Option<&str>) -> Result<String> {
    let (parts, group, key) = session_lines(text, section, field)?;
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<_> = parts.into_iter().map(str::to_owned).collect();
    match (key, v) {
        (Some(i), Some(v)) => lines[i] = format!("{field}={v}"),
        (Some(i), None) => {
            lines.remove(i);
        }
        (None, Some(v)) => {
            if let Some(i) = group {
                lines.insert(i + 1, format!("{field}={v}"));
            } else {
                let sep = if text.is_empty() || text.ends_with(nl) {
                    ""
                } else {
                    nl
                };
                return Ok(format!("{text}{sep}[{section}]{nl}{field}={v}{nl}"));
            }
        }
        _ => {}
    }
    Ok(lines.join(nl))
}
// LXQt's startWm checks the first space-delimited word with findExecutable,
// then starts the entire setting as one executable. Quoting a spaced filename
// or adding command-line arguments in window_manager therefore does not work.
// Its Environment settings pass through QSettings followed by wordexp.
const PATH_PREFIX: &str = r#"\"$HOME/.local/share/doroshell/xfwm-launch\":"#;
const INHERIT_PATH: &str = r#"\"$PATH\""#;
fn path_parts(raw: &str) -> (&str, &str, &str) {
    let (open, contents, close) =
        if let Some(v) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            ("\"", v, "\"")
        } else {
            ("", raw, "")
        };
    if let Some(v) = contents
        .strip_prefix("@ByteArray(")
        .and_then(|s| s.strip_suffix(')'))
    {
        return if open.is_empty() {
            ("@ByteArray(", v, ")")
        } else {
            ("\"@ByteArray(", v, ")\"")
        };
    }
    (open, contents, close)
}
// For a plain literal containing spaces, LXQt would keep the raw value
// after wordexp saw multiple words. Quote that suffix explicitly so the
// new HOME prefix can still expand to one correct PATH.
fn literal_spaced_path(value: &str) -> bool {
    value.contains(' ')
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || " /:._-+,=@".contains(c))
}
fn add_path(raw: Option<&str>) -> Result<String> {
    let (open, contents, close) = path_parts(raw.unwrap_or(INHERIT_PATH));
    if contents.starts_with('@') {
        return Err("Unsupported LXQt PATH encoding".into());
    }
    if contents.starts_with(PATH_PREFIX) {
        return Err("DoroShell launcher PATH already exists without its matching receipt".into());
    }
    let quote = if literal_spaced_path(contents) {
        "'"
    } else {
        ""
    };
    Ok(format!(
        "{open}{PATH_PREFIX}{quote}{contents}{quote}{close}"
    ))
}
fn remove_path(raw: Option<&str>) -> Option<String> {
    let (open, contents, close) = path_parts(raw?);
    Some(format!(
        "{open}{}{close}",
        contents.strip_prefix(PATH_PREFIX)?
    ))
}
pub fn session_used_bare_xfwm4(s: &Value) -> Result<bool> {
    Ok(session_value(&snapshot_text(s)?, "General", "window_manager")?.as_deref() == Some("xfwm4"))
}
fn session_selection(text: &str, home: &Path) -> Result<String> {
    let path = home.join(WM_LAUNCHER);
    let path = path
        .to_str()
        .ok_or("LXQt window manager path is not valid UTF-8")?;
    if path.chars().any(char::is_control) {
        return Err("Control character in LXQt window manager path".into());
    }
    if path.contains(' ') {
        if path.contains(':') {
            return Err("LXQt cannot resolve the window manager in a home containing both a space and a colon".into());
        }
        let configured = session_value(text, "Environment", "PATH")?;
        let prefixed = add_path(configured.as_deref())?;
        let text = with_session_value(text, "Environment", "PATH", Some(&prefixed))?;
        return with_session_value(&text, "General", "window_manager", Some("doroshell-xfwm4"));
    }
    let encoded = path.replace('\\', "\\\\").replace('"', "\\\"");
    let encoded = if path.contains([',', ';', '=']) {
        format!("\"{encoded}\"")
    } else {
        encoded
    };
    with_session_value(text, "General", "window_manager", Some(&encoded))
}
fn transition_path(text: &str, from: &str, to: &str) -> Result<String> {
    if !from.contains(PATH_PREFIX) && !to.contains(PATH_PREFIX) {
        return Ok(text.to_owned());
    }
    let get = |s: &str| session_value(s, "Environment", "PATH");
    let old = get(from)?;
    let new = get(to)?;
    let current = get(text)?;
    let had_prefix = remove_path(old.as_deref());
    let wants_prefix = remove_path(new.as_deref());
    let personal = remove_path(current.as_deref());
    let target = match (had_prefix, wants_prefix, personal) {
        (None, None, _) => return Ok(text.into()),
        (Some(_), Some(_), None) => {
            return Err("DoroShell's LXQt launcher PATH changed elsewhere".into())
        }
        (_, Some(_), Some(_)) => return Ok(text.into()),
        (None, Some(_), None) => Some(add_path(current.as_deref())?),
        (Some(previous), None, Some(suffix)) => {
            if suffix == previous {
                new
            } else if new
                .as_deref()
                .is_some_and(|raw| literal_spaced_path(path_parts(raw).1))
            {
                let (open, raw, close) = path_parts(&suffix);
                let contents = raw
                    .strip_prefix('\'')
                    .and_then(|s| s.strip_suffix('\''))
                    .filter(|s| literal_spaced_path(s))
                    .unwrap_or(raw);
                Some(format!("{open}{contents}{close}"))
            } else {
                Some(suffix)
            }
        }
        (Some(_), None, None) if current == new => return Ok(text.into()),
        _ => return Err("DoroShell's LXQt launcher PATH changed elsewhere".into()),
    };
    with_session_value(text, "Environment", "PATH", target.as_deref())
}
fn snapshot_text(s: &Value) -> Result<String> {
    Ok(utf8(&bytes(s)?)?.to_owned())
}
// Older versions inserted these three bindings as one block. Treat its bytes
// as the owned value. Changes to the WM theme or another XML section survive
// the switch in either direction, even if those changes followed snapping.
fn snap_block(source: &str) -> Result<Option<&str>> {
    const MARK: &str = "\n<!-- DoroShell native snapping -->\n";
    if source.is_empty() {
        return Ok(None);
    }
    let doc = roxmltree::Document::parse(source)?;
    if doc.root_element().tag_name().name() != "openbox_config" {
        return Err("Unsupported Openbox document".into());
    }
    let Some(at) = source.find(MARK) else {
        return Ok(None);
    };
    if source[at + MARK.len()..].contains(MARK) {
        return Err("Duplicate DoroShell snapping block".into());
    }
    let mut end = at + MARK.len();
    for k in ["Left", "Right", "Down"] {
        let line = source[end..]
            .split_inclusive('\n')
            .next()
            .ok_or("Incomplete DoroShell snapping block")?;
        if !line.starts_with(&format!(
            "<keybind key=\"W-{k}\"><action name=\"Execute\"><command>"
        )) || !line.ends_with("</command></action></keybind>\n")
        {
            return Err("Edited DoroShell snap binding".into());
        }
        end += line.len();
    }
    Ok(Some(&source[at..end]))
}
fn edit_old_rc(current: &str, from: &str, to: &str) -> Result<String> {
    let now = snap_block(current)?;
    let dest = snap_block(to)?;
    if now == dest {
        return Ok(current.to_owned());
    }
    if now != snap_block(from)? {
        return Err("Edited DoroShell snap binding".into());
    }
    let mut out = if let Some(block) = now {
        current.replacen(block, "", 1)
    } else {
        current.to_owned()
    };
    if let Some(block) = dest {
        let doc = roxmltree::Document::parse(&out)?;
        if doc
            .descendants()
            .filter(|n| n.tag_name().name() == "keyboard")
            .count()
            != 1
            || doc
                .descendants()
                .filter_map(|n| n.attribute("key"))
                .flat_map(str::split_whitespace)
                .any(|s| {
                    ["W-Left", "W-Right", "W-Down"]
                        .iter()
                        .any(|k| s.eq_ignore_ascii_case(k))
                })
        {
            return Err("Personal Openbox bindings would conflict with RC2".into());
        }
        let index = out
            .find("</keyboard>")
            .ok_or("Missing Openbox keyboard section")?;
        out.insert_str(index, block);
    }
    Ok(out)
}
// Only the Print and Start groups can belong to this receipt. Other owners
// (including the file manager) may have changed the same LXQt file since.
fn shortcut_group<'a>(text: &'a str, key: &str) -> Result<Option<(usize, &'a str)>> {
    let lines: Vec<_> = text.split_inclusive('\n').collect();
    let mut group = None;
    for (start, end, name) in sections(&lines)? {
        let name = decode(&name);
        if !name
            .split('.')
            .next()
            .unwrap_or("")
            .eq_ignore_ascii_case(key)
        {
            continue;
        }
        if group.is_some() {
            return Err(format!("Ambiguous LXQt shortcut: {key}").into());
        }
        let pos: usize = lines[..start].iter().map(|l| l.len()).sum();
        let size: usize = lines[start..end].iter().map(|l| l.len()).sum();
        group = Some((pos, text[pos..pos + size].trim_end_matches(['\r', '\n'])));
    }
    Ok(group)
}
fn same_shortcut(a: Option<&str>, b: Option<&str>) -> bool {
    if a == b {
        return true;
    }
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    // lxqt-globalkeysd renumbers sections and QSettings drops optional quotes around
    // single Exec values. Quotes protecting a comma in a QStringList are significant.
    fn command(line: &str) -> Option<&str> {
        let raw = line.strip_prefix("Exec=")?;
        if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            if !inner.contains([',', ';', '=', '"', '\\']) && inner.trim() == inner {
                return Some(inner);
            }
        }
        Some(raw)
    }
    let same = |left: &&str, right: &&str| {
        left == right || command(left).is_some_and(|v| command(right) == Some(v))
    };
    let left: Vec<_> = a.lines().skip(1).collect();
    let right: Vec<_> = b.lines().skip(1).collect();
    left.len() == right.len() && left.iter().zip(&right).all(|(l, r)| same(l, r))
}
fn transition_shortcuts(
    current: &str,
    from: &str,
    to: &str,
    original: &str,
    installed: &str,
) -> Result<String> {
    let mut result = current.to_owned();
    for (key, label) in [
        ("Print", "Comment=DoroShell screenshot"),
        ("Alt+F1", "Comment=DoroShell Start"),
    ] {
        let registered = shortcut_group(installed, key)?.map(|(_, s)| s);
        if !registered.is_some_and(|s| s.lines().any(|line| line == label))
            || same_shortcut(registered, shortcut_group(original, key)?.map(|(_, s)| s))
        {
            continue;
        }
        let source = shortcut_group(from, key)?.map(|(_, s)| s);
        let target = shortcut_group(to, key)?.map(|(_, s)| s);
        let actual = shortcut_group(&result, key)?;
        if same_shortcut(actual.map(|(_, s)| s), target) {
            continue;
        }
        if !same_shortcut(actual.map(|(_, s)| s), source) {
            return Err(format!("LXQt {key} shortcut changed elsewhere").into());
        }
        if let Some((offset, block)) = actual {
            if let Some(target) = target {
                // Keep the current numeric ID assigned by the daemon.
                let body = block.find(']').unwrap() + 1;
                result.replace_range(
                    offset + body..offset + block.len(),
                    &target[target.find(']').unwrap() + 1..],
                );
            } else {
                result.replace_range(offset..offset + block.len(), "");
            }
        } else if let Some(block) = target {
            let nl = if result.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            if !result.is_empty() && !result.ends_with('\n') {
                result.push_str(nl);
            }
            result.push_str(block);
            result.push_str(nl);
        }
    }
    Ok(result)
}
/// Personal changes to a different setting may be made by xfconfd, LXQt or another module.
pub fn transition(
    key: &str,
    current: &Value,
    from: &Value,
    to: &Value,
    workspace: bool,
    row: &Value,
) -> Result<Value> {
    if current == to || current == from {
        return Ok(to.clone());
    }
    if key == OLD_RC
        && current["exists"] == true
        && (current["mode"] == from["mode"] || current["mode"] == to["mode"] || from == &absent())
    {
        let out = edit_old_rc(
            &snapshot_text(current)?,
            &snapshot_text(from)?,
            &snapshot_text(to)?,
        )?;
        return Ok(present(
            out.as_bytes(),
            current["mode"].as_u64().unwrap() as u32,
        ));
    }
    if matches!(key, SESSION | xfconf::FILE | KEYS)
        && current["exists"] == true
        && (current["mode"] == from["mode"] || current["mode"] == to["mode"] || from == &absent())
    {
        let c = snapshot_text(current)?;
        let from = snapshot_text(from)?;
        let to = snapshot_text(to)?;
        let mut patched = c.clone();
        if key == KEYS {
            patched = transition_shortcuts(
                &c,
                &from,
                &to,
                &snapshot_text(&row["original"])?,
                &snapshot_text(&row["after"])?,
            )?;
        } else if key == SESSION {
            let value = session_value(&c, "General", "window_manager")?;
            let target = session_value(&to, "General", "window_manager")?;
            if value != target && value != session_value(&from, "General", "window_manager")? {
                return Err("Window manager selection changed elsewhere".into());
            }
            if target != value {
                patched = with_session_value(&c, "General", "window_manager", target.as_deref())?;
            }
            patched = transition_path(&patched, &from, &to)?;
        } else {
            for &(k, _, _) in wm_props(workspace) {
                let value = xfconf::property(&c, k)?;
                let target = xfconf::property(&to, k)?;
                if value != target && value != xfconf::property(&from, k)? {
                    return Err(format!("Window manager property changed elsewhere: {k}").into());
                }
                if target != value {
                    patched = xfconf::with_property(
                        &patched,
                        k,
                        target.as_ref().map_or("bool", |p| &p.0),
                        target.as_ref().map(|p| p.1.as_str()),
                    )?;
                }
            }
        }
        return Ok(present(
            patched.as_bytes(),
            current["mode"].as_u64().unwrap() as u32,
        ));
    }
    Err(format!("Launcher edited elsewhere: {key}").into())
}
pub fn desired(
    entry: Entry,
    home: &Path,
    bin: &Path,
    original: &Value,
    workspace: bool,
) -> Result<Value> {
    let mode = original["mode"].as_u64().unwrap_or(0o644) as u32;
    if entry.name == crate::appearance_upgrade::ENTRY && original != &absent() {
        return Err("Preserving existing appearance autostart".into());
    }
    if entry.name == WM_LAUNCHER {
        // GTK reads Xft.dpi at startup. Bound the optional X round trip so a failed
        // display helper cannot keep LXQt from starting its window manager.
        let display = bin.join("doroshell-display");
        let display = display
            .to_str()
            .ok_or("Unrepresentable display helper path")?
            .replace('\'', "'\\''");
        let launcher = format!("#!/bin/sh\n/usr/bin/timeout --kill-after=1 2 '{display}' restore-dpi >&2\nexec xfwm4 --compositor=off\n");
        return Ok(present(launcher.as_bytes(), 0o755));
    }
    if entry.name == SESSION {
        return Ok(present(
            session_selection(&snapshot_text(original)?, home)?.as_bytes(),
            mode,
        ));
    }
    if entry.name == xfconf::FILE {
        let mut xml = snapshot_text(original)?;
        for &(k, ty, v) in wm_props(workspace) {
            xml = xfconf::with_property(&xml, k, ty, Some(v))?;
        }
        return Ok(present(xml.as_bytes(), mode));
    }
    let ex = bin.join(entry.exe);
    let exe = executable(&ex)?;
    if matches!(entry.name, UPDATE_COMMAND | REMOVE_COMMAND) {
        if original != &absent() {
            return Err(format!("Preserving existing maintenance command: {}", entry.name).into());
        }
        let loader = bin.join("doroshell-route");
        executable(&loader)?;
        // Without an explicit channel, maintenance follows the selected runtime's release receipt.
        return Ok(present(
            &native_route(&loader, &[exe.into(), entry.option.into()])?,
            0o755,
        ));
    }
    let raw = match entry.name {
        DESKTOP => {
            const DEFAULT:&str="[Desktop Entry]\nType=Application\nName=DoroShell desktop\nOnlyShowIn=LXQt;\nX-LXQt-Module=true\nExec=pcmanfm-qt --desktop --profile=lxqt\n";
            let text = if original["exists"] == true {
                snapshot_text(original)?
            } else {
                DEFAULT.to_owned()
            };
            let mut hashes = vec![];
            for leaf in ["pcmanfm-qt", "doroshell-video-worker", "doroshell-display"] {
                let p = bin.join(leaf);
                executable(&p)?;
                let mut fd = fs::File::open(p)?;
                let mut buf = [0u8; 65536];
                let mut h = Sha256::new();
                loop {
                    let n = fd.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    h.update(&buf[..n]);
                }
                hashes.push(
                    h.finalize()
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>(),
                );
            }
            let mut main = false;
            let mut found = false;
            let mut lines = vec![];
            for line in text.split('\n') {
                let t = line.trim();
                if t.starts_with('[') {
                    main = t == "[Desktop Entry]";
                }
                if !main || !t.starts_with("Exec=") {
                    lines.push(line.to_owned());
                    continue;
                }
                let hook=t=="Exec=sh -c \"systemctl --user start plasma-dolphin.service; exec pcmanfm-qt --desktop --profile=lxqt\"";
                if found
                    || !hook
                        && !matches!(
                            t,
                            "Exec=pcmanfm-qt --desktop --profile=lxqt"
                                | "Exec=/usr/bin/pcmanfm-qt --desktop --profile=lxqt"
                        )
                {
                    return Err("Existing desktop startup command is customized".into());
                }
                found = true;
                lines.push(format!(
                    "Exec={}{} {}",
                    desktop_program(exe)?,
                    if hook { " --dolphin-service" } else { "" },
                    hashes.join(" ")
                ));
            }
            if !found {
                return Err("Existing desktop has no recognized startup command".into());
            }
            lines.join("\n")
        }
        KEYS => {
            let base = if original["exists"] == true {
                snapshot_text(original)?
            } else {
                let dirs = std::env::var_os("XDG_CONFIG_DIRS").unwrap_or_else(|| "/etc/xdg".into());
                let path = std::env::split_paths(&dirs)
                    .filter(|p| p.is_absolute())
                    .map(|p| p.join("lxqt/globalkeyshortcuts.conf"))
                    .chain([std::path::PathBuf::from(
                        "/usr/share/lxqt/globalkeyshortcuts.conf",
                    )])
                    .find(|p| p.is_file())
                    .ok_or("Cannot locate LXQt shortcut defaults")?;
                fs::read_to_string(path)?
            };
            let cap = bin.join("doroshell-screenshot");
            shortcuts(
                &base,
                if entry.option == "print-only" {
                    None
                } else {
                    Some(exe)
                },
                if entry.option == "start-only" {
                    None
                } else {
                    Some(executable(&cap)?)
                },
            )?
        }
        _ if entry.name.starts_with(".config/") => format!(
            "[Desktop Entry]\nType=Application\nName={}\nExec={}{}\nOnlyShowIn=LXQt;\n",
            entry.title,
            desktop_program(exe)?,
            entry.option
        ),
        _ => {
            let mut icon = entry.icon.to_owned();
            if entry.name == "lxqt-comfort" {
                for leaf in ["start.png", "start.svg"] {
                    if let Ok(p) = bin.join("../share/doroshell").join(leaf).canonicalize() {
                        icon = p
                            .to_str()
                            .ok_or("Invalid artwork path")?
                            .replace('\\', "\\\\");
                        break;
                    }
                }
            }
            format!("[Desktop Entry]\nType=Application\nName={}\nExec={}{}\nIcon={icon}\nTerminal=false\nCategories={};\n",entry.title,desktop_program(exe)?,entry.option,entry.category)
        }
    };
    Ok(present(
        raw.as_bytes(),
        if entry.name.starts_with(".config/") {
            mode
        } else {
            0o644
        },
    ))
}
pub fn custom_allowed(name: &str) -> bool {
    matches!(name, SESSION | xfconf::FILE | KEYS | DESKTOP)
}
