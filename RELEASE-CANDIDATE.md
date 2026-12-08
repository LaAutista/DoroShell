# DoroShell 0.4.0 development build

DoroShell’s applications, installer, updater and rollback tools are built with Rust. This development build targets Arch-based LXQt/X11 desktops with Xfwm4 and stages the window manager with compositing off. The release sources include the reviewed LXQt, PCManFM and ScreenGrab patches, their upstream revision pins, and the files needed to build them.

RC2's existing updater downloads a new Git revision, invokes its source verifier, and then calls `python3 deploy.py` directly. The small adapter at that path passes the revision, channel and arguments to the native bootstrap. The new runtime uses native executables for setup and subsequent updates.

Run the install command in the README for the first upgrade from 0.3.0-rc.2. Fresh installations use the Doro Start graphic. Existing pins and personal portraits carry over.

See the [verification notes](docs/native-rewrite.md) for isolated session, installation and recovery tests and for hardware coverage.
