// SPDX-License-Identifier: GPL-2.0-or-later
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;
const BIN: &str = env!("CARGO_BIN_EXE_doroshell-maintenance");

fn run(cmd: &mut Command) -> Output {
    let r = cmd.output().unwrap();
    assert!(
        r.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&r.stdout),
        String::from_utf8_lossy(&r.stderr)
    );
    r
}
fn script(p: PathBuf, s: &str) {
    fs::write(&p, s).unwrap();
    fs::set_permissions(p, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Harness {
    _tmp: TempDir,
    h: PathBuf,
    repo: PathBuf,
    tools: PathBuf,
    config: PathBuf,
}
impl Harness {
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let h = tmp.path().join("café user");
        let repo = tmp.path().join("upstream");
        let tools = tmp.path().join("tools");
        for dir in [&h, &repo, &tools] {
            fs::create_dir(dir).unwrap();
        }
        script(tools.join("notify-send"), "#!/bin/sh\nexit 0\n");
        script(tools.join("pacman"),"#!/bin/sh\n[ \"$1\" = -T ] || exit 90\nprintf '%s\\n' \"$*\" >> \"$HOME/packages-queried\"\nif test -f \"$HOME/simulate-missing\"; then echo xfwm4; exit 127; fi\n");
        script(
            tools.join("sudo"),
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOME/packages-changed\"\nexit 91\n",
        );
        run(Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["init", "-qb", "main"]));
        let config = tmp.path().join("gitconfig");
        run(Command::new("git")
            .arg("config")
            .arg("--file")
            .arg(&config)
            .arg(format!("url.{}.insteadOf", repo.display()))
            .arg("https://github.com/LaAutista/DoroShell.git"));
        let src = tmp.path().join("fixture.rs");
        fs::write(
            &src,
            r#"
use std::{env,fs,path::Path,io::Write};
fn main(){
 let a:Vec<String>=env::args().collect();
 let exe=Path::new(&a[0]).file_name().unwrap().to_str().unwrap();
 let home=Path::new(&a[a.iter().position(|s|s=="--home").unwrap()+1]);
 let state=home.join(".local/state/doroshell-native");
 fs::create_dir_all(&state).unwrap();
 let mut f=fs::OpenOptions::new().create(true).append(true).open(home.join("calls")).unwrap();
 writeln!(f,"{} {}",exe,a[1..].join(" ")).unwrap();
 let has=|v:&str|a.iter().any(|s|s==v);
 if home.join("fail-apply").exists() && has("--apply") {std::process::exit(19);}
 if exe=="doroshell-core" || exe=="doroshell-migrate" {
   let receipt=state.join(if exe=="doroshell-core" {"core.json"}else{"migration.json"});
   if has("--apply"){fs::write(&receipt,"fixture").unwrap();}
   if has("--remove") || has("--undo"){let _=fs::remove_file(receipt);}
 }
}
"#,
        )
        .unwrap();
        run(Command::new("rustc")
            .args(["--edition", "2021"])
            .arg(src)
            .arg("-o")
            .arg(repo.join("helper")));
        fs::write(repo.join("release.json"), "{\"channel\":\"development\"}").unwrap();
        let programs="doroshell-core doroshell-migrate doroshell-maintenance lxqt-panel pcmanfm-qt doroshell-video-worker lxqt-config-input doroshell-start doroshell-display doroshell-network doroshell-setup doroshell-panel-profile doroshell-clipboard doroshell-desktop doroshell-screenshot doroshell-input-preferences doroshell-snap doroshell-input-overrides doroshell-cursor doroshell-theme doroshell-portable doroshell-settings doroshell-route doroshell-screengrab-import doroshell-wallpaper doroshell-check doroshell-config-input doroshell-modules";
        let cmake = r#"cmake_minimum_required(VERSION 3.22)
project(fixture NONE)
file(WRITE "${CMAKE_BINARY_DIR}/cargo-root.txt" "${DOROSHELL_CARGO_TARGET_DIR}")
set(bin "${CMAKE_BINARY_DIR}/native/upstream/runtime/bin")
file(MAKE_DIRECTORY "${bin}")
foreach(p @PROGRAMS@)
  file(COPY_FILE "${CMAKE_SOURCE_DIR}/helper" "${bin}/${p}")
endforeach()
add_custom_target(doroshell-bundle ALL)
"#
        .replace("@PROGRAMS@", programs);
        fs::write(repo.join("CMakeLists.txt"), cmake).unwrap();
        let s = Self {
            _tmp: tmp,
            h,
            repo,
            tools,
            config,
        };
        s.commit("initial");
        s
    }
    fn git(&self, args: &[&str]) -> String {
        String::from_utf8(
            run(Command::new("git")
                .arg("-C")
                .arg(&self.repo)
                .args([
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "user.name=Fixture",
                ])
                .args(args))
            .stdout,
        )
        .unwrap()
        .trim()
        .into()
    }
    fn commit(&self, label: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", label]);
    }
    fn cmd(&self, home: &Path) -> Command {
        self.program(home, Path::new(BIN))
    }
    fn program(&self, home: &Path, program: &Path) -> Command {
        let mut c = Command::new(program);
        c.env("HOME", home)
            .env("GIT_CONFIG_GLOBAL", &self.config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "PATH",
                std::env::join_paths(
                    std::iter::once(self.tools.clone())
                        .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
                )
                .unwrap(),
            )
            .env("XDG_CURRENT_DESKTOP", "LXQt")
            .env("XDG_SESSION_TYPE", "x11")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nonexistent");
        c
    }
    fn invoke(&self, args: &[&str]) -> Output {
        self.cmd(&self.h).args(args).output().unwrap()
    }
    fn ok(&self, args: &[&str]) {
        run(self.cmd(&self.h).args(args));
    }
    fn refuse(&self, args: &[&str]) {
        let r = self.invoke(args);
        assert!(!r.status.success(), "{args:?} unexpectedly succeeded");
    }
    fn root(&self) -> PathBuf {
        self.h.join(".local/share/doroshell/native")
    }
    fn selection(&self) -> String {
        fs::read_to_string(self.root().join("current/.doroshell-release")).unwrap()
    }
}

