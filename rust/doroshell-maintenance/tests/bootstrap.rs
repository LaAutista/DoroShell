// SPDX-License-Identifier: GPL-2.0-or-later
use std::{
    env, fs,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

fn script(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Bootstrap {
    tmp: TempDir,
    home: PathBuf,
    tools: PathBuf,
    source: PathBuf,
}

impl Bootstrap {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_owned();
        let home = tmp.path().join("fresh home");
        let tools = tmp.path().join("tools");
        for dir in [&home, &tools] {
            fs::create_dir(dir).unwrap();
        }
        fs::copy(source.join("bootstrap.sh"), tmp.path().join("bootstrap.sh")).unwrap();
        // Only the local fixture can answer the raw GitHub requests made by the copied script.
        script(
            &tools.join("curl"),
            r#"#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        https://raw.githubusercontent.com/LaAutista/DoroShell/main/rust/*) input=${1#*/main/} ;;
        -o) shift; output=$1 ;;
    esac
    shift
done
if [ "${CORRUPT:-}" = "$input" ]; then echo corrupt > "$output"; else cp -- "$SOURCE/$input" "$output"; fi
"#,
        );
        script(
            &tools.join("sudo"),
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/sudo-args\"\nexit 91\n",
        );
        script(
            &tools.join("pacman"),
            // Like real pacman -T: print every unsatisfied name and exit 127.
            "#!/bin/sh\n[ \"$1\" = -T ] || exit 90\nprintf '%s\\n' \"$@\" > \"$HOME/queried\"\nshift\nprintf '%s\\n' \"$@\"\nexit 127\n",
        );
        for name in [
            "bash",
            "cat",
            "mkdir",
            "sed",
            "cp",
            "env",
            "dirname",
            "mktemp",
            "sha256sum",
            "rm",
            "realpath",
        ] {
            symlink(Path::new("/usr/bin").join(name), tools.join(name)).unwrap();
        }
        Self {
            tmp,
            home,
            tools,
            source,
        }
    }

    fn cmd(&self, with_rust: bool) -> Command {
        let mut paths = vec![self.tools.clone()];
        if with_rust {
            paths.extend(env::split_paths(&env::var_os("PATH").unwrap()));
        }
        let real_home = PathBuf::from(env::var_os("HOME").unwrap());
        let mut c = Command::new("/usr/bin/bash");
        c.arg(self.tmp.path().join("bootstrap.sh"))
            .env("PATH", env::join_paths(paths).unwrap())
            .env("SOURCE", &self.source)
            .env(
                "CARGO_HOME",
                env::var_os("CARGO_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| real_home.join(".cargo")),
            )
            .env(
                "RUSTUP_HOME",
                env::var_os("RUSTUP_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| real_home.join(".rustup")),
            )
            .env("CARGO_NET_OFFLINE", "true")
            .env("HOME", &self.home)
            .env("TMPDIR", self.tmp.path())
            .env("XDG_CURRENT_DESKTOP", "LXQt")
            .env("XDG_SESSION_TYPE", "x11")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent");
        c
    }
}

fn check(out: Output, ok: bool) -> String {
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.success(), ok, "{text}");
    text
}

#[test]
fn downloaded_bootstrap_compiles_the_pinned_updater_and_refuses_changed_source() {
    let b = Bootstrap::new();
    let ok = check(b.cmd(true).arg("--prerequisites").output().unwrap(), true);
    assert!(
        ok.contains("next login")
            && b.home.join("queried").is_file()
            && !b.home.join(".local").exists()
    );
    let bad = check(
        b.cmd(true)
            .env("CORRUPT", "rust/doroshell-maintenance/src/transaction.rs")
            .arg("--apply")
            .output()
            .unwrap(),
        false,
    );
    assert!(bad.contains("failed verification"));
    assert!(!b.home.join("sudo-args").exists() && !b.home.join(".local").exists());
}

#[test]
fn missing_compiler_never_installs_on_a_plan_or_no_packages() {
    let b = Bootstrap::new();
    // Represent a previous install. Its updater remains available on a fresh login outside LXQt.
    let state = b.home.join(".local/state/doroshell-native");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("core.json"), "{}").unwrap();
    check(b.cmd(false).arg("--plan").output().unwrap(), true);
    let deps = fs::read_to_string(b.home.join("queried")).unwrap();
    assert!(deps.lines().any(|s| s == "xfwm4") && deps.lines().any(|s| s == "xfconf"));
    check(
        b.cmd(false)
            .args(["--apply", "--no-packages"])
            .output()
            .unwrap(),
        false,
    );
    check(
        b.cmd(false)
            .args(["--apply", "--modules", "no-such-module"])
            .output()
            .unwrap(),
        false,
    );
    assert!(!b.home.join("sudo-args").exists());
    check(b.cmd(false).arg("--apply").output().unwrap(), false);
    let args = fs::read_to_string(b.home.join("sudo-args")).unwrap();
    assert!(
        args.starts_with("pacman\n-Syu\n--needed\nrust\n") && args.lines().any(|s| s == "xfwm4")
    );
    assert!(!args.lines().any(|s| s == "openbox"));
}
