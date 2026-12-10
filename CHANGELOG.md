# Changelog

## Unreleased

Taskbar icons are sharp. The medium taskbar size, the default, now uses 32-pixel icons in a slightly taller bar with a bigger Start orb. At 150% scale those icons are drawn at 48 pixels, a size icon themes ship; before, they were stretched to 42 pixels and looked soft. To switch an existing installation, run `~/.local/share/doroshell/native/current/bin/doroshell-modules taskbar-size --apply --taskbar-size medium`; `--undo` puts the previous size back.

"Control Panel" in the Start menu opens DoroShell Settings. It used to open LXQt's Configuration Center; that only opens now if DoroShell Settings is missing.

The taskbar and Start menu now have the glossy Windows 7 Aero look, in every theme colour. The taskbar is dark glass with a shine across its upper half, the Start button is a lit glass orb, open programs sit on a glass tile, the active one glows, and hovering lights a button. Start's frame has the same shine and a glowing edge; its program list is a dark well (light in light themes) with glossy highlighted rows, the search field is light with the magnifier on the right, and Shut Down is a glossy button. All of it is drawn by DoroShell itself, so it needs no compositor.

DoroShell no longer supports Openbox. It runs only on Xfwm4, with the compositor off. Existing DoroShell installations on Xfwm4 keep updating and removing as before, and an old Openbox placeholder in their records is dropped without touching any Openbox file. DoroShell 0.3.0-rc.2, RC2 and accounts migrated from RC2 still need Openbox, so the installer now refuses them with a short explanation instead of upgrading, rolling back to or restoring them. Remove those first with their own remover, or with an older DoroShell release for a migrated account. The Window manager settings link opens only the Xfwm4 settings.

A new full installation includes clipboard history: a clipboard button beside the notification area opens the list of recent copies. It used to require `--with clipboard`. Existing installations keep their current selection; add it with `doroshell-update --with clipboard`.

The Print key keeps opening DoroShell's screenshot tool, where you drag to select an area, and Alt+F1 keeps opening Start. LXQt's shortcut service holds its own copy of the shortcuts and wrote it back over DoroShell's changes the next time it saved, for example when the panel restarted after a theme change, so Print went back to a full-screen grab. DoroShell now restarts that service whenever it changes the shortcut file, so the service loads the new shortcuts.

Copied text and pictures stay on the clipboard after the program they came from is closed. X11 keeps a copy inside the program that made it, and nothing in a default DoroShell session took it over: DoroClipboard only started at login with the optional `clipboard` module, and even then it left a copy alone whenever the program also offered a private format, which browsers and most other programs do. Start's background service now starts DoroClipboard in every session, and DoroClipboard publishes the formats it kept the moment the source closes. Copies marked as passwords are still not kept.

Without a personal picture, the Start menu's portrait is the current Doro, the same picture as the Start button. It used to show an older Doro drawing, which is no longer shipped.

Start, Settings and the other DoroShell windows open at 100% on a new installation. Before, on a laptop with a small, sharp screen they guessed their size from the screen's physical size and could open at almost double size (192% on a 16-inch 2560x1600 panel) until a scale was saved. Your own Xft.dpi setting is still kept, and a scale saved in DoroShell still takes priority.

Editing a saved network preserves its DNS-over-TLS names and routing settings. You can undo an IPv4 or IPv6 checkbox change before pressing OK, and disabling one Wi-Fi adapter leaves the other adapters connected. The Center reports which priority changes were saved if authorization fails.

When an existing DoroShell theme first gains application appearance support, the next LXQt login applies the saved Dark or Light choice. Later logins and updates preserve personal GTK changes.

Network settings are DoroShell's own, in the Windows 7 style: a Network and Sharing Center with the connection map, Change adapter settings, adapter status and properties, IPv4 and IPv6 properties (automatic or static address and DNS), Manage wireless networks with priorities, and hidden networks. "Advanced settings…" in the Wi-Fi window and DoroShell Settings open it; nm-connection-editor is no longer used. Enterprise (802.1X) and WEP networks are not set up here.

Xfwm4’s window menu now opens at your saved UI scale from the start of an LXQt session. You can open it with Alt+Space or by right-clicking a title bar.