#[test]
fn public_cli_install_update_recover_rollback_and_remove() {
    let h = Harness::new();
    let rev = h.git(&["rev-parse", "HEAD"]);
    h.ok(&["bootstrap", "--plan"]);
    assert!(!h.root().exists());
    let q = fs::read_to_string(h.h.join("packages-queried")).unwrap();
    assert!(
        q.split_whitespace().any(|p| p == "xfwm4") && q.split_whitespace().any(|p| p == "xfconf")
    );
    assert!(!q.split_whitespace().any(|p| p == "openbox"));
    fs::write(h.h.join("simulate-missing"), "").unwrap();
    h.refuse(&["bootstrap", "--apply", "--no-packages"]);
    assert!(!h.h.join("packages-changed").exists() && !h.root().join("current").exists());
    fs::remove_file(h.h.join("simulate-missing")).unwrap();
    h.ok(&["bootstrap", "--apply", "--panel", "panel2", "--no-packages"]);
    let first = h.selection();
    assert_eq!(first.lines().next(), Some(rev.as_str()));
    let calls = fs::read_to_string(h.h.join("calls")).unwrap();
    assert!(
        calls.contains("--panel panel2")
            && calls.contains("--modules core single-desktop clipboard")
    );
    h.ok(&["update", "--no-packages"]);
    assert_eq!(h.selection(), first);
    h.git(&["tag", "stable"]);
    h.refuse(&["update", "--channel", "stable", "--no-packages"]);
    assert_eq!(h.selection(), first);
    fs::write(h.repo.join("release.json"), "{\"channel\":\"stable\"}").unwrap();
    h.commit("stable");
    h.git(&["tag", "-f", "stable"]);
    let second_rev = h.git(&["rev-parse", "HEAD"]);
    h.refuse(&[
        "bootstrap",
        "--apply",
        "--channel",
        "stable",
        "--rc2-revision",
        &rev,
        "--no-packages",
    ]);
    h.ok(&[
        "update",
        "--channel",
        "stable",
        "--with",
        "kate",
        "--no-packages",
    ]);
    let second = h.selection();
    assert!(second.starts_with(&format!("{second_rev}\nstable\n")));
    let cache = h.root().join("cargo-cache");
    assert!(cache.is_dir());
    for selection in [&first, &second] {
        let id = selection.lines().nth(2).unwrap();
        let configured = fs::read_to_string(h.root().join(id).join("cargo-root.txt")).unwrap();
        assert_eq!(Path::new(&configured), cache);
    }
    h.ok(&["rollback"]);
    h.ok(&["rollback"]);
    assert_eq!(h.selection(), first);
    h.ok(&["update", "--channel", "stable", "--no-packages"]);
    let current = h.root().join("current/bin/lxqt-panel");
    h.ok(&[
        "repair",
        "--kind",
        "panel",
        "--current",
        current.to_str().unwrap(),
    ]);
    h.ok(&[
        "repair",
        "--kind",
        "panel",
        "--current",
        current.to_str().unwrap(),
        "--force",
    ]);
    assert!(h.selection().starts_with(&second_rev));
    h.refuse(&[
        "repair",
        "--kind",
        "panel",
        "--current",
        "/some/other/panel",
        "--force",
    ]);
    h.ok(&["remove"]);
    assert!(!h.h.join(".local/state/doroshell-native/core.json").exists());
    h.refuse(&[
        "repair",
        "--kind",
        "panel",
        "--current",
        current.to_str().unwrap(),
        "--force",
    ]);
    assert!(!h.h.join("packages-changed").exists());
}

