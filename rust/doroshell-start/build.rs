// SPDX-License-Identifier: GPL-2.0-or-later
fn main() {
    // Fixed light style: the Doro palette is drawn by the .slint files, not the system theme.
    // Embedded files: the Doro portrait and icon must travel inside the binary.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-light".into()).embed_resources(slint_build::EmbedResourcesKind::EmbedFiles);
    slint_build::compile_with_config("ui/start.slint", config).unwrap();
}
