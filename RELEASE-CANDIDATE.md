# DoroShell 0.4.0 development build

DoroShell’s applications, installer, updater and rollback tools are built with Rust. This development build targets Arch-based LXQt/X11 desktops with Xfwm4 and stages the window manager with compositing off. The release sources include the reviewed LXQt, PCManFM and ScreenGrab patches, their upstream revision pins, and the files needed to build them.

This build no longer supports Openbox. It does not upgrade DoroShell 0.3.0-rc.2 or RC2, migrate RC2 accounts, or roll back to those releases. When RC2's updater calls `python3 deploy.py`, it gets that explanation. Remove those installations with their own remover first, then run the install command in the README. Fresh installations use the Doro Start graphic.

See the [verification notes](docs/native-rewrite.md) for isolated session, installation and recovery tests and for hardware coverage.
