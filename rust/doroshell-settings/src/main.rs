// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_settings::{wire, Hub};
use slint::winit_030::winit::platform::x11::WindowAttributesExtX11;
use slint::ComponentHandle;
use std::process::ExitCode;

/// The "preferences-desktop" icon of the icon theme LXQt is using.
fn icon() -> Option<slint::Image> {
    let conf = std::fs::read_to_string(gio::glib::user_config_dir().join("lxqt/lxqt.conf")).unwrap_or_default();
    let theme = conf.lines().find_map(|line| line.strip_prefix("icon_theme=")).map(str::trim).filter(|theme| !theme.is_empty()).unwrap_or("hicolor");
    slint::Image::load_from_path(&freedesktop_icons::lookup("preferences-desktop").with_size(48).with_theme(theme).find()?).ok()
}

fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let (mut help, mut positional) = (false, false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" | "--help-all" => help = true,
            "--" => positional |= args.by_ref().count() > 0,
            option if option.starts_with('-') && option.len() > 1 => {
                eprintln!("Unknown option '{}'.", option.trim_start_matches('-'));
                return Ok(ExitCode::from(1));
            }
            _ => positional = true,
        }
    }
    if help {
        println!("Usage: doroshell-settings [options]\n\nOptions:\n  -h, --help  Displays help on commandline options.");
        return Ok(ExitCode::SUCCESS);
    }
    if positional {
        return Ok(ExitCode::from(2));
    }

    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attributes| attributes.with_name("doroshell-settings", "doroshell-settings"))
        .select()?;
    let ui = Hub::new()?;
    let exe = std::env::current_exe()?;
    wire(&ui, exe.parent().ok_or("no program directory")?);
    if let Some(icon) = icon() {
        ui.set_window_icon(icon);
    }
    ui.run()?;
    Ok(ExitCode::SUCCESS)
}