#[test]
fn rolling_back_to_an_older_setup_releases_its_pending_appearance_job_first() {
    let h = Harness::new();
    h.ok(&["bootstrap", "--apply", "--no-packages"]);
    let first = h.selection();
    let plan = h.repo.join("CMakeLists.txt");
    let mut config = fs::read_to_string(&plan).unwrap();
    config.push_str("\nfile(WRITE \"${bin}/../.doroshell-appearance-upgrade-v1\" \"1\\n\")\n");
    fs::write(plan, config).unwrap();
    h.commit("appearance-aware release");
    h.ok(&["update", "--no-packages"]);
    let calls = fs::read_to_string(h.h.join("calls")).unwrap();
    assert!(!calls.contains("--release-appearance"));
    h.ok(&["rollback"]);
    assert_eq!(h.selection(), first);
    let calls = fs::read_to_string(h.h.join("calls")).unwrap();
    assert_eq!(calls.matches("--release-appearance").count(), 1, "{calls}");
}

#[test]
fn pending_first_install_retries_without_switching_twice_and_preserves_modified_source() {
    let h = Harness::new();
    fs::write(h.h.join("fail-apply"), "").unwrap();
    h.refuse(&["bootstrap", "--apply", "--modules", "menu", "--no-packages"]);
    let first = h.selection();
    assert!(h.root().join("pending").is_file());
    fs::remove_file(h.h.join("fail-apply")).unwrap();
    fs::write(h.h.join("simulate-missing"), "").unwrap();
    h.refuse(&["bootstrap", "--apply", "--no-packages"]);
    assert!(h.root().join("pending").is_file() && !h.h.join("packages-changed").exists());
    fs::remove_file(h.h.join("simulate-missing")).unwrap();
    h.ok(&["bootstrap", "--recover"]);
    assert_eq!(h.selection(), first);
    let file = h
        .root()
        .join("sources")
        .join(first.lines().next().unwrap())
        .join("release.json");
    fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(b"personal")
        .unwrap();
    h.refuse(&["update", "--no-packages"]);
    assert_eq!(h.selection(), first);
    assert!(fs::read(&file).unwrap().ends_with(b"personal"));
    let legacy = h.h.join("python-era");
    fs::create_dir_all(legacy.join(".local/state/lxqt-comfort")).unwrap();
    fs::write(
        legacy.join(".local/state/lxqt-comfort/menu-install.json"),
        "fixture",
    )
    .unwrap();
    run(h
        .cmd(&legacy)
        .args(["bootstrap", "--apply", "--no-packages"]));
    run(h.cmd(&legacy).arg("remove"));
    let calls = fs::read_to_string(legacy.join("calls")).unwrap();
    assert!(
        calls.contains("doroshell-migrate")
            && calls.contains("--undo")
            && !calls.contains("doroshell-core")
    );
}

