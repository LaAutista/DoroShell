// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use std::{env, os::unix::fs::symlink, process::Output};

fn checked(command: &mut Command) -> Result<Output> {
    let out = command.output()?;
    assert!(
        out.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out)
}

fn local_repository(root: &Path) -> Result<PathBuf> {
    let repo = root.join("upstream");
    fs::create_dir(&repo)?;
    let git = |args: &[&str]| -> Result<()> {
        checked(
            Command::new("git")
                .current_dir(&repo)
                .env("HOME", root)
                .args([
                    "-c",
                    "user.name=Fixture",
                    "-c",
                    "user.email=fixture@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args),
        )?;
        Ok(())
    };
    git(&["init", "--quiet", "-b", "main"])?;
    git(&["commit", "--quiet", "--allow-empty", "-m", "stable"])?;
    git(&["tag", "stable"])?;
    git(&["commit", "--quiet", "--allow-empty", "-m", "development"])?;
    Ok(repo)
}

fn runtime(dir: &Path, binaries: &Path, loader: &Path, descriptor: &str) -> Result<()> {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin)?;
    for exe in ["doroshell-migrate", "doroshell-maintenance"] {
        fs::copy(binaries.join(exe), bin.join(exe))?;
    }
    fs::copy(loader, bin.join("doroshell-route"))?;
    for exe in ["doroshell-start", "doroshell-settings", "doroshell-network"] {
        fs::copy("/usr/bin/true", bin.join(exe))?;
    }
    fs::write(dir.join(".doroshell-release"), descriptor)?;
    Ok(())
}

#[test]
#[ignore = "requires compiled previous and current release binaries"]
fn previous_release_update_rollback_and_remove() -> Result<()> {
    let previous = PathBuf::from(
        env::var_os("DOROSHELL_PREVIOUS_TEST_BIN").ok_or("Set DOROSHELL_PREVIOUS_TEST_BIN")?,
    );
    let new = PathBuf::from(
        env::var_os("DOROSHELL_RELEASE_TEST_BIN").ok_or("Set DOROSHELL_RELEASE_TEST_BIN")?,
    );
    let tmp = tempfile::tempdir()?;
    let repo = local_repository(tmp.path())?;
    let fake = tmp.path().join("packages");
    fs::create_dir(&fake)?;
    symlink("/usr/bin/true", fake.join("pacman"))?;
    let path = env::join_paths(
        std::iter::once(fake).chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
    )?;
    for (channel, reference) in [("stable", "stable"), ("development", "main")] {
        let f = Fixture::menu()?;
        let root = f.home.join(".local/share/doroshell/native");
        let current = root.join("current");
        let stage = root.join("build-000002/activation");
        let maint = current.join("bin/doroshell-maintenance");
        let launch = |exe: &Path, args: &[&str]| {
            let mut cmd = Command::new(exe);
            cmd.args(args)
                .env("HOME", &f.home)
                .env("PATH", &path)
                .env("GIT_ALLOW_PROTOCOL", "file")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_COUNT", "1")
                .env(
                    "GIT_CONFIG_KEY_0",
                    format!("url.file://{}.insteadOf", repo.display()),
                )
                .env(
                    "GIT_CONFIG_VALUE_0",
                    "https://github.com/LaAutista/DoroShell.git",
                );
            cmd
        };
        let rev = checked(
            Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["rev-parse", reference]),
        )?;
        let new_descriptor = format!(
            "{}\n{channel}\nbuild-000002\n",
            std::str::from_utf8(&rev.stdout)?.trim()
        );
        let old_descriptor = format!("{}\n{channel}\nbuild-000001\n", "1".repeat(40));
        let loader = new.join("doroshell-route");
        runtime(&current, &previous, &loader, &old_descriptor)?;
        runtime(&stage, &new, &loader, &new_descriptor)?;
        checked(&mut launch(
            &current.join("bin/doroshell-migrate"),
            &["--apply"],
        ))?;
        assert_eq!(f.journal()?["phase"], "installed");
        assert!(!f
            .home
            .join(".local/state/doroshell-native/core.json")
            .exists());
        assert_eq!(f.raw(UPDATE)?, absent());
        assert_eq!(f.raw(REMOVE)?, absent());
        let forward = format!("build-000001 build-000002 refresh migrate -\n{new_descriptor}");
        let upgrade = || -> Result<()> {
            fs::write(root.join("pending"), &forward)?;
            checked(&mut launch(&maint, &["--recover"]))?;
            assert_eq!(
                fs::read_to_string(current.join(".doroshell-release"))?,
                new_descriptor
            );
            Ok(())
        };
        upgrade()?;
        checked(&mut launch(&f.home.join(UPDATE), &["--no-packages"]))?;
        // The two local refs have different commits. Updating the selected channel
        // must find the matching revision and refresh without starting a build.
        assert!(root
            .join("sources")
            .join(std::str::from_utf8(&rev.stdout)?.trim())
            .is_dir());
        let owned = f.raw(REMOVE)?;
        atomic(&f.home.join(REMOVE), b"personal replacement", 0o700)?;
        assert!(!launch(&maint, &["rollback"]).output()?.status.success());
        assert_eq!(
            fs::read_to_string(current.join(".doroshell-release"))?,
            new_descriptor
        );
        assert!(f.home.join(UPDATE).is_file());
        assert_eq!(fs::read(f.home.join(REMOVE))?, b"personal replacement");
        write(&f.home.join(REMOVE), &owned)?;
        checked(&mut launch(&maint, &["rollback"]))?;
        assert_eq!(
            fs::read_to_string(current.join(".doroshell-release"))?,
            old_descriptor
        );
        for key in [UPDATE, REMOVE, UPDATE_RECEIPT, REMOVE_RECEIPT] {
            assert_eq!(f.raw(key)?, absent());
        }
        checked(&mut launch(
            &current.join("bin/doroshell-migrate"),
            &["--refresh"],
        ))?;
        upgrade()?;
        // Cancel a switch to an older release interrupted after the outgoing
        // migration released its commands but before the runtime exchange.
        fs::rename(root.join("build-000002"), root.join("build-000001"))?;
        fs::write(
            root.join("pending"),
            format!("build-000002 build-000001 refresh migrate -\n{old_descriptor}"),
        )?;
        checked(&mut launch(
            &current.join("bin/doroshell-migrate"),
            &["--release-commands"],
        ))?;
        assert_eq!(f.raw(UPDATE)?, absent());
        assert_eq!(f.raw(REMOVE)?, absent());
        checked(&mut launch(&maint, &["rollback"]))?;
        assert_eq!(
            fs::read_to_string(current.join(".doroshell-release"))?,
            new_descriptor
        );
        assert!(f.home.join(UPDATE).is_file());
        checked(&mut launch(&f.home.join(REMOVE), &[]))?;
        for key in [RECORD, UPDATE, REMOVE, UPDATE_RECEIPT, REMOVE_RECEIPT] {
            assert_eq!(f.raw(key)?, absent());
        }
        for (key, original) in &f.original {
            assert_eq!(&f.raw(key)?, original);
        }
    }
    Ok(())
}