A fresh CachyOS install offers Gamer Essentials once. The optional apps stay installed when DoroShell is removed.

DoroShell Settings is now a Windows 7 style Control Panel drawn in the current theme. It has categories with icons, back and forward, and search. The Appearance and Personalization page has theme tiles, a preview that grows with the chosen scale, the scaling sizes and a "Use dark theme for all applications" switch. OK, Cancel and Apply change only what you changed.

Applications are dark by default. GTK 3 and 4, Qt and KDE programs, and programs that ask the desktop portal (Electron, Flatpak, Qt 6 with the portal theme) all get the dark appearance. Heretic always uses it; for the other themes it can be switched off in Settings. Restoring the previous theme gives back your own GTK settings and colour scheme, and keeps changes you made yourself in the meantime.

Heretic is blood red: deep red title bars, crimson highlights and near-black surfaces, with no pink or blue left. It is the same across the theme, Start and the Wi-Fi window. Active title bars in every theme have a glass gloss.

Title bars and their font are brought to the saved UI scale at every login.

Desktop folders, mounted drives and Super+E open in the preferred file manager. The desktop uses Dolphin when available and retains a personally selected file manager.

RC2 upgrades now install missing `doroshell-update` and `doroshell-remove` commands. Previously migrated accounts get them on their next update. The updater follows the installed release channel, and personal commands at either path are preserved.

Click the red × beside a window in a taskbar group to close just that window. The application can still ask you to save your work.

UI scale now reaches more of the desktop. Start opens at the chosen size instead of cutting off its
buttons, window title bars and their buttons grow with the scale, and DoroShell windows such as Start
follow a scale change without signing out. The taskbar, desktop, folders and other Qt programs still
pick up a new scale at the next login.

## 0.3.0-rc.2 — Start menu

Restore the original Start menu spacing, icons, portrait frame and grouped folder links across all four palettes.

## 0.3.0-rc.1 — C++ rewrite

Add the native CMake build, isolated desktop applications and C++ installation tools. See [build and migration status](docs/native-rewrite.md).
## 0.2.0-dev — 2026-11-14

- Improve hidden notification icons across the four themes. On a fresh CachyOS
  login, the dark notification bell went from 1.73:1 to 3.91:1 contrast with
  the Windows Doro popup. White app icons also stay visible.
- Support UTF-8 panel settings and launcher paths in Latin-1 LXQt sessions.
  Installation, repeat and exact undo passed on an official CachyOS LXQt guest.

- Fix screenshots on two or more monitors that share one fractional scale (for example
  150% everywhere): the full desktop was saved wider than the screen with a black gap,
  and selections were offset. The capture now works in physical pixels whenever several
  monitors are scaled, as it already did when their scales differed. Check with
  `tests/check_capture_mixed_scale_x11.py`.

- Fix edge snapping restoring the wrong size: the size remembered for a snapped window
  was kept after that window closed, and a later window that received the same X11
  identifier was "restored" to it. Remembered sizes now end when their window is
  destroyed. Check with `tests/check_snap_lifetime_x11.py`.

- Core now stages a combined native Mouse and Touchpad page and seeds flat acceleration for supported mice at first login. Existing choices survive upgrades. A missing Openbox or LXQt panel package can now be installed before checking its system defaults.
- Fresh core installs include Advanced display controls and the Dolphin/Ark archive menu. Both native builders acquire their own pinned build tools.

- Install on a fresh LXQt/Openbox login: a profile whose `panel.conf` holds only
  plugin overrides (no `[panel1]`) and that has no `rc.xml` yet used to stop with
  "Plan blocked" and leave only a source checkout behind. The installer now resolves
  the effective configuration from the system defaults, writes it into the profile
  with the user's keys kept, and restores the originals on `--undo`. Remaining
  refusals name the missing file and the way out, and the final `Status:` line
  separates plan only, blocked, and deployed-awaiting-login.

- Left-clicking a notification icon that only offers a menu (AppIndicator icons, such
  as the network applet in indicator mode) now opens that menu instead of doing
  nothing, on the bar and in the hidden-icons popup (patch 0015).