#[test]
fn invalid_cli_and_new_session_preflight_are_read_only() {
    let h = Harness::new();
    for args in [
        &["bootstrap", "--apply", "--plan"][..],
        &["update", "--ref", "../head"],
        &["repair", "--kind", "input", "--current", "relative"],
        &["bootstrap", "--apply", "--panel", "panel0"],
        &["bootstrap", "--ref", "main", "--channel", "stable"],
        &["bootstrap", "--with", "unrecognized"],
    ] {
        h.refuse(args);
    }
    let r = h
        .cmd(&h.h)
        .env("XDG_SESSION_TYPE", "wayland")
        .args(["bootstrap", "--apply"])
        .output()
        .unwrap();
    assert!(!r.status.success() && !h.root().exists() && !h.h.join("packages-changed").exists());
}

// Run against two prebuilt runtime directories. The fixture's local Git refs feed the
// unmodified updaters; CMake copies the specified builds so both sides use their real binaries.
#[test]
#[ignore = "set DOROSHELL_TEST_RC2_RUNTIME and DOROSHELL_TEST_RUST_RUNTIME to complete builds"]
fn installed_rc2_updater_changes_theme_and_rolls_back_with_real_binaries() {
    use std::env;
    let h = Harness::new();
    let old = PathBuf::from(env::var_os("DOROSHELL_TEST_RC2_RUNTIME").expect("RC2 runtime"))
        .canonicalize()
        .unwrap();
    let new = PathBuf::from(env::var_os("DOROSHELL_TEST_RUST_RUNTIME").expect("Rust runtime"))
        .canonicalize()
        .unwrap();
    assert!(!old.join(".doroshell-rust-session-v1").exists());
    assert!(new.join(".doroshell-rust-theme-v1").is_file());
    assert!(new.join(".doroshell-display-restore-v1").is_file());
    let revision = |label: &str, variable: &str| {
        let cmake = format!("cmake_minimum_required(VERSION 3.22)\nproject(accept NONE)\nfile(COPY \"$ENV{{{variable}}}/\" DESTINATION \"${{CMAKE_BINARY_DIR}}/native/upstream/runtime\")\nadd_custom_target(doroshell-bundle)\n");
        fs::write(h.repo.join("CMakeLists.txt"), cmake).unwrap();
        h.commit(label);
        h.git(&["rev-parse", "HEAD"])
    };
    let call = |program: &Path, args: &[&str]| {
        run(h
            .program(&h.h, program)
            .env("DOROSHELL_TEST_RC2_RUNTIME", &old)
            .env("DOROSHELL_TEST_RUST_RUNTIME", &new)
            .env("XDG_CONFIG_DIRS", "/etc/xdg")
            .args(args))
    };
    let config = h.h.join(".config/lxqt/session.conf");
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    let personal = "[General]\nwindow_manager=openbox\n[Personal]\ncolor=keep\n";
    fs::write(&config, personal).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o640)).unwrap();
    let old_rev = revision("RC2", "DOROSHELL_TEST_RC2_RUNTIME");
    call(
        &old.join("bin/doroshell-maintenance"),
        &["bootstrap", "--apply", "--no-packages"],
    );
    let old_record = h.selection();
    let old_config = fs::read(&config).unwrap();
    assert!(old_record.starts_with(&old_rev));
    let update = h.h.join(".local/bin/doroshell-update");
    let theme = h.root().join("current/bin/doroshell-theme");
    let next = revision("Rust", "DOROSHELL_TEST_RUST_RUNTIME");
    call(&update, &["--no-packages"]);
    assert!(h.selection().starts_with(&next));
    assert!(fs::read_to_string(&config)
        .unwrap()
        .lines()
        .any(|line| line.starts_with("window_manager=") && line.ends_with("doroshell-xfwm4")));
    let autostart =
        h.h.join(".config/autostart/doroshell-display-restore.desktop");
    let saved = h.h.join(".config/doroshell/display.json");
    let settings = br#"{"vsync":0,"scale":125}"#;
    fs::write(&saved, settings).unwrap();
    fs::set_permissions(&saved, fs::Permissions::from_mode(0o640)).unwrap();
    let entry = fs::read_to_string(&autostart).unwrap();
    assert!(entry.lines().any(|line| line.starts_with("Exec=")
        && line.contains("doroshell-display")
        && line.ends_with(" restore")));
    call(&theme, &["--apply", "polar"]);
    call(
        &h.root().join("current/bin/doroshell-maintenance"),
        &["rollback"],
    );
    assert_eq!(h.selection(), old_record);
    assert!(!autostart.exists());
    assert_eq!(fs::read(&saved).unwrap(), settings);
    assert_eq!(fs::read(&config).unwrap(), old_config);
    assert!(String::from_utf8(call(&theme, &["--status"]).stdout)
        .unwrap()
        .contains("polar"));
    call(&theme, &["--apply", "polar"]); // The predecessor must actually accept its restored receipt.
    call(&update, &["--no-packages"]);
    assert!(autostart.is_file());
    call(&h.h.join(".local/bin/doroshell-remove"), &[]);
    assert!(!autostart.exists());
    assert_eq!(fs::read(&saved).unwrap(), settings);
    assert_eq!(
        fs::metadata(&saved).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(fs::read_to_string(&config).unwrap(), personal);
    assert_eq!(
        fs::metadata(&config).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(!h.h.join("packages-changed").exists());
}

#[test]
#[ignore = "requires a private mount namespace with a fixture /etc/os-release"]
fn optional_package_failures_do_not_block_install_or_run_again_on_update_or_removal() {
    use std::io::Write;
    use std::process::Stdio;
    let distro = fs::read_to_string("/etc/os-release").unwrap();
    assert!(distro
        .lines()
        .any(|line| line == "DOROSHELL_TEST_FIXTURE=yes"));
    let h = Harness::new();
    script(
        h.tools.join("pacman"),
        r#"#!/bin/sh
case "$1" in
    -T) exit 0 ;;
    -Q) test -f "$HOME/installed-$2" ;;
    -Si) test "$2" != stremio ;;
    *) exit 87 ;;
