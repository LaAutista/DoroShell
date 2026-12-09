// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_settings::{icon, icon_theme, wire, Hub};
use slint::winit_030::winit::platform::x11::WindowAttributesExtX11;
use slint::ComponentHandle;
use std::process::ExitCode;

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
    if let Some(icon) = icon(&icon_theme(), &["preferences-desktop"], 48) {
        ui.set_window_icon(icon);
    }
    ui.run()?;
    Ok(ExitCode::SUCCESS)
}