- Fix an interrupted install that could neither be recovered nor undone: when a step
  (snapping, single desktop) had already rewritten the Openbox configuration that an
  earlier step or the system defaults had recorded, `--recover` refused it as a
  personal edit. Recovery now accepts that file when it holds exactly what the
  interrupted step's own record produces; any other change is still refused.
  The same record now completes a removal that stopped after a step had restored
  its files and deleted its manifest, which previously ended in "Changed pending
  module inventory".
  Finishing an interrupted restore no longer leaves empty settings files where
  none existed before the install.

- Fix hidden notification icons that did nothing when clicked: the open hidden-icons
  popup kept the pointer, so an application that answers a click with its own menu or
  window (GTK applets, legacy XEmbed icons) was refused. The popup now closes before
  the click is forwarded (patch 0014). Icons with an imported menu are unchanged.

- Fix the native panel using most of a CPU core: the clock and the Show Desktop
  edge button each re-requested a layout on every layout pass (patch 0013).

- Survive system updates: native desktop and taskbar builds now check their
  libraries at login. If an update removed one, the stock program runs for that
  session while DoroShell rebuilds against the system's current LXQt in the
  background and notifies you; the new build is used from the next login. The
  desktop build now follows the installed PCManFM release instead of pinning
  2.4.0. See [rebuilding after system updates](docs/native-rebuild.md).

- Fix unreadable taskbar group popups in dark themes: the panel's built-in light
  `LXQtGroupPopup` background (and checked-button / Show Desktop edge hover
  colors) were never overridden by the theme file, so Heretic drew light text on
  light pink. Theme files now override every colored built-in panel selector; a
  regression test parses patch 0001 to keep it that way.

- Mouse & Touchpad: add **No acceleration on all mice**, including mice
  connected later. The login helper now watches XInput device additions and
  reapplies saved choices; reconnected devices archive the old instance's receipt
  and are applied fresh. Per-device choices override the switch.

- Mouse & Touchpad: disable acceleration on libinput mice that offer the flat
  profile, using the same saved-choice, login reapply and exact-restore flow as
  evdev profile -1. Receipt validation now accepts the libinput property. Mock and
  read-only device checks pass; not applied live, and hotplug still needs Refresh.

- Mark US federal holidays (US locale) and daylight-saving begin/end days in the
  clock calendar with bold underline and tooltips (`0012` panel patch). Native Qt
  offscreen checks and a real-flag compile pass; no full rebuild or live check.

- Validate both supplied and resolved build/prefix paths; refuse symlink aliases
  introducing CMake separators or control characters before build writes.

- Select pinned build-tools 2.4/2.5 from liblxqt development metadata before
  acquisition. Add actionable read-only preflight, prepared-prefix selection,
  build provenance and dependency-aware deployment cache reuse. A real private
  2.5 build/staging passes; no host installation, version bypass or runtime claim.

- Fix compact calendar popup bounds: reserve space for a required scrollbar and
  respect the available work area without expanding it to the panel edge. Add
  native Qt offscreen source regressions. A later full build passes with matching
  cached liblxqt 2.4/build-tools 2.4 in a private prefix; default host liblxqt 2.5
  still needs compatible dependencies. No system install, version bypass or live
  update. A separate independent full build also passed all 1,367 steps without
  installing or executing the panel.

- Document already-shipped automatic fullscreen wallpaper pause: default-on with
  opt-out, monitor/workspace scope, independent reasons and polling delay. Correct
  stale unpublished-isolation wording using source history; retain historical
  private-test and live-deployment boundaries. No runtime behavior change.

- Add read-only application Properties with selectable bounded GIO metadata,
  explicit missing/stale status and native keyboard-context invocation. Preserve
  native popup/modal ownership, preferences and return focus; no Exec/file access
  or new helper dependency. Clarify setup versus bootstrap/deploy package behavior.

- Add a default-off Recent Documents submenu reading bounded shared desktop XBEL
  metadata on explicit open. Use a cancellable worker, omit private/unsupported
  entries, keep availability unverified and launch only through GIO on selection.
  No target scans, shared-history changes or portable history export. Install the
  helper in runtime/toolkit with existing conflict-aware lifecycle handling.

- Add actual GIO disposable catalog acceptance for desktop overrides, duplicate
  names, Unicode/localized search, registered Flatpak export roots and event-driven
  updates with pin/focus retention. Verify installed helpers and repeat/removal;
  no runtime defect reproduced and no catalog/installer behavior changed.

