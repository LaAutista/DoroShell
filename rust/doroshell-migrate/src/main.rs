// SPDX-License-Identifier: GPL-2.0-or-later
//! Kept under this name because older updaters expect it in every release.
use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("DoroShell no longer supports Openbox, so it cannot migrate or restore DoroShell RC2. Remove RC2 with its own remover, or remove a migrated installation with an older DoroShell release, first.");
    ExitCode::FAILURE
}
