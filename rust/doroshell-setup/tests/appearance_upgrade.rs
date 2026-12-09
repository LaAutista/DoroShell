// SPDX-License-Identifier: GPL-2.0-or-later
use doroshell_setup::{
    appearance_upgrade::{run, Action},
    files::{atomic, Result},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::{tempdir, TempDir};

const ENTRY: &str = ".config/autostart/doroshell-appearance-upgrade.desktop";
const RECEIPT: &str = ".local/state/doroshell-native/appearance-upgrade.json";
const THEME: &str = ".local/state/doroshell/theme.json";
const PREFS: &str = ".config/doroshell/appearance.json";

struct Home(TempDir);
impl Home {
    fn new() -> Result<Self> {
        let h = Self(tempdir()?);
        fs::create_dir(h.bin())?;
        fs::hard_link(
            env!("CARGO_BIN_EXE_doroshell-setup"),
            h.bin().join("doroshell-setup"),
        )?;
        atomic(
            &h.bin().join("doroshell-theme"),
            br#"#!/bin/sh
case "$1" in
  --status) cat "$HOME/status" ;;
  --apps) test ! -f "$HOME/fail" || exit 1
          echo "$2" >> "$HOME/calls" ;;
  *) exit 2 ;;
esac
"#,
            0o755,
        )?;
        Ok(h)
    }
    fn root(&self) -> &Path {
        self.0.path()
    }
    fn bin(&self) -> PathBuf {
        self.root().join("runtime bin")
    }
    fn put(&self, name: &str, data: &str) -> Result<()> {
        atomic(&self.root().join(name), data.as_bytes(), 0o600)
    }
    fn stage(&self) -> Result<()> {
        run(self.root(), &self.bin(), Action::Stage)
    }
    fn release(&self) -> Result<()> {
        run(self.root(), &self.bin(), Action::Release)
    }
    fn login(&self, success: bool) -> Result<()> {
        let out = Command::new("dbus-run-session")
            .arg("--")
            .arg(self.bin().join("doroshell-setup"))
            .arg("--appearance-login")
            .env_clear()
            .env("HOME", self.root())
            .env("PATH", "/usr/bin:/bin")
            .output()?;
        assert_eq!(
            out.status.success(),
            success,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }
}

#[test]
fn login_uses_the_current_choice_once_including_light_without_records() -> Result<()> {
    for choice in ["dark", "light"] {
        let h = Home::new()?;
        h.put(THEME, "{}")?;
        h.put(PREFS, r#"{"apps":"dark"}"#)?;
        h.stage()?;
        h.stage()?;
        assert!(!h.root().join("calls").exists());
        let launcher = fs::read_to_string(h.root().join(ENTRY))?;
        assert!(launcher.contains("doroshell-setup\" --appearance-login"));
        assert!(launcher.contains("OnlyShowIn=LXQt;"));
        h.put(
            "status",
            &format!(r#"{{"managed":true,"pending":false,"apps":"{choice}"}}"#),
        )?;
        h.put("fail", "")?;
        h.login(false)?;
        assert!(h.root().join(ENTRY).is_file());
        fs::remove_file(h.root().join("fail"))?;
        h.login(true)?;
        assert!(!h.root().join(ENTRY).exists());
        h.stage()?;
        h.login(true)?;
        assert_eq!(
            fs::read_to_string(h.root().join("calls"))?,
            format!("{choice}\n")
        );
        h.put(ENTRY, "personal entry after completion")?;
        h.release()?;
        assert!(!h.root().join(RECEIPT).exists());
        assert_eq!(
            fs::read_to_string(h.root().join(ENTRY))?,
            "personal entry after completion"
        );
    }
    Ok(())
}

#[test]
fn unmanaged_themes_and_existing_appearance_records_are_untouched() -> Result<()> {
    let h = Home::new()?;
    h.stage()?;
    assert!(!h.root().join(RECEIPT).exists());
    h.put(THEME, "{}")?;
    for done in [r#"{"apps":"dark","colorScheme":{}}"#, r#"{"apps":"light"}"#] {
        h.put(PREFS, done)?;
        h.stage()?;
        assert!(!h.root().join(RECEIPT).exists());
    }
    // Dark mode that could not set the colour scheme left only GTK records: it is still queued.
    h.put(PREFS, r#"{"apps":"dark",".config/gtk-3.0/settings.ini":{}}"#)?;
    h.stage()?;
    assert!(h.root().join(RECEIPT).exists());
    h.release()?;
    assert!(!h.root().join(RECEIPT).exists());
    fs::remove_file(h.root().join(PREFS))?;
    h.stage()?;
    h.put(
        PREFS,
        r#"{"colorScheme":{"before":"default","after":"prefer-dark"}}"#,
    )?;
    h.login(true)?;
    assert!(!h.root().join(ENTRY).exists());
    assert!(!h.root().join("calls").exists());
    h.release()?;
    fs::remove_file(h.root().join(PREFS))?;
    h.stage()?;
    fs::remove_file(h.root().join(THEME))?;
    h.login(true)?;
    assert!(!h.root().join(RECEIPT).exists());
    assert!(!h.root().join(ENTRY).exists());
    Ok(())
}

#[test]
fn queued_job_can_be_undone_and_never_claims_or_discards_personal_files() -> Result<()> {
    let h = Home::new()?;
    h.put(THEME, "{}")?;
    h.put(ENTRY, "personal")?;
    assert!(h.stage().is_err());
    assert!(!h.root().join(RECEIPT).exists());
    fs::remove_file(h.root().join(ENTRY))?;
    h.stage()?;
    let original = fs::read(h.root().join(ENTRY))?;
    h.put(ENTRY, "edited")?;
    assert!(h.release().is_err());
    h.login(false)?;
    assert_eq!(fs::read_to_string(h.root().join(ENTRY))?, "edited");
    atomic(&h.root().join(ENTRY), &original, 0o644)?;
    h.release()?;
    assert!(!h.root().join(RECEIPT).exists());
    assert!(!h.root().join(ENTRY).exists());
    Ok(())
}
