# Native DoroShell development build

## Rust installer and RC2 upgrades

`bootstrap.sh --plan` previews installation. The same command with `--apply` installs or updates from the selected channel. On a native 0.3.0-rc.2 desktop, use the one-click bootstrap for the first Rust update so it can install Cargo, Xfwm4 and xfconf. Subsequent updates use the same command; `~/.local/bin/doroshell-update` exists only on fresh Rust installations and on migrated accounts whose RC2 installation had it. The bootstrap accepts a distribution Rust toolchain or rustup. The `--no-packages` option leaves package installation to the user.

The Cargo workspace supplies maintenance, core setup, launcher registration, migration, launcher routing, optional modules and panel profile management. The CMake `doroshell-bundle` target builds the patched native dependencies and stages the Rust executables beside them. Updates reuse Cargo dependency builds under `~/.local/share/doroshell/native/cargo-cache`. Each installed revision keeps its own executable copies for rollback. The Rust session setup stages Xfwm4 with compositing off and uses LXQt global shortcuts for Print and Alt+F1. Existing managed Openbox settings carry their rollback records across the upgrade.

Build the seven installer tools with `cmake --build BUILD --target doroshell-installer-build` and run their tests with `ctest --test-dir BUILD -R rust-installer --output-on-failure`. When changing the standalone bootstrap sources or package inventory, refresh their embedded hashes with `cmake -DREFRESH=ON -P native/maintenance/bootstrap-pins.cmake`.

## Native RC2 reference

The rewrite starts from the public RC2 source at `5b67c0a`. Its applications are C++20 executables with a CMake build. Qt 6 supplies the UI, GIO launches desktop entries, libnm talks to NetworkManager, and XCB supplies X11 input and window operations. The existing C++ LXQt and PCManFM changes are built from their pinned upstream revisions. The native maintenance tool builds and selects the private runtime. An existing RC2 account is identified by its installation receipts.

## Build in a private directory

From this source checkout, with the LXQt development packages installed, run:

```sh
cmake -S . -B "$HOME/.cache/doroshell-native-build" -G Ninja \
  -DCMAKE_BUILD_TYPE=Release -DDOROSHELL_BUILD_LXQT_PANEL=ON
cmake --build "$HOME/.cache/doroshell-native-build" --target doroshell-bundle --parallel 4
```

The assembled applications are under `native/upstream/runtime/bin` inside that build directory. Keep the build directory in place because the private panel and the unified input dialog use libraries and plugins from the build. Building does not register launchers, change the display or restart the desktop. The optional upstream targets fetch the reviewed LXQt sources via Git. The CMake default without the option builds only local components.

The Settings hub opens the native Start preferences, network chooser, input dialog, wallpaper and display preferences, and appearance controls. For a disposable test user, the following commands preview and register the applications and shortcuts. Invoke these from the assembled bin directory.

```sh
./doroshell-setup --plan
./doroshell-setup --apply
./doroshell-setup --session --plan
./doroshell-setup --session --apply
```

`--session` registers Print and Alt+F1 in LXQt, selects Xfwm4 with edge tiling and starts the Recent programs tracker at login. Native setup refuses competing key bindings. `--desktop` independently stages the PCManFM wallpaper desktop. Each scope has `--undo` and `--recover` and keeps a user-local journal. `doroshell-panel-profile` manages the next-login panel separately. The launcher registrar refuses to take over existing unowned desktop entries. Use a separate account to exercise all scopes on a machine with an existing RC2 install.

## Verification

Use `ctest --test-dir BUILD --output-on-failure` after building the default targets, including tests. Xvfb, Xfwm4, xauth and a private D-Bus session enable desktop integration tests. Configure `DOROSHELL_PRIVATE_XVFB` with the path to Xvfb. For the private NetworkManager fixture install python-dbusmock, an external test tool. No Python interpreter is needed by the new application binaries. The original RC2 source and its tests remain available for compatibility checks.

| Component | Native behavior |
| --- | --- |
| Start | Pinned list, search, GIO launching and actions, recent foreground programs, folder and portrait controls, desktop-file drag, session controls |
| Panel | 18 patches, including notification overflow input, the network button, calendar, clock and per-window close buttons in taskbar groups |
| Network | Wi-Fi scans, hotspots, credentials, Ethernet, and saved-connection context actions |
| Clipboard | Session-only history, format-preserving acquisition in a bounded child process, password hints, and coexistence with LXQt clipboard retention |
| Screenshots | Frozen desktop, region/window selection, annotations, crop precision controls, PNG output, clipboard ownership and handoff of the edited image to ScreenGrab |
| Window snapping | Native Xfwm4 window tiling |
| Display and pointer | Native refresh-rate confirmation/rollback helper, unified pointer controls, flat profiles, hotplug and per-device receipts |
| Wallpaper | Patched desktop, native preferences, isolated video worker and a checked next-login fallback to stock PCManFM |
| Appearance | Four Doro palettes, restorable theme settings and animated Doro cursors |

## Rust installation and login checks

A temporary-home install built the Rust workspace and the patched panel, desktop, input dialog and ScreenGrab from a local Git mirror. The installed updater selected the same build on a repeat run. The mixed-version acceptance test exercises the released C++ updater, changes the theme on Rust, rolls back to RC2 and checks that removal restores the original contents and permissions.

The private LXQt login test checks the panel, desktop and resident Start menu. With both fresh and stale XFConf settings, Xfwm4 leaves the X11 compositor selection unowned from launch. The saved-display autostart restores the test account’s 125% scale. The separate private display test uses a simulated NVIDIA control for VSync.

## Earlier RC2 installation and upgrade checks

The native bootstrap built the complete private runtime from a Git mirror of the development checkout in a temporary account on CachyOS. Pacman checked the host's existing dependencies. The staged update command selected the same revision on a repeat run. Removal restored the original absence of the Openbox config, panel and desktop autostarts and maintenance aliases.

A separate private Xvfb test started the real LXQt session manager and observed the bundled panel, PCManFM desktop, Recent programs tracker and snap helper running together. That test used a fresh temporary home, private session bus, and isolated autostart directories. It did not run a display manager, change a physical monitor or connect to a wireless network.

The RC2 migration tests cover launcher ownership, existing panel pins and configuration, interrupted writes, repeat application, updates and restoring the original RC2 paths. The native release-switch tests cover failure during an update, a withdrawn selection, rollback and a missing shared-library dependency. The screenshot suite exercises PNG handoff to the real patched ScreenGrab editor on a private X11 display.

The affected laptop, a physical Wi-Fi connection and the monitor manufacturer's refresh-rate behavior still require hardware acceptance. The public release is a candidate.