esac
"#,
    );
    script(
        h.tools.join("pacman-conf"),
        "#!/bin/sh\nprintf '%s\\n' core extra multilib\n",
    );
    script(
        h.tools.join("sudo"),
        r#"#!/bin/sh
echo "$*" >> "$HOME/optional-pacman"
[ "$1 $2 $3" = "pacman -Syu --needed" ] || exit 80
shift 3
for pkg; do [ "$pkg" != discord ] || exit 1; done
for pkg; do touch "$HOME/installed-$pkg"; done
"#,
    );
    script(
        h.tools.join("flatpak"),
        r#"#!/bin/sh
echo "$*" >> "$HOME/optional-flatpak"
case "$1" in info) exit 1;; remote-add|install) exit 0;; *) exit 86;; esac
"#,
    );
    let mut tty = h.program(&h.h, Path::new("/usr/bin/script"));
    let mut child = tty
        .env("MAINT", BIN)
        .args([
            "-q",
            "-e",
            "-c",
            "exec \"$MAINT\" bootstrap --apply",
            "/dev/null",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"y\n").unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{text} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.contains("Install Gamer Essentials?") && text.contains("Could not install discord.")
    );
    assert!(text.contains("DoroShell is staged for your next login."));
    assert!(h.h.join("installed-steam").exists());
    let choice = h.root().join("gamer-essentials");
    assert_eq!(fs::read_to_string(&choice).unwrap(), "yes\n");
    let pacman = fs::read(h.h.join("optional-pacman")).unwrap();
    let flatpak = fs::read(h.h.join("optional-flatpak")).unwrap();
    // Simulate an account predating the offer. Even a missing decision must
    // never convert a normal DoroShell update into an application install.
    fs::remove_file(&choice).unwrap();
    h.ok(&["update"]);
    assert!(!choice.exists());
    h.ok(&["remove"]);
    assert!(h.h.join("installed-steam").exists());
    assert_eq!(pacman, fs::read(h.h.join("optional-pacman")).unwrap());
    assert_eq!(flatpak, fs::read(h.h.join("optional-flatpak")).unwrap());
}
