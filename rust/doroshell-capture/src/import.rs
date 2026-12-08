// SPDX-License-Identifier: GPL-2.0-or-later
//! Hand a finished screenshot to the patched ScreenGrab editor (port of native/capture/import.cpp).
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Run `editor --import-png` with the PNG on its standard input. Success means ScreenGrab decoded the
/// image and created its editor, which it reports as "IMPORTED\n" on standard output.
pub fn import_screenshot(png: &[u8], editor: &Path, timeout: Duration) -> bool {
    const EXPECTED: &[u8] = b"IMPORTED\n";
    if png.len() > 256 * 1024 * 1024 {
        return false;
    }
    // A real file, not a pipe: the editor reads to the end and nobody has to keep feeding it.
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(Into::into).unwrap_or_else(std::env::temp_dir);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos());
    let name = runtime.join(format!("doroshell-import-{}-{stamp}.png", std::process::id()));
    let Ok(mut file) = std::fs::File::options().read(true).write(true).create_new(true).open(&name) else { return false };
    let _ = std::fs::remove_file(&name);
    if file.write_all(png).is_err() || file.rewind().is_err() {
        return false;
    }
    let Ok(mut child) = Command::new(editor).arg("--import-png").stdin(file).stdout(Stdio::piped()).spawn() else { return false };
    let mut output = child.stdout.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    // std has no read with a deadline; the thread ends when the editor closes its output or exits.
    std::thread::spawn(move || {
        let mut buffer = [0; 32];
        while let Ok(count) = output.read(&mut buffer) {
            if count == 0 || send.send(buffer[..count].to_vec()).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut answer = Vec::new();
    while answer.len() < EXPECTED.len() {
        let Ok(part) = receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) else { break };
        answer.extend(part);
        if !EXPECTED.starts_with(&answer) {
            break;
        }
    }
    let accepted = answer == EXPECTED;
    if !accepted {
        let _ = child.kill();
        let _ = child.wait();
    }
    accepted
}
