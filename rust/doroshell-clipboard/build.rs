// SPDX-License-Identifier: GPL-2.0-or-later
fn main() {
    // Fixed light style: the Doro palette is drawn by the .slint file, not the system theme.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-light".into());
    slint_build::compile_with_config("ui/clipboard.slint", config).unwrap();
}
