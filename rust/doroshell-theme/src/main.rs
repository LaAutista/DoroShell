// SPDX-License-Identifier: GPL-2.0-or-later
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
    Ok(Some(match args {
        ["--list"] => palette::PRESETS.join("\n"),
        ["--status"] => transaction::status(&home()?)?.to_string(),
        ["--generate", preset, destination] => {
            palette::generate(preset, destination)?;
            return Ok(Some(String::new()));
        }
        ["--plan" | "--apply" | "--restore", ..] if args.len() == if args[0] == "--restore" { 1 } else { 2 } => {
            let h = home()?;
            let (preview, restore) = (args[0] == "--plan", args[0] == "--restore");
            let out = transaction::change(&h, args.get(1).copied().unwrap_or("windows"), preview, restore, &transaction::Xfconf(h.clone()))?;
            if !preview && out.iter().any(|name| name.contains("panel-theme")) {
                transaction::restart_panel(&h);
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
            eprintln!("Use --list, --status, --plan PRESET, --apply PRESET, --restore or --generate PRESET NEW_DIRECTORY.");
            2
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    });
}
