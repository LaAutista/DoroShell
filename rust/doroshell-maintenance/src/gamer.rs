// SPDX-License-Identifier: GPL-2.0-or-later
use crate::{bundle::release_value, io as state, Result};
use std::{
    fs,
    io::{self, BufRead, IsTerminal, Write},
    path::Path,
    process::Command,
};

const FLATHUB: &str = "https://dl.flathub.org/repo/flathub.flatpakrepo";
const STREMIO: &str = "com.stremio.Stremio";
const PACKAGES: &[&str] = &[
    "obs-studio",
    "steam",
    "discord",
    "signal-desktop",
    "flatpak",
    "stremio",
];

fn query(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .output()
        .is_ok_and(|out| out.status.success())
}

fn install_packages(packages: &[&str]) -> bool {
    Command::new("sudo")
        .args(["pacman", "-Syu", "--needed"])
        .args(packages)
        .status()
        .is_ok_and(|status| status.success())
}

fn multilib() -> bool {
    Command::new("pacman-conf")
        .arg("--repo-list")
        .output()
        .is_ok_and(|out| {
            out.status.success()
                && String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .any(|repo| repo.trim() == "multilib")
        })
}

fn install() {
    let mut pending = Vec::new();
    let mut stremio_flatpak = false;
    for &name in PACKAGES {
        if query("pacman", &["-Q", name])
            || name == "stremio" && query("flatpak", &["info", STREMIO])
        {
            println!("{name} is already installed.");
        } else if name == "steam" && !multilib() {
            println!("Skipped Steam. It needs the [multilib] repository enabled in pacman.");
        } else if query("pacman", &["-Si", name]) {
            pending.push(name);
        } else if name == "stremio" {
            println!(
                "Stremio is unavailable in the configured pacman repositories. Trying Flathub."
            );
            stremio_flatpak = true;
        } else {
            println!("Skipped {name}. It is unavailable in the configured pacman repositories.");
        }
    }
    if !pending.is_empty() {
        // Use one full-upgrade transaction in the usual case. If a package
        // cannot be installed, only retry packages which are still missing.
        let retry = !install_packages(&pending) && pending.len() > 1;
        for name in pending {
            let mut installed = query("pacman", &["-Q", name]);
            if !installed && retry {
                let _ = install_packages(&[name]);
                installed = query("pacman", &["-Q", name]);
            }
            if installed {
                println!("Installed {name}.");
            } else {
                eprintln!("Could not install {name}.");
            }
        }
    }
    // All Flatpak commands run as the invoking desktop user.
    let remote = Command::new("flatpak")
        .args([
            "remote-add",
            "--user",
            "--if-not-exists",
            "flathub",
            FLATHUB,
        ])
        .status()
        .is_ok_and(|status| status.success());
    if remote {
        println!("Flathub is configured for this user.");
    } else {
        eprintln!("Could not configure Flathub for this user.");
    }
    if stremio_flatpak {
        if remote
            && Command::new("flatpak")
                .args(["install", "--user", "-y", "flathub", STREMIO])
                .status()
                .is_ok_and(|status| status.success())
        {
            println!("Installed Stremio from Flathub for this user.");
        } else {
            eprintln!("Could not install Stremio from Flathub.");
        }
    }
}

pub(super) fn offer(home: &Path, os_release: &Path) -> Result<()> {
    if unsafe { libc::geteuid() } == 0 {
        return Err("Gamer Essentials must run as the desktop user".into());
    }
    if release_value(&fs::read_to_string(os_release)?, "ID") != "cachyos" {
        return Ok(());
    }
    let directory = home.join(".local/share/doroshell/native");
    state::ensure_dir(&directory, true)?;
    let record = directory.join("gamer-essentials");
    if state::read_text(&record)?.is_some() {
        return Ok(());
    }
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        return state::atomic_text(&record, "skipped\n");
    }
    eprint!("Install Gamer Essentials? OBS Studio, Steam, Discord, Signal, Stremio, Flatpak + Flathub [y/N] ");
    io::stderr().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    let yes = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    // An interruption after an opt-in must never reinstall programs on the next update.
    state::atomic_text(&record, if yes { "yes\n" } else { "no\n" })?;
    if yes {
        install();
    } else {
        println!("Skipped Gamer Essentials.");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
