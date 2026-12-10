// SPDX-License-Identifier: GPL-2.0-or-later
use crate::{b64, xfwm4, Res};
use std::collections::BTreeMap;
use std::path::Path;

pub const PRESETS: [&str; 4] = ["windows", "polar", "heretic", "spring"];
pub const WM_THEME: &str = "DoroShell";

#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub path: String,
    pub kind: &'static str,
    pub section: String,
    pub key: String,
    pub desired: String,
}

pub type Palette = BTreeMap<String, String>;

pub fn palette(preset: &str) -> Res<Palette> {
    let row = match preset {
        "windows" => "#fff5fb #f4dce9 #351329 #715064 #934369 #edafd2 #773353 #b9799e #a2748a",
        "polar" => "#f4fbff #dceef9 #14324a #46647a #28618d #a8d5f4 #244f73 #7aa7c5 #67849e",
        "heretic" => "#181818 #221a1a #f2f2f2 #b4b4b4 #ef4444 #b91c1c #260000 #8b0000 #3a1010",
        "spring" => "#fffdf0 #e6edd0 #243b23 #53694d #466e37 #c0d89c #3c5a30 #849b64 #728869",
        _ => return Err("Choose windows, polar, heretic or spring.".into()),
    };
    Ok(colours(row))
}

fn colours(row: &str) -> Palette {
    let roles = "base window ink muted accent selection side edge tray";
    let mut p = Palette::new();
    for (role, color) in roles.split(' ').zip(row.split(' ')) {
        let [r, g, b] = rgb(color);
        p.insert(role.into(), color.into());
        p.insert(format!("{role}RGB"), format!("{r},{g},{b}"));
    }
    p
}

pub fn rgb(color: &str) -> [u8; 3] {
    [1, 3, 5].map(|i| u8::from_str_radix(&color[i..i + 2], 16).expect("palette colour"))
}

fn template(file: &str) -> &'static str {
    match file {
        "start-theme-glass.qss" => include_str!("../templates/start-theme-glass.qss"),
        "panel-theme-glass.qss" => include_str!("../templates/panel-theme-glass.qss"),
        "scheme.colors" => include_str!("../templates/scheme.colors"),
        "kate.json" => include_str!("../templates/kate.json"),
        "xfwm4-themerc" => include_str!("../templates/xfwm4-themerc"),
        _ => unreachable!("theme template {file}"),
    }
}

fn render(file: &str, mut p: Palette, glass: bool) -> String {
    for (name, key, alpha) in [
        ("frame_top", "window", "ed"),
        ("frame_accent", "selection", "e0"),
        ("place_side", "side", "ed"),
        ("surface", "window", "f0"),
        ("shine", "selection", "f0"),
    ] {
        let shaded = if glass { format!("#{alpha}{}", &p[key][1..]) } else { p[key].clone() };
        p.insert(name.into(), shaded);
    }
    aero(&mut p, glass);
    let mut text = template(file).to_string();
    for (key, value) in &p {
        text = text.replace(&format!("@{key}@"), value);
    }
    // Existing RC2 receipts compare the entire stylesheet, including the
    // indentation after its final newline.
    if file.ends_with(".qss") {
        text += "    ";
    }
    text
}

fn mix(a: &str, b: &str, t: f32) -> String {
    let (a, b) = (rgb(a), rgb(b));
    let c = |i: usize| (f32::from(a[i]) * (1.0 - t) + f32::from(b[i]) * t).round() as u8;
    format!("#{:02x}{:02x}{:02x}", c(0), c(1), c(2))
}

/// Aero glass shades of a preset for the taskbar and the Start orb: a dark glossy bar shaded
/// from the selection to the side colour, and a sphere lit from above. The `glass` variant
/// lets the compositor show through the bar.
fn aero(p: &mut Palette, glass: bool) {
    let (white, black) = ("#ffffff", "#000000");
    let (top, mid, bottom) = (mix(&p["selection"], &p["side"], 0.6), mix(&p["side"], &p["selection"], 0.1), mix(&p["side"], black, 0.4));
    let glow = mix(&p["accent"], white, 0.5);
    let orb = [mix(&glow, white, 0.4), mix(&p["accent"], &p["selection"], 0.5), mix(&p["selection"], &p["side"], 0.6), mix(&p["side"], black, 0.1)];
    let alpha = if glass { "#d8" } else { "#" };
    for (name, color) in [
        ("bar_gloss", mix(&top, white, 0.18)),
        ("bar_shine", mix(&mix(&top, &mid, 0.92), white, 0.03)),
        ("bar_top", mix(&top, &mid, 0.94)),
        ("bar_mid", mid),
        ("bar_bottom", bottom),
    ] {
        p.insert(name.into(), format!("{alpha}{}", &color[1..]));
    }
    p.insert("bar_edge".into(), mix(&top, &glow, 0.55));
    p.insert("bar_ink".into(), mix(white, &p["accent"], 0.04));
    let [r, g, b] = rgb(&glow);
    p.insert("glowRGB".into(), format!("{r},{g},{b}"));
    for (state, tint, t) in [("orb", white, 0.0), ("orb_hover", white, 0.18), ("orb_down", black, 0.3)] {
        for (i, color) in orb.iter().enumerate() {
            p.insert(format!("{state}{i}"), mix(color, tint, t));
        }
    }
}