- Connect Start results to right-hand places/options/session controls with bounded
  Right/Left focus traversal. Skip unavailable/separator rows, preserve surviving
  folder focus across rebuilds and reveal scrolled targets. Keep text editing,
  Tab, native popup/modal ownership and existing action dispatch; no new layout.

- Refresh Start's cached wallpaper surface after Qt's initial show completes so
  the first backdrop paint uses the mapped popup coordinates. Add first-paint and
  fractional-alpha/texture tests; retain decode fallback, themes and X11 mask.
  Synthetic evidence does not establish the cause of reported live color/edge issues.

- Record combined cross-revision upgrade/recovery/removal and installed-toolkit
  acceptance on `660de77`, without runtime changes. Clarify old-program retention
  limits, full-source versus reduced-toolkit entrypoints and current publication
  versus historical live evidence. Restore the requested Windows 7-only layout
  priority while keeping the full functionality/reference inventory.

- Add bounded read-only power capability checks, truthful disabled/authorization
  states and primary-button consistency without changing native session dispatch.

- Add editable Start folder-link separators, noninteractive collapsed rendering,
  versioned path-free portability and disposable/offscreen lifecycle checks.

- Complete bounded Start search/results keyboard navigation: Up enters the last
  usable result, list-edge arrows return to search, Home/End skip unusable rows,
  Tab includes results, and focused rebuilds retain selection. Preserve text editing,
  nested menu/Escape behavior and fake-tested Enter; guard disabled/stale rows.

- Add optional recent-app age retention, off by default, with local launch timestamps,
  event-driven expiry, bounded legacy validation and visible save failures. Portable
  preferences carry the policy only; history/timestamps stay private. No background
  polling or new history backups for timed operations; older backups remain intact.

- Extend explicit custom config roots to snapping and combined single-desktop,
  relocating only XML/autostart config. Share writer locks, preserve unrelated XML
  and exact original programs/modes, refuse root/path/ownership conflicts, and keep
  conservative interrupted shared-file recovery. No live activation or XDG migration.

- Fix custom config-root symlink-ancestor refusal in module/setup paths: an in-home
  alias could redirect XML writes into reserved storage. Check root, target and
  ownership path components before writes; retain strict environment mismatch checks.
  Make three temporary-home fixtures bind their own config environment.

- Add bounded explicit config-root support for the config-only single-desktop adapter
  through deploy/setup/local bootstrap, with recorded choice, root/path conflict refusal,
  phased recovery and exact undo. Preserve default configs and unrelated XML; no
  runtime/data/state relocation or live activation. Other custom-root combinations refuse.

- Add optional `start-shortcut` deployment/bootstrap/setup support for Alt+F1, with
  current/proposed preview, explicit custom replacement, recorded review/ownership,
  interrupted recovery and exact restoration. Preserve unrelated bytes and refuse
  subsequent shortcut-file edits; no live shortcut reload or default takeover.

- Reject invalid options and conflicting actions before prerequisite authentication
  in bootstrap and the README downloader. Keep the downloader's option set small;
  local bootstrap/deploy retain advanced operations. Test zero external commands
  for malformed requests and catalog compatibility for valid module selections.
- Restore automatic, explicitly approved prerequisite stages in the copy-paste
  installer: curl, Git/Python and missing PySide6/GIO validation imports. Print plans,
  keep normal sudo/pacman confirmation, stop on cancellation/failure and revalidate
  before module/configuration writes. Plan/`--no-packages` never install. Add scoped
  `deploy.py --prerequisites` guidance and actionable import diagnostics.
- Carry explicit `--panel panelN` through bootstrap/deploy, record it for repeat and
  recovery, and validate selection before package/build/managed writes. Resume saved
  first-profile staging after interruption. Retain exact undo and legacy single-panel
  records; newer explicit-choice schemas are refused by older installers.
  Acquisition needs Git/Python already available; explicit validation needs PySide6/GIO.
