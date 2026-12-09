// SPDX-License-Identifier: GPL-2.0-or-later
use std::{
    env, fs,
    io::Write,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const CHOICE: &str = ".local/share/doroshell/native/gamer-essentials";
const CHILD: &str = "DOROSHELL_GAMER_TEST_HOME";
const TEST_NAME: &str = "gamer::tests::default_no_is_remembered";
const TEST_COMMAND: &str = r#"exec "$TEST_EXE" --exact "$TEST_NAME" --nocapture"#;
const REMOTE: &str = "flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo";
const STREMIO: &str = "flatpak install --user -y flathub com.stremio.Stremio";

// The child has only these four tools in PATH. Each state-changing operation
// checks that consent was recorded before touching even the fixture packages.
const TOOLS: &str = r#"#!/bin/sh
set -eu
tool=${0##*/}
printf '%s %s\n' "$tool" "$*" >> "$HOME/actions"
consented() {
    IFS= read -r choice < "$HOME/.local/share/doroshell/native/gamer-essentials"
    [ "$choice" = yes ] || { echo "mutation before consent" >> "$HOME/errors"; exit 90; }
}
case "$tool:$1" in
  pacman-conf:--repo-list)
    printf 'core\nextra\n'
    if [ -e "$HOME/multilib" ]; then printf 'multilib\n'; fi ;;
  pacman:-Q)
    [ "$#" -eq 2 ] && [ -e "$HOME/installed-$2" ] || exit 1
    printf '%s 1.0-1\n' "$2" ;;
  pacman:-Si)
    [ "$#" -eq 2 ] && [ ! -e "$HOME/unavailable-$2" ] || exit 1
    printf 'Repository : extra\nName : %s\n' "$2" ;;
  sudo:pacman)
    consented
    shift
    export FAKE_ROOT=1
    exec pacman "$@" ;;
  pacman:-Syu)
    consented
    [ "${FAKE_ROOT:-0}" = 1 ] && [ "$2" = --needed ] || { echo "unsafe pacman" >> "$HOME/errors"; exit 91; }
    shift 2
    for pkg do
        case "$pkg" in obs-studio|steam|discord|signal-desktop|flatpak|stremio) ;; *) echo "$pkg" >> "$HOME/errors"; exit 92 ;; esac
        [ ! -e "$HOME/unavailable-$pkg" ] && [ ! -e "$HOME/fail-$pkg" ] || exit 1
    done
    for pkg do : > "$HOME/installed-$pkg"; done ;;
  flatpak:*)
    [ -e "$HOME/installed-flatpak" ] && [ "${FAKE_ROOT:-0}" != 1 ] || exit 1
    case "$*" in
      'info com.stremio.Stremio') [ -e "$HOME/flatpak-stremio" ] ;;
      'remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo')
        consented
        [ ! -e "$HOME/fail-flathub" ] || exit 1
        : > "$HOME/user-flathub" ;;
      'install --user -y flathub com.stremio.Stremio')
        consented
        [ -e "$HOME/user-flathub" ] || exit 1
        : > "$HOME/flatpak-stremio" ;;
      *) echo "unexpected flatpak $*" >> "$HOME/errors"; exit 93 ;;
    esac ;;
  *) echo "unexpected $tool $*" >> "$HOME/errors"; exit 94 ;;
esac
"#;

