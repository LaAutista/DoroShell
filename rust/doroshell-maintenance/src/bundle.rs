// SPDX-License-Identifier: GPL-2.0-or-later
use crate::{cli, io::*, Result};
#[allow(dead_code)]
#[path = "../../doroshell-check/src/packages.rs"]
mod packages;
use std::{env, ffi::OsStr, fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

const REPO: &str = "https://github.com/LaAutista/DoroShell.git";
pub(crate) const PROGRAMS: &[&str] = &[
    "doroshell-core",
    "doroshell-migrate",
    "doroshell-maintenance",
    "lxqt-panel",
    "pcmanfm-qt",
    "doroshell-video-worker",
    "lxqt-config-input",
    "doroshell-start",
    "doroshell-display",
    "doroshell-network",
    "doroshell-setup",
    "doroshell-panel-profile",
    "doroshell-clipboard",
    "doroshell-desktop",
    "doroshell-screenshot",
    "doroshell-input-preferences",
    "doroshell-snap",
    "doroshell-input-overrides",
    "doroshell-cursor",
    "doroshell-theme",
    "doroshell-portable",
    "doroshell-settings",
    "doroshell-route",
    "doroshell-screengrab-import",
    "doroshell-wallpaper",
    "doroshell-check",
    "doroshell-config-input",
    "doroshell-modules",
];

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let (status, text) = capture(
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "credential.helper="])
            .args(args),
    )?;
    if !status.success() {
        return Err(format!("git {} failed ({status})", args[0]).into());
    }
    Ok(text.trim_end_matches('\n').to_owned())
}

pub(crate) fn verify_source(dir: &Path, rev: &str) -> Result<()> {
    ensure_dir(dir, false)?;
    if !cli::revision(rev)
        || git(dir, &["rev-parse", "HEAD"])? != rev
        || !git(
            dir,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignored",
            ],
        )?
        .is_empty()
    {
        return Err(format!("Source checkout has changed: {}", dir.display()).into());
    }
    Ok(())
}

pub(crate) fn fetch(root: &Path, reference: &str) -> Result<String> {
    let tmp = temp_dir(root, ".fetch-")?;
    let result = (|| -> Result<String> {
        git(&tmp, &["init", "--quiet"])?;
        git(&tmp, &["fetch", "--depth=1", "--", REPO, reference])?;
        git(&tmp, &["checkout", "--quiet", "--detach", "FETCH_HEAD"])?;
        let rev = git(&tmp, &["rev-parse", "HEAD"])?;
        verify_source(&tmp, &rev)?;
        let dest = root.join(&rev);
        match fs::symlink_metadata(&dest) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::rename(&tmp, &dest)?;
                sync_dir(root)?;
            }
            Ok(_) => verify_source(&dest, &rev)?,
            Err(e) => return Err(e.into()),
        }
        Ok(rev)
    })();
    if tmp.exists() {
        fs::remove_dir_all(&tmp)?;
    }
    result
}

pub(crate) fn healthy(path: &Path) -> bool {
    if !fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0) {
        return false;
    }
    capture(Command::new("/usr/bin/ldd").arg("-r").arg(path)).is_ok_and(|(s, t)| {
        s.success() && !t.contains("not found") && !t.contains("undefined symbol")
    })
}

fn working(tool: &str) -> bool {
    Command::new(tool)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}
pub(crate) fn prerequisites(apply: bool, may_install: bool) -> Result<()> {
    let toolchain_ready = || working("cargo") && working("rustc");
    let rustup = !toolchain_ready() && working("rustup");
    if rustup
        && Command::new("rustup")
            .args(["run", "stable", "cargo", "--version"])
            .output()
            .is_ok_and(|o| o.status.success())
    {
        env::set_var("RUSTUP_TOOLCHAIN", "stable");
    }
    let mut required: Vec<_> = packages::ALL.iter().map(|p| p.0).collect();
    if !toolchain_ready() && !rustup {
        required.push("rust");
    }
    let ask = || capture(Command::new("pacman").arg("-T").args(&required));
    let (status, missing) = ask()?;
    if status.success() && toolchain_ready() {
        return Ok(());
    }
    if !status.success() && (status.code() != Some(127) || missing.trim().is_empty()) {
        return Err("Could not query Arch package dependencies. Check pacman first.".into());
    }
    eprintln!(
        "Prerequisites:\n{}",
        if missing.is_empty() {
            "a working Cargo and Rust compiler"
        } else {
            missing.trim()
        }
    );
    if !apply {
        return Ok(());
    }
    if !may_install {
        return Err("Install missing prerequisites first".into());
    }
    if !status.success() {
        // Only what pacman -T reports missing: a name already provided by another
        // package (zlib by zlib-ng-compat) would conflict if requested by name.
        run(Command::new("sudo")
            .args(["pacman", "-Syu", "--needed"])
            .args(missing.split_whitespace()))?;
    }
    if !toolchain_ready() && rustup {
        run(Command::new("rustup").args([
            "toolchain",
            "install",
            "stable",
            "--profile",
            "minimal",
        ]))?;
        env::set_var("RUSTUP_TOOLCHAIN", "stable");
    }
    if !ask()?.0.success() || !toolchain_ready() {
        return Err("Prerequisites are still missing. Check the selected Rust toolchain.".into());
    }
    Ok(())
}

