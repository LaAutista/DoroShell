// SPDX-License-Identifier: GPL-2.0-or-later
fn main() {
    // Fixed style for the scroll bars; every colour else comes from the DoroShell theme (the Theme global).
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-light".into());
    slint_build::compile_with_config("ui/settings.slint", config).unwrap();
}
