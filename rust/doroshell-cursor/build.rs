// SPDX-License-Identifier: GPL-2.0-or-later
// A source distribution may omit the optional artwork; the tool then draws a plain spinner.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(bundled_art)");
    let art = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/cursors");
    println!("cargo::rerun-if-changed={}", art.display());
    if art.join("spin-doro.gif").is_file() && art.join("spin-doro-transparent.apng").is_file() {
        println!("cargo::rustc-cfg=bundled_art");
    }
}
