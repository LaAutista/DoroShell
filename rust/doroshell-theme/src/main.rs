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
    // "--apply PRESET --apps MODE": save the application appearance, then apply once.
    let args = match args {
        ["--apply", _, "--apps", mode @ ("dark" | "light")] => {
            appearance::choose(&home()?, *mode == "dark")?;
            &args[..2]
        }
        _ => args,
    };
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
            let mut out = transaction::change(&h, preset, preview, restore, &transaction::Xfconf(h.clone()))?;
            if !preview && out.iter().any(|name| name.contains("panel-theme")) {
                transaction::restart_panel(&h);
            }
            if !preview {
                // Heretic is a dark desktop whatever the application preference says.
                let dark = !restore && (preset == "heretic" || appearance::dark_apps(&h));
                out.extend(appearance::sync(&h, dark, &appearance::GSettings(h.clone()))?);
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
            appearance::choose(&h, *mode == "dark")?;
            let status = transaction::status(&h)?;
            let managed = status["managed"] == true && status["pending"] == false;
            let preset = status["preset"].as_str().unwrap_or("windows").to_string();
            let mut out = Vec::new();
            if managed {
                out = transaction::change(&h, &preset, false, false, &transaction::Xfconf(h.clone()))?;
                if out.iter().any(|name| name.contains("panel-theme")) {
                    transaction::restart_panel(&h);
                }
            }
            let dark = *mode == "dark" || (managed && preset == "heretic");
            out.extend(appearance::sync(&h, dark, &appearance::GSettings(h.clone()))?);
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
