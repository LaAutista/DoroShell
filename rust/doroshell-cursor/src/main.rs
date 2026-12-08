// SPDX-License-Identifier: GPL-2.0-or-later
//! doroshell-cursor: generate the DoroShell-Loading Xcursor theme and select it, with rollback.
mod art;
mod generate;
mod transaction;
mod xcursor;

use std::path::PathBuf;
use transaction::Art;

#[cfg(bundled_art)]
const BUNDLED: Option<[&[u8]; 2]> = Some([
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/cursors/spin-doro-transparent.apng")),
    include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/cursors/spin-doro.gif")),
]);
#[cfg(not(bundled_art))]
const BUNDLED: Option<[&[u8]; 2]> = None;

const OPTIONS: &str = "Generate and manage DoroShell animated loading cursors. Default: preview.

Options:
  -h, --help             Displays help on commandline options.
  --image, --gif <file>  Use a local animated GIF, APNG or WebP.
  --asset <type>         Choose the included apng or gif animation.
  --home <directory>     Target user home.
  --base <directory>     Inherited Xcursor theme directory.
  --pink-pointer         Tint the normal pointer pink.
  --apply                Apply to the target profile.
  --rollback             Restore original cursor files and settings.
  --plan                 Preview cursor changes.";

enum Failure {
    Help,
    /// A malformed command line, reported with the program name as Qt did.
    Usage(String),
    Message(String),
}

fn run(arguments: &[String]) -> Result<String, Failure> {
    let (mut image, mut asset, mut home, mut base) = (None, None, std::env::var("HOME").unwrap_or_default(), "/usr/share/icons/breeze_cursors".to_string());
    let (mut pink, mut apply, mut rollback, mut plan, mut positional) = (false, false, false, false, false);
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        let Some(option) = argument.strip_prefix("--").filter(|o| !o.is_empty()) else {
            match argument.as_str() {
                "-h" => return Err(Failure::Help),
                "--" => positional |= rest.by_ref().count() > 0,
                a if a.len() > 1 && a.starts_with('-') => return Err(Failure::Usage(format!("Unknown option '{}'.", &a[1..]))),
                _ => positional = true,
            }
            continue;
        };
        let (name, inline) = option.split_once('=').map_or((option, None), |(name, value)| (name, Some(value.to_string())));
        let flag = match name {
            "help" | "help-all" => return Err(Failure::Help),
            "pink-pointer" => &mut pink,
            "apply" => &mut apply,
            "rollback" => &mut rollback,
            "plan" => &mut plan,
            "image" | "gif" | "asset" | "home" | "base" => {
                let value = inline.or_else(|| rest.next().cloned()).ok_or_else(|| Failure::Usage(format!("Missing value after '--{name}'.")))?;
                match name {
                    "asset" => asset = Some(value),
                    "home" => home = value,
                    "base" => base = value,
                    _ => image = Some(value),
                }
                continue;
            }
            _ => return Err(Failure::Usage(format!("Unknown option '{name}'."))),
        };
        if inline.is_some() {
            return Err(Failure::Usage(format!("Unexpected value after '--{name}'.")));
        }
        *flag = true;
    }
    let kind = asset.as_deref().unwrap_or("apng");
    if positional || apply as u8 + rollback as u8 + plan as u8 > 1 || (asset.is_some() && image.is_some()) || (kind != "gif" && kind != "apng") {
        return Err(Failure::Message("Incompatible cursor options.".into()));
    }
    let art = match (image, BUNDLED) {
        (Some(file), _) => Art::File(PathBuf::from(file)),
        (None, Some(bundled)) => Art::Bundled(bundled[(kind == "gif") as usize]),
        (None, None) => Art::Spinner,
    };
    let lines = transaction::change(&transaction::clean(&home), &art, &base, pink, apply, rollback).map_err(Failure::Message)?;
    let ending = if apply || rollback { "Settings saved. Restart affected applications or use your next login." } else { "Plan only." };
    Ok(format!("{}\n{ending}", lines.join("\n")))
}

fn main() {
    let mut arguments = std::env::args();
    let program = arguments.next().unwrap_or_default();
    match run(&arguments.collect::<Vec<_>>()) {
        Ok(output) => println!("{output}"),
        Err(Failure::Help) => println!("Usage: {program} [options]\n{OPTIONS}"),
        Err(Failure::Usage(message)) => {
            eprintln!("doroshell-cursor: {message}");
            std::process::exit(1)
        }
        Err(Failure::Message(message)) => {
            eprintln!("{message}");
            std::process::exit(1)
        }
    }
}

#[cfg(test)]
mod tests;
