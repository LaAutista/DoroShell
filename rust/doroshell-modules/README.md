# Optional settings

Use `doroshell-modules MODULE --plan` to preview the settings for the current user. `--apply` records their previous values and stages the selection. `--undo` restores those values. `--status` reports ownership and `--recover` finishes an interrupted change.

| Module | Setting |
| --- | --- |
| `single-desktop` | Sets the Xfwm4 workspace count to one. An LXQt login entry checks the saved selection with xfconfd. |
| `taskbar` | Configures grouping and button style on the stock LXQt panel with `--taskbar-style icons` or `standard`. |
| `taskbar-size` | Sets the DoroShell panel icon and task button size with `--taskbar-size small`, `medium`, or `large`. |
| `taskbar-drag` | Checks that the private panel has the task widget with built-in dragging. |
| `clipboard` | Adds the clipboard button beside the notification area and starts DoroClipboard at login. Included in a full installation. |
| `wallpaper-glass` | Enables wallpaper-derived glass. |
| `dolphin`, `kate` | Selects Dolphin for folders or Kate for plain text in both user MIME defaults files. |
| `file-manager` | Desktop setup supplies a Dolphin → PCManFM-Qt folder default and a Super+E home shortcut when the user has no preference. The stock Ctrl+Alt+E binding also opens the chosen file manager. |
| `dolphin-dark`, `kate-dark` | Selects Breeze Dark for the individual application when the DoroShell theme leaves the choice free. |
| `start-shortcut` | Binds Alt+F1 to Start. Replacing an existing personal binding requires `--replace-start-shortcut`. |

Maintenance uses a deployment claim to suspend a selection while it updates the underlying settings. Resuming keeps the selected options and records the new baseline. A conflicting edit to a managed key stops the operation. Other keys and personal additions are retained.

Switching from a native RC2 single-desktop receipt restores its Openbox settings before staging the Xfwm4 preference. Returning to RC2 restores the previous Xfwm4 preference and recreates a receipt understood by the older installer. If xfconfd is already running for this home, undo checks its current count and restores the owned value there too, so a later settings save keeps the rollback.

Run `cargo test --manifest-path rust/Cargo.toml -p doroshell-modules` for the temporary-home tests. The additional `real_xfconf_stage_rebase_undo_and_concurrent_edit` test runs with `-- --ignored` and starts its own session bus and xfconfd in a temporary home. For a privately extracted XFConf package, set `DOROSHELL_TEST_XFCONFD`, `DOROSHELL_TEST_XFCONF_BIN`, and `DOROSHELL_TEST_XFCONF_LIBDIR` to the daemon executable, binary directory, and library directory.
