// SPDX-License-Identifier: GPL-2.0-or-later
mod appearance;
mod edits;
mod palette;
#[cfg(test)]
mod tests;
mod transaction;
mod xfwm4;

use base64::Engine;

pub type Res<T> = Result<T, String>;

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn unb64(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

fn run(args: &[&str]) -> Res<Option<String>> {
    let home = || -> Res<String> {
        let home = std::env::var("HOME").map_err(|_| "Unsafe home directory.")?;
        transaction::layout(&home, std::env::var("XDG_CONFIG_HOME").ok().as_deref())?;
        Ok(home)
    };
    // "--apply PRESET --apps MODE": save the application appearance and apply both in one pass.
    let (args, apps) = match args {
        ["--apply", _, "--apps", mode @ ("dark" | "light")] => (&args[..2], Some(*mode == "dark")),
        _ => (args, None),
    };
    let gsettings = |h: &str| appearance::GSettings(h.to_string());
    Ok(Some(match args {
        ["--list"] => palette::PRESETS.join("\n"),
        ["--palettes"] => {
            let mut all = serde_json::Map::new();
            for preset in palette::PRESETS {
                let roles = palette::palette(preset)?.into_iter().filter(|(role, _)| !role.ends_with("RGB"));
                all.insert(preset.into(), roles.map(|(role, colour)| (role, serde_json::Value::String(colour))).collect());
            }
            serde_json::Value::Object(all).to_string()
        }
        ["--status"] => transaction::status(&home()?)?.to_string(),
        ["--generate", preset, destination] => {
            palette::generate(preset, destination)?;
            return Ok(Some(String::new()));
        }
        ["--plan" | "--apply" | "--restore", ..] if args.len() == if args[0] == "--restore" { 1 } else { 2 } => {
            let h = home()?;
            let (preview, restore) = (args[0] == "--plan", args[0] == "--restore");
            let preset = args.get(1).copied().unwrap_or("windows");
            palette::palette(preset)?; // an unknown preset changes nothing, not even the saved choice
            if preview {
                return Ok(Some(transaction::change(&h, preset, true, false, &transaction::Xfconf(h.clone()))?.join("\n")));
            }
            // One lock over the choice, the theme and the application appearance: no other run can interleave.
            let lock = transaction::lock(&h)?;
            if let Some(dark) = apps {
                appearance::choose_locked(&h, dark)?;
            }
            let mut out = transaction::change_locked(&h, preset, false, restore, &transaction::Xfconf(h.clone()))?;
            // Heretic is a dark desktop whatever the application preference says.
            let dark = !restore && (preset == "heretic" || appearance::dark_apps(&h));
            let (lines, complete) = appearance::sync_locked(&h, dark, &gsettings(&h))?;
            out.extend(lines);
            drop(lock);
            if out.iter().any(|name| name.contains("panel-theme")) {
                transaction::restart_panel(&h);
            }
            // Asked for explicitly, an appearance that could not be completed is a failure to report.
            if apps.is_some() && !complete {
                return Err(out.join("\n"));
            }
            out.join("\n")
        }
        ["--frame"] => {
            // The login and scale-change refresh: the managed theme redrawn at the saved scale. The
            // application appearance (GTK files, colour scheme) is left as it is.
            let h = home()?;
            let status = transaction::status(&h)?;
            if status["managed"] != true || status["pending"] != false {
                return Ok(Some(String::new()));
            }
            let preset = status["preset"].as_str().unwrap_or("windows").to_string();
            let out = transaction::change(&h, &preset, false, false, &transaction::Xfconf(h.clone()))?;
            if out.iter().any(|name| name.contains("panel-theme")) {
                transaction::restart_panel(&h);
            }
            out.join("\n")
        }
        ["--apps", mode @ ("dark" | "light")] => {
            let h = home()?;
            let lock = transaction::lock(&h)?;
            appearance::choose_locked(&h, *mode == "dark")?;
            let status = transaction::status(&h)?;
            let managed = status["managed"] == true && status["pending"] == false;
            let preset = status["preset"].as_str().unwrap_or("windows").to_string();
            let mut out = if managed { transaction::change_locked(&h, &preset, false, false, &transaction::Xfconf(h.clone()))? } else { Vec::new() };
            let dark = *mode == "dark" || (managed && preset == "heretic");
            let (lines, complete) = appearance::sync_locked(&h, dark, &gsettings(&h))?;
            out.extend(lines);
            drop(lock);
            if out.iter().any(|name| name.contains("panel-theme")) {
                transaction::restart_panel(&h);
            }
            if !complete {
                return Err(out.join("\n"));
            }
            out.join("\n")
        }
        _ => return Ok(None),
    }))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    std::process::exit(match run(&args) {
        Ok(Some(out)) => {
            if args[0] != "--generate" {
                println!("{out}");
            }
            0
        }
        Ok(None) => {
            eprintln!("Use --list, --palettes, --status, --plan PRESET, --apply PRESET [--apps dark|light], --frame, --restore, --apps dark|light or --generate PRESET NEW_DIRECTORY.");
            2
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    });
}
