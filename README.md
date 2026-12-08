# DoroShell

DoroShell gives an LXQt/X11 desktop a Windows 7-style Start menu and taskbar. The default Doro theme is pink. The hidden-icons arrow opens applications near the calendar clock. **Wi-Fi & Network** shows nearby networks and phone hotspots, asks for a password when needed, and offers Connect, Disconnect and Forget from a connection’s right-click menu.

<img src="assets/doro/start.png" alt="Doro, the DoroShell Start button" width="130">

Doro is the Start button and the default portrait. You can choose your own portrait in DoroShell Settings. The artwork is non-commercial fan art; see [LICENSING.md](LICENSING.md).

## Install or update

Run this from your normal user account on an Arch-based LXQt/X11 desktop. DoroShell uses the Xfwm4 window manager with its compositor switched off, for the lowest input latency; the installer adds Xfwm4 if it is missing and selects it for your next login. The installer checks the packages needed for the build, including a Rust toolchain. Pacman shows any proposed system upgrade before installing missing prerequisites. Allow time for the first build of the patched LXQt components.

```sh
bash -c 'f=$(mktemp) || exit 1; trap '\''rm -f -- "$f"'\'' EXIT; curl -fsSL https://raw.githubusercontent.com/LaAutista/DoroShell/main/bootstrap.sh -o "$f" && bash "$f" --apply'
```

Upgrading from 0.3.0-rc.2 or older: run this same command once. That first upgrade adds Rust and Xfwm4; afterwards the installed updater handles updates.

On a computer with an existing native installation, run:

```sh
~/.local/bin/doroshell-update
```

The installation command also recognises an RC2 installation and migrates the launcher files it owns. Saved pins, recent programs and personal settings stay in the account. If migration reports an edited launcher or an unfinished RC2 transaction, it names the conflict. [RC2 migration and undo](native/migration/README.md)

To preview prerequisites before applying, use `--plan` in place of `--apply`. With several LXQt panels, add `--panel panel2` to choose your panel on first installation. Log in again when ready to start the new panel, desktop and background helpers.

For a smaller installation, add `--modules menu` to install Start by itself. To add clipboard history to the full setup, use `--with clipboard`. Optional settings keep their own rollback records. [Module reference](native/modules/README.md)

## Using the desktop

- **Start** opens to Pinned. Recent programs, All Programs and search have separate places in the menu. Drag an application to the taskbar to pin it or to the desktop to create a shortcut.
- **Wi-Fi & Network** opens from Start or the taskbar. To join a phone hotspot, turn the hotspot on, choose its name under Available Wi-Fi, then click Connect.
- **Mouse and Touchpad** combines pointer settings and the acceleration switch. On a fresh installation, supported mice use a flat acceleration profile by default.
- **Display preferences** (right-click the desktop, Desktop Preferences, Advanced) offers refresh-rate selection with a confirmation countdown, NVIDIA VSync, and a **Scale** setting that makes text and controls larger everywhere. Choices you keep are saved and applied again at every login. **Print** freezes the screen for selection, annotation, redaction, saving or copying.
- **Dolphin** uses Ark’s archive actions. **DoroShell Settings** provides theme, cursor, Start preferences and links to the native desktop tools.

## Recovery and removal

If an installation is interrupted, rerun the installation command with `--recover` in place of `--apply`. To return a native upgrade to the previous runtime, run:

```sh
~/.local/share/doroshell/native/current/bin/doroshell-maintenance rollback
```

To remove the native configuration, run `~/.local/bin/doroshell-remove`. On a migrated account this restores RC2 first. Running the restored removal command then removes RC2. Recovery checks the recorded files and reports conflicting personal edits.

## Building and testing

DoroShell's own programs are written in Rust (`rust/`, one crate per program, Slint for windows, GIO for launching, x11rb for X11). The bundle also includes privately built, patched LXQt panel, PCManFM desktop, pointer settings and ScreenGrab components, which stay in C++ because they are changes inside those C++ projects. See the [native build and verification notes](docs/native-rewrite.md) for CMake commands and test coverage. The development channel tracks `main`.