/// Every managed file and setting for a preset; `scale` sizes the Xfwm4 frame (1.0 = 100%).
pub fn edits(preset: &str, scale: f32) -> Res<Vec<Edit>> {
    edits_with(preset, scale, false)
}

/// Application interiors under a light shell when applications are dark: Breeze Dark's surfaces,
/// with the preset's accent as the selection.
fn dark_interiors(p: &Palette) -> Palette {
    let mut d = colours("#1b1e20 #2a2e32 #fcfcfc #a1a9b1 #3daee9 #3daee9 #1b1e20 #4d4d4d #2a2e32");
    for (to, from) in [("selection", "accent"), ("selectionRGB", "accentRGB")] {
        d.insert(to.into(), p[from].clone());
    }
    d
}

/// `dark_apps` gives a light preset dark application interiors; the shell keeps the preset's colours.
pub fn edits_with(preset: &str, scale: f32, dark_apps: bool) -> Res<Vec<Edit>> {
    let p = palette(preset)?;
    let apps = if dark_apps && preset != "heretic" { dark_interiors(&p) } else { p.clone() };
    let mut all = Vec::new();
    let mut file = |name: String, bytes: &[u8]| {
        all.push(Edit { path: name, kind: "file", section: String::new(), key: String::new(), desired: b64(bytes) })
    };
    for prefix in ["start-theme", "panel-theme"] {
        for glass in [false, true] {
            let suffix = if glass { "-glass.qss" } else { ".qss" };
            let source = format!("{prefix}-glass.qss");
            file(format!(".config/doroshell/{prefix}{suffix}"), render(&source, p.clone(), glass).as_bytes());
        }
    }
    file(".local/share/color-schemes/DoroShell.colors".into(), render("scheme.colors", apps.clone(), false).as_bytes());
    file(
        ".local/share/org.kde.syntax-highlighting/themes/doroshell.theme".into(),
        render("kate.json", apps.clone(), false).as_bytes(),
    );
    let dir = format!(".local/share/themes/{WM_THEME}/xfwm4/");
    file(format!("{dir}themerc"), render("xfwm4-themerc", p.clone(), false).as_bytes());
    for (name, bytes) in xfwm4::pixmaps(&p, scale) {
        file(format!("{dir}{name}.xpm"), &bytes);
    }
    let mut ini = |path: &str, section: &str, key: &str, value: &str| {
        all.push(Edit {
            path: format!(".config/{path}"),
            kind: "ini",
            section: section.into(),
            key: key.into(),
            desired: value.into(),
        })
    };
    ini("doroshell/theme.conf", "Theme", "name", preset);
    for app in ["katerc", "dolphinrc"] {
        ini(app, "UiSettings", "ColorScheme", "DoroShell");
        ini(app, "KDE", "widgetStyle", "Fusion");
    }
    ini("katerc", "KTextEditor Renderer", "Color Theme", "DoroShell");
    ini("katerc", "KTextEditor Renderer", "Auto Color Theme Selection", "false");
    for (key, role) in [
        ("base_color", "base"),
        ("window_color", "window"),
        ("text_color", "ink"),
        ("window_text_color", "ink"),
        ("highlight_color", "selection"),
        ("highlighted_text_color", "ink"),
        ("link_color", "accent"),
        ("link_visited_color", "muted"),
        ("tooltip_base_color", "base"),
        ("tooltip_text_color", "ink"),
    ] {
        ini("lxqt/lxqt.conf", "Palette", key, &apps[role]);
    }
    ini("lxqt/lxqt.conf", "Qt", "style", "Fusion");
    ini("lxqt/lxqt.conf", "General", "icon_theme", if preset == "heretic" { "breeze-dark" } else { "breeze" });
    ini("lxqt/lxqt.conf", "General", "icon_follow_color_scheme", "false");
    Ok(all)
}

pub fn generate(preset: &str, destination: &str) -> Res<()> {
    let plan = edits(preset, 1.0)?;
    let root = std::path::absolute(destination).map_err(|_| "Choose a new output directory.")?;
    if root.symlink_metadata().is_ok() {
        return Err("Choose a new output directory.".into());
    }
    std::fs::create_dir(&root).map_err(|_| "Cannot create theme output directory.")?;
    for e in plan.iter().filter(|e| e.kind == "file") {
        let file = root.join(&e.path);
        std::fs::create_dir_all(file.parent().unwrap_or(Path::new("/")))
            .map_err(|_| "Cannot create theme output path.")?;
        let bytes = crate::unb64(&e.desired).ok_or("Invalid saved theme file.")?;
        std::fs::write(&file, bytes).map_err(|_| format!("Cannot write {}", file.display()))?;
    }
    Ok(())
}
