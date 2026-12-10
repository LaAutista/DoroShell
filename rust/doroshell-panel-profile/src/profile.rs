// SPDX-License-Identifier: GPL-2.0-or-later
use crate::ini::{encoded, scalar, string_list, Ini};
use doroshell_setup::files::Result;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{c_char, c_void, CStr, CString},
    path::Path,
};

#[link(name = "gio-2.0")]
extern "C" {
    fn g_desktop_app_info_new_from_filename(path: *const c_char) -> *mut c_void;
    fn g_desktop_app_info_get_startup_wm_class(app: *mut c_void) -> *const c_char;
}
#[link(name = "glib-2.0")]
extern "C" {
    fn g_utf8_casefold(s: *const c_char, len: isize) -> *mut c_char;
    fn g_free(p: *mut c_void);
}
#[link(name = "gobject-2.0")]
extern "C" {
    fn g_object_unref(o: *mut c_void);
}

fn identity(file: &str) -> Option<String> {
    let path = Path::new(file);
    if !(path.is_absolute() && path.is_file() && file.ends_with(".desktop")) {
        return None;
    }
    let name = CString::new(file).ok()?;
    unsafe {
        let app = g_desktop_app_info_new_from_filename(name.as_ptr());
        if app.is_null() {
            return None;
        }
        let class = g_desktop_app_info_get_startup_wm_class(app);
        let name = if class.is_null() {
            None
        } else {
            CStr::from_ptr(class)
                .to_str()
                .ok()
                .filter(|s| !s.is_empty())
        }
        .or_else(|| path.file_stem()?.to_str())
        .and_then(|s| {
            let folded = g_utf8_casefold(s.as_ptr().cast(), s.len().try_into().ok()?);
            if folded.is_null() {
                return None;
            }
            let result = CStr::from_ptr(folded).to_str().ok().map(str::to_owned);
            g_free(folded.cast());
            result
        });
        g_object_unref(app);
        name
    }
}
pub fn panel_id(s: &str) -> bool {
    s.strip_prefix("panel").is_some_and(|d| {
        d.starts_with(|c: char| ('1'..='9').contains(&c)) && d.bytes().all(|b| b.is_ascii_digit())
    })
}
fn widget_id(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}
pub fn defines_layout(data: &[u8]) -> bool {
    String::from_utf8_lossy(data)
        .lines()
        .map(str::trim)
        .any(|line| {
            line.strip_prefix('[')
                .and_then(|s| s.split_once(']'))
                .is_some_and(|(s, _)| panel_id(s))
                || line
                    .split_once('=')
                    .is_some_and(|(k, _)| k.trim_end() == "panels")
        })
}
fn kind(c: &Ini, id: &str) -> Result<String> {
    match c.raw(id, "type") {
        Some(v) => scalar(Some(v)),
        None => Ok(id.into()),
    }
}
fn merge_launchers(
    c: &Ini,
    plugins: &mut Vec<String>,
    start: &str,
    pins: &mut Vec<String>,
) -> Result<()> {
    let mut seen: BTreeSet<_> = pins.iter().filter_map(|p| identity(p)).collect();
    for id in plugins.clone() {
        if id == "doroshellStart" || kind(c, &id)? != "quicklaunch" {
            continue;
        }
        let entries: BTreeMap<_, _> = c.entries(&id).collect();
        if id == "quicklaunch"
            && entries.len() == 2
            && entries.get("type") == Some(&"quicklaunch")
            && entries.get("alignment") == Some(&"Left")
        {
            plugins.retain(|s| s != &id);
            continue;
        }
        let Some(count) = entries
            .get(r"apps\size")
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| (1..=65536).contains(n) && *n <= entries.len())
        else {
            continue;
        };
        let plain = entries.keys().all(|k| {
            matches!(*k, "type" | "alignment" | r"apps\size")
                || k.strip_prefix(r"apps\")
                    .and_then(|v| v.strip_suffix(r"\desktop"))
                    .and_then(|v| v.parse::<usize>().ok())
                    .is_some_and(|i| i >= 1 && i <= count)
        });
        if !plain {
            continue;
        }
        let mut proposed = pins.clone();
        let mut ids = seen.clone();
        let complete = (1..=count).all(|i| {
            let Ok(p) = scalar(c.raw(&id, &format!(r"apps\{i}\desktop"))) else {
                return false;
            };
            if p == start {
                return false;
            }
            if proposed.contains(&p) {
                return true;
            }
            if !identity(&p).is_some_and(|v| ids.insert(v)) {
                return false;
            }
            proposed.push(p);
            true
        });
        if complete {
            *pins = proposed;
            seen = ids;
            plugins.retain(|n| *n != id);
        }
    }
    Ok(())
}
fn create(
    c: &mut Ini,
    id: &str,
    ty: &str,
    plugins: &[String],
    other: &BTreeSet<String>,
) -> Result<String> {
    if c.has_section(id) || plugins.iter().any(|s| s == id) || other.contains(id) {
        return Err(format!("Existing widget conflicts with {id}").into());
    }
    c.set(id, "type", ty);
    Ok(id.into())
}
fn ensure(
    c: &mut Ini,
    ty: &str,
    id: &str,
    original: &BTreeMap<String, Vec<String>>,
    plugins: &mut Vec<String>,
    other: &BTreeSet<String>,
) -> Result<String> {
    if let Some(s) = original.get(ty).and_then(|s| s.first()) {
        return Ok(s.clone());
    }
    let s = create(c, id, ty, plugins, other)?;
    plugins.push(s.clone());
    Ok(s)
}
pub fn build(stock: &[u8], home: &Path, selection: Option<&str>) -> Result<Vec<u8>> {
    let mut c = Ini::parse(stock)?;
    let mut panels: Vec<String> = c
        .names()
        .filter(|s| panel_id(s))
        .map(String::from)
        .collect();
    let mut declared = string_list(Some(c.raw("", "panels").unwrap_or("panel1")))?;
    declared.sort();
    panels.sort();
    if declared != panels {
        return Err("Declared panel list differs from the panel sections".into());
    }
    if selection.is_none() && panels != ["panel1"] {
        return Err("Choose the panel to customise using --panel panelN".into());
    }
    let panel = selection.unwrap_or("panel1");
    if !panels.iter().any(|v| v == panel) {
        return Err(format!("Unknown panel: {panel}").into());
    }
    let mut other = BTreeSet::new();
    let mut other_tray = false;
    for p in panels.iter().filter(|n| *n != panel) {
        for w in string_list(c.raw(p, "plugins"))? {
            other_tray |= kind(&c, &w)? == "tray";
            other.insert(w);
        }
    }
    let mut plugins = string_list(c.raw(panel, "plugins"))?;
    let mut known = BTreeSet::new();
    let mut types: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in &plugins {
        if !widget_id(id)
            || !known.insert(id.clone())
            || other.contains(id)
            || id == "General"
            || panel_id(id)
        {
            return Err(format!("Ambiguous panel widget {id}").into());
        }
        let t = kind(&c, id)?;
        if !widget_id(&t) {
            return Err("Invalid panel plugin type".into());
        }
        types.entry(t).or_default().push(id.clone());
    }
    if plugins.is_empty() || types.contains_key("dockbarx") {
        return Err("Expected a populated LXQt panel without DockBarX".into());
    }
    for t in [
        "taskbar",
        "statusnotifier",
        "worldclock",
        "showdesktop",
        "tray",
    ] {
        if types.get(t).is_some_and(|v| v.len() > 1) {
            return Err(format!("Multiple {t} widgets require a selection").into());
        }
    }
    let start = home.join(".local/share/applications/lxqt-comfort.desktop");
    let start = start.to_str().ok_or("Invalid home path")?;
    let mut has_start = false;
    for widget in types.get("quicklaunch").into_iter().flatten() {
        let n = scalar(c.raw(widget, r"apps\size"))?
            .parse::<u32>()
            .unwrap_or(0);
        if n > 65536 {
            return Err("Invalid Quick Launch size".into());
        }
        for i in 1..=n {
            if scalar(c.raw(widget, &format!(r"apps\{i}\desktop"))).is_ok_and(|v| v == start) {
                has_start = true;
                break;
            }
        }
    }
    if !has_start {
        let name = create(&mut c, "doroshellStart", "quicklaunch", &plugins, &other)?;
        c.set(&name, "alignment", "Left");
        c.set(&name, r"apps\1\desktop", &encoded(&[start.into()]));
        c.set(&name, r"apps\size", "1");
        plugins.insert(0, name);
    }
    if types
        .get("fancymenu")
        .is_some_and(|ns| ns.iter().any(|s| s == "fancymenu"))
    {
        plugins.retain(|s| s != "fancymenu");
    }
    let task = create(&mut c, "doroshellTasks", "taskbar", &plugins, &other)?;
    if let Some(old) = types.get("taskbar").and_then(|ns| ns.first()) {
        let pos = plugins
            .iter()
            .position(|s| s == old)
            .ok_or("Expected original taskbar")?;
        plugins[pos] = task.clone();
        let old_settings: Vec<_> = c
            .entries(old)
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        for (k, v) in old_settings {
            c.set(&task, &k, &v);
        }
    } else {
        plugins.insert(1.min(plugins.len()), task.clone());
    }
    let mut pins = string_list(c.raw(&task, "doroshellPinned"))?;
    merge_launchers(&c, &mut plugins, start, &mut pins)?;
    c.set(&task, "doroshellPinned", &encoded(&pins));
    for (key, v) in [
        ("alignment", "Left"),
        ("groupingEnabled", "true"),
        ("iconByClass", "true"),
        ("showOnlyOneDesktopTasks", "false"),
        ("buttonStyle", "Icon"),
        ("buttonWidth", "52"),
    ] {
        c.set(&task, key, v);
    }
    let notifier = ensure(
        &mut c,
        "statusnotifier",
        "doroshellNotifier",
        &types,
        &mut plugins,
        &other,
    )?;
    if !types.contains_key("tray") && !other_tray {
        let bridge = create(&mut c, "doroshellLegacyTray", "tray", &plugins, &other)?;
        plugins.insert(
            plugins.iter().position(|s| s == &notifier).unwrap() + 1,
            bridge,
        );
    }
    let collapse =
        c.raw(&notifier, "hideList").is_none() && c.raw(&notifier, "autoHideList").is_none();
    for (key, v) in [
        ("alignment", "Right"),
        ("doroshellPopup", "true"),
        ("doroshellNetworkButton", "true"),
        (
            "doroshellCollapseNew",
            if collapse { "true" } else { "false" },
        ),
    ] {
        c.set(&notifier, key, v);
    }
    for id in &plugins {
        if matches!(kind(&c, id)?.as_str(), "mount" | "volume" | "tray")
            && c.raw(id, "alignment").is_none()
        {
            c.set(id, "alignment", "Right");
        }
    }
    let clock = ensure(
        &mut c,
        "worldclock",
        "doroshellClock",
        &types,
        &mut plugins,
        &other,
    )?;
    plugins.retain(|n| n != &clock);
    plugins.push(clock.clone());
    for (key, v) in [
        ("alignment", "Right"),
        ("doroshellTwoLine", "true"),
        ("formatType", "short-timeonly"),
        ("dateFormatType", "short"),
        ("showDate", "true"),
        ("datePosition", "below"),
    ] {
        c.set(&clock, key, v);
    }
    if c.raw(&clock, "customFormat").is_none() {
        c.set(&clock, "useAdvancedManualFormat", "true");
        c.set(
            &clock,
            "customFormat",
            &encoded(&["h:mm AP'<br/>'ddd, MMM d".into()]),
        );
    }
    let edge = ensure(
        &mut c,
        "showdesktop",
        "doroshellShowDesktop",
        &types,
        &mut plugins,
        &other,
    )?;
    plugins.retain(|s| s != &edge);
    plugins.push(edge.clone());
    c.set(&edge, "alignment", "Right");
    c.set(&edge, "doroshellEdge", "true");
    for id in &plugins {
        if c.raw(id, "type").is_none() {
            c.set(id, "type", id);
        }
    }
    c.set(panel, "plugins", &encoded(&plugins));
    c.set(panel, "doroshellTheme", "true");
    for (key, v) in [
        ("position", "Bottom"),
        // 32 px icons are 48 px at 150% scale, a size icon themes ship, so they stay sharp.
        ("panelSize", "46"),
        ("iconSize", "32"),
        ("lineCount", "1"),
    ] {
        if c.raw(panel, key).is_none() {
            c.set(panel, key, v);
        }
    }
    c.set("", "__userfile__", "true");
    Ok(c.render())
}