enum Terminal {
    Interactive,
    Pipe,
    RedirectStdin,
    RedirectStderr,
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(release: &str) -> Self {
        let home = crate::io::temp_dir(&env::temp_dir(), "doro-gamer-test-").unwrap();
        let tools = home.join("bin");
        fs::create_dir(&tools).unwrap();
        fs::write(home.join("os-release"), release).unwrap();
        fs::write(tools.join("fake"), TOOLS).unwrap();
        fs::set_permissions(tools.join("fake"), fs::Permissions::from_mode(0o755)).unwrap();
        for tool in ["pacman-conf", "pacman", "flatpak", "sudo"] {
            symlink("fake", tools.join(tool)).unwrap();
        }
        Self(home)
    }
    fn cachyos() -> Self {
        Self::new("NAME=\"CachyOS Linux\"\nID=\"cachyos\"\nID_LIKE=arch\n")
    }
    fn mark(&self, name: &str) {
        fs::write(self.0.join(name), "").unwrap();
    }
    fn exists(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
    fn text(&self, file: &str) -> String {
        fs::read_to_string(self.0.join(file)).unwrap()
    }
    fn run(&self, terminal: Terminal, answer: &str) -> String {
        let exe = env::current_exe().unwrap();
        let mut cmd = Command::new("/usr/bin/timeout");
        cmd.args(["-k", "1", "10"]);
        match terminal {
            Terminal::Pipe => {
                cmd.arg("/usr/bin/setsid")
                    .arg(&exe)
                    .args(["--exact", TEST_NAME, "--nocapture"]);
            }
            _ => {
                let mut script = TEST_COMMAND.to_owned();
                match terminal {
                    Terminal::RedirectStdin => script.push_str(" </dev/null"),
                    Terminal::RedirectStderr => script.push_str(" 2>/dev/null"),
                    _ => {}
                }
                cmd.args(["/usr/bin/script", "-q", "-e", "-c", &script, "/dev/null"]);
            }
        }
        let mut child = cmd
            .env_clear()
            .env("PATH", self.0.join("bin"))
            .env("HOME", &self.0)
            .env("SHELL", "/bin/sh")
            .env("LC_ALL", "C")
            .env(CHILD, &self.0)
            .env("TEST_EXE", exe)
            .env("TEST_NAME", TEST_NAME)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(answer.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "Child returned {:?}\n{log}", output.status);
        assert!(!self.exists("errors"), "Unexpected commands in {}", self.text("actions"));
        log
    }
    fn mutations(&self) -> Vec<Vec<String>> {
        self.text("actions").lines()
            .filter_map(|s| s.strip_prefix("sudo pacman -Syu --needed "))
            .map(|args| args.split_whitespace().map(str::to_owned).collect())
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn default_no_is_remembered() {
    // Re-enter this test in a child so the four command fakes and the TTY never
    // change the parallel test runner's environment or descriptors.
    if let Some(home) = env::var_os(CHILD) {
        let home = Path::new(&home);
        assert_eq!(env::var_os("HOME").as_deref(), Some(home.as_os_str()));
        assert!(home.join("bin/fake").is_file());
        super::offer(home, &home.join("os-release")).unwrap();
        return;
    }
    let h = Fixture::cachyos();
    assert!(h.run(Terminal::Interactive, "\n").contains("Install Gamer Essentials?"));
    assert_eq!(h.text(CHOICE), "no\n");
    assert!(!h.run(Terminal::Interactive, "yes\n").contains("Install Gamer Essentials?"));
    assert!(!h.exists("actions"));
}

#[test]
fn only_an_interactive_cachyos_install_prompts() {
    for terminal in [
        Terminal::Pipe,
        Terminal::RedirectStdin,
        Terminal::RedirectStderr,
    ] {
        let h = Fixture::cachyos();
        assert!(!h.run(terminal, "yes\n").contains("Install Gamer Essentials?"));
        assert_eq!(h.text(CHOICE), "skipped\n");
        h.run(Terminal::Interactive, "yes\n");
        assert!(!h.exists("actions"));
    }
    let other = Fixture::new("NAME=\"A CachyOS alternative\"\nID=arch\nID_LIKE=cachyos\n");
    assert!(!other.run(Terminal::Interactive, "yes\n").contains("Install Gamer Essentials?"));
    assert!(!other.exists("actions"));
}

#[test]
fn configured_repo_packages_are_batched_and_the_decision_survives_updates() {
    let h = Fixture::cachyos();
    h.mark("multilib");
    h.mark("installed-obs-studio");
    let report = h.run(Terminal::Interactive, "Yes\n");
    assert!(report.contains("Install Gamer Essentials?"));
    assert_eq!(h.text(CHOICE), "yes\n");
    let batches = h.mutations();
    assert_eq!(batches.len(), 1, "{batches:?}");
    assert!(report.contains("obs-studio is already installed."));
    for pkg in ["steam", "discord", "signal-desktop", "flatpak", "stremio"] {
        assert!(report.contains(&format!("Installed {pkg}.")));
        assert!(h.exists(&format!("installed-{pkg}")), "{pkg}");
        assert!(batches[0].iter().any(|name| name == pkg));
        assert!(h.text("actions").lines().any(|l| l == format!("pacman -Si {pkg}")));
    }
    assert_eq!(batches[0].len(), 5, "{batches:?}");
    assert!(h.exists("user-flathub"));
    let actions = h.text("actions");
    assert!(actions.lines().any(|line| line == REMOTE));
    assert!(!actions.contains(STREMIO));
    h.run(Terminal::Interactive, "yes\n");
    assert_eq!(h.text("actions"), actions);
}

#[test]
fn a_failed_package_leaves_the_rest_installable_and_stremio_uses_user_flathub() {
    let h = Fixture::cachyos();
    h.mark("installed-obs-studio");
    h.mark("fail-discord");
    h.mark("unavailable-signal-desktop");
    h.mark("unavailable-stremio");
    let report = h.run(Terminal::Interactive, "y\n");
    assert!(report.to_lowercase().contains("multilib"));
    assert!(report.contains("Skipped signal-desktop"));
    assert!(report.contains("Could not install discord."));
    assert!(report.contains("Installed flatpak.") && report.contains("Installed Stremio from Flathub"));
    assert_eq!(h.text(CHOICE), "yes\n");
    assert!(h.exists("installed-flatpak") && h.exists("flatpak-stremio"));
    assert!(!h.exists("installed-steam") && !h.exists("installed-discord"));
    assert!(!h.exists("installed-signal-desktop") && !h.exists("installed-stremio"));
    let batches = h.mutations();
    assert!(batches.len() >= 3, "{batches:?}");
    assert!(batches.iter().any(|batch| batch.as_slice() == ["flatpak"]));
    assert!(batches.iter().any(|batch| batch.as_slice() == ["discord"]));
    assert!(batches.iter().flatten().all(|pkg| matches!(pkg.as_str(), "flatpak" | "discord")));
    let actions = h.text("actions");
    assert!(actions.lines().any(|line| line == STREMIO));
    assert!(!actions.lines().any(|line| line.starts_with("sudo flatpak")));
}

#[test]
fn a_failed_remote_leaves_preinstalled_stremio_and_skips_new_flatpak_installs() {
    for already in [false, true] {
        let h = Fixture::cachyos();
        for pkg in ["obs-studio", "discord", "signal-desktop", "flatpak"] {
            h.mark(&format!("installed-{pkg}"));
        }
        h.mark("unavailable-stremio");
        if already {
            h.mark("flatpak-stremio");
        }
        h.mark("fail-flathub");
        let report = h.run(Terminal::Interactive, "yes\n");
        assert!(report.contains("Could not configure Flathub"));
        assert!(report.contains(if already {
            "stremio is already installed"
        } else {
            "Could not install Stremio"
        }));
        assert_eq!(h.text(CHOICE), "yes\n");
        assert!(h.mutations().is_empty());
        let actions = h.text("actions");
        assert!(actions.lines().any(|line| line == REMOTE));
        assert_eq!(h.exists("flatpak-stremio"), already);
        assert!(!h.exists("user-flathub"));
        assert!(!actions.lines().any(|line| line == STREMIO));
    }
}