pub(crate) fn release_value<'a>(release: &'a str, key: &str) -> &'a str {
    release
        .lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| v.trim().trim_matches(['"', '\'']))
        .unwrap_or("")
}

pub(crate) fn install_blockers(home: &Path, os_release: &Path) -> Result<Vec<String>> {
    let release = fs::read_to_string(os_release)?;
    let mut errs = Vec::new();
    if !matches!(release_value(&release, "ID"), "arch" | "cachyos")
        && !release_value(&release, "ID_LIKE")
            .split_whitespace()
            .any(|t| t == "arch")
    {
        errs.push("Install on Arch Linux or an Arch-based distribution.".into());
    }
    if !env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|s| s.eq_ignore_ascii_case("lxqt"))
    {
        errs.push("Log in to LXQt before installing DoroShell.".into());
    }
    let env_set = |key| env::var_os(key).is_some_and(|s| !s.is_empty());
    let mut session = env::var("XDG_SESSION_TYPE").unwrap_or_default();
    if session.is_empty() {
        session = if env_set("WAYLAND_DISPLAY") {
            "wayland"
        } else if env_set("DISPLAY") {
            "x11"
        } else {
            "unknown"
        }
        .into();
    }
    if session != "x11" {
        errs.push("Select the LXQt X11 session at login.".into());
    }
    for (key, leaf) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
    ] {
        if env::var_os(key).is_some_and(|p| !p.is_empty() && Path::new(&p) != home.join(leaf)) {
            errs.push(format!("{key} must use {}", home.join(leaf).display()));
        }
    }
    Ok(errs)
}

pub(crate) fn build(source: &Path, dir: &Path, stable: bool) -> Result<()> {
    if stable {
        let check = dir.join("check-release.cmake");
        atomic_text(&check,"cmake_minimum_required(VERSION 3.22)\nfile(READ \"${RELEASE}\" json LIMIT 1048576)\nstring(JSON channel GET \"${json}\" channel)\nif(NOT channel STREQUAL \"stable\")\nmessage(FATAL_ERROR \"The tagged release is not declared stable\")\nendif()\n")?;
        let mut define = std::ffi::OsString::from("-DRELEASE=");
        define.push(source.join("release.json"));
        run(Command::new("cmake").arg(define).arg("-P").arg(check))?;
    }
    // Each selected runtime keeps its own binaries. Cargo can reuse dependencies across revisions.
    let cache = dir
        .parent()
        .ok_or("Missing build directory parent")?
        .join("cargo-cache");
    ensure_dir(&cache, true)?;
    let mut cache_arg = std::ffi::OsString::from("-DDOROSHELL_CARGO_TARGET_DIR:PATH=");
    cache_arg.push(cache);
    run(Command::new("cmake")
        .arg(cache_arg)
        .arg("-S")
        .arg(source)
        .arg("-B")
        .arg(dir)
        .args([
            "-G",
            "Ninja",
            "-DCMAKE_BUILD_TYPE=Release",
            "-DBUILD_TESTING=OFF",
            "-DDOROSHELL_BUILD_LXQT_PANEL=ON",
        ]))?;
    run(Command::new("cmake").arg("--build").arg(dir).args([
        "--target",
        "doroshell-bundle",
        "--parallel",
        "1",
    ]))?;
    let runtime = dir.join("native/upstream/runtime");
    for name in PROGRAMS {
        let path = runtime.join("bin").join(name);
        if !healthy(&path) {
            return Err(
                format!("Missing or unloadable native component: {}", path.display()).into(),
            );
        }
    }
    run(Command::new("cp")
        .args([OsStr::new("-a"), OsStr::new("--")])
        .arg(runtime)
        .arg(dir.join("activation")))
}