- Add explicit `panel/profile.py prepare --panel panelN` for standard multi-panel
  profiles through the existing prepared-plan/setup workflow. Preserve other INI
  sections and selected geometry; refuse shared/ambiguous widgets instead of guessing.
  Package the layout helper and target sizing, clipboard and Quick Launch changes
  to the unique DoroShell panel. Deploy/bootstrap now reuse this adapter explicitly.
- Recover a completed native-panel step after the unrelated stock LXQt layout gains
  a second panel. Verify the recorded output bytes/modes first and retain the stock
  layout; unfinished work still requires a valid supported preparation.
- Update bootstrap and handoff instructions for the public repository: curl/Git need
  no GitHub CLI, account or token. Anonymous fetch disables credential helpers and
  terminal prompts per command. Preserve complete-download-before-execution checks.
- Document single-desktop's next-login boundary and verify repeat, scoped XML edits,
  conflict refusal and exact restoration in disposable files.

- Install the existing `single-desktop` module by default: Openbox gets one desktop, so
  Ctrl+Alt+arrows, Win+F1–F4 and the desktop scroll wheel no longer switch desktops.
  Re-enable in DoroShell Settings → Taskbar & Windows → One desktop → Restore previous
  settings, or `deploy.py --modules single-desktop --remove --apply`. Existing installs
  keep their recorded modules; add it with `deploy.py --modules single-desktop --apply`.
- Accept LXQt's default single-panel layout, which has `[panel1]` but no `panels=` key.
  The capability check refused it, blocking updates on stock CachyOS LXQt setups.
- Move stock Quick Launch applications into native taskbar pins on first install, so a
  pinned app and its running window share one button instead of appearing twice.
  Folder links, custom commands, missing files and ambiguous window identities stay in
  Quick Launch. Existing installs can opt in with `panel/profile.py merge-quicklaunch`
  (preview with `preview-merge-quicklaunch`); the previous profile is backed up first.
- Upgrade a Start button that still shows the plain stock `start.svg` to the bundled Doro
  artwork, as fresh installs already do. A personal picture is never replaced.
- Separate read-only runtime profile capability, bounded system-rule intent and
  unverified current initialization on Mouse & Touchpad. Flag incomplete/conflicting
  evidence; never infer disabled acceleration from a missing property or stale log.
- Integrate the DoroShell Mouse & Touchpad page with the installed toolkit, declared
  Xlib/udev dependencies, stable opt-in login helper, recorded autostart ownership,
  explicit stop/restoration and guarded program removal/undo. Preserve inactive
  preferences and archive ended-session receipts before retirement. No native LXQt
  UI patch, driver/system-rule change, physical input or login acceptance is claimed.
- Fix recovery adopting user edits to completed modules and then overwriting them
  on undo. Persist and verify completed-step bytes/modes in format-2 journals.
- Validate journal versions, progress, requests and snapshots before CLI recovery,
  finalization or undo. Keep completed legacy undo; refuse legacy pending journals
  without historical evidence and ambiguous interrupted shared-file changes.
- Preserve complete current source and owner-requested Doro artwork, original GIF,
  transparent APNG and selected wallpapers in a hash-catalogued baseline (`dee97b4`).
  Retain newer upstream provenance and design work (`36929b2`).
- Use authenticated GitHub CLI acquisition for the existing private repository; no visibility change or tokens in URLs.
- Add a download-first bootstrap and capability-aware Arch/LXQt/X11 orchestration
  over existing installers, official package checks, versioned native builds,
  scoped updates/removal and explicit development/stable distinction.
- Preserve panel profiles during native runtime upgrades. Retain first-install
  originals and add private deployment journals with conflict-checked exact undo.
- Make legacy cursor writes atomic with pending hash/mode recovery and conflict refusal.
- Add disposable-home/fault/capability tests and a complete laptop/AI handoff.
- No personal activation, mode/VSync change, OS package installation, clean OS or
  login acceptance is claimed. Physical display mismatch remains unresolved.

## Earlier development checkpoints

Git history and RELEASE-CANDIDATE.md record the earlier functional increments:
ranked Start search, folder cascades, portable preferences, clipboard, theme/cursor
tools, native panel/tray, screenshot editing/delayed capture, native Background and
isolated decoder, guarded Advanced controls and schema-2 diagnostics. The 2026-11-09
core-candidate tag predates these later changes and the portable installer.
