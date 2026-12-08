// SPDX-License-Identifier: GPL-2.0-or-later
//! doroshell-config-input: opens Keyboard and Mouse Settings from the directory this program is installed in.
fn main() {
    let bundle = std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.display().to_string())).unwrap_or_default();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(doroshell_input::launch::launch(&bundle, &arguments, "/usr/bin"));
}
