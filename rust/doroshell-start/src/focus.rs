// SPDX-License-Identifier: GPL-2.0-or-later
//! Records which application gets the focus, so Recent programs also knows about programs
//! started outside Start. Only desktop IDs are stored: no titles, documents or URLs.
use crate::model::{identify_app, read_recent, update_history, Catalog};
use crate::x11::atom;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask, Window};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

const EXCLUDED: [&str; 7] = ["lxqt-leave.desktop", "lxqt-lockscreen.desktop", "lxqt-logout.desktop", "lxqt-shutdown.desktop", "lxqt-reboot.desktop", "lxqt-suspend.desktop", "lxqt-hibernate.desktop"];

struct Tracker {
    connection: RustConnection,
    catalog: Arc<Mutex<Arc<Catalog>>>,
    installed: PathBuf,
    root: Window,
    window: Window,
    last: String,
    active: u32,
    file: u32,
    gtk_id: u32,
    kind: u32,
    normal: u32,
    dialog: u32,
}

impl Tracker {
    fn property(&self, window: Window, property: u32, kind: impl Into<u32>, format: u8) -> Vec<u8> {
        let reply = self.connection.get_property(false, window, property, kind.into(), 0, 1024).ok().and_then(|cookie| cookie.reply().ok());
        reply.filter(|r| r.format == format && r.bytes_after == 0).map(|r| r.value).unwrap_or_default()
    }
    fn word(&self, window: Window, property: u32, kind: impl Into<u32>) -> u32 {
        self.property(window, property, kind, 32).get(..4).map_or(0, |b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn watch(&self, window: Window, mask: EventMask) {
        let _ = self.connection.change_window_attributes(window, &ChangeWindowAttributesAux::new().event_mask(mask));
    }
    fn select_active(&mut self) {
        let id = self.word(self.root, self.active, AtomEnum::WINDOW);
        if id == self.window {
            return;
        }
        if self.window != 0 {
            self.watch(self.window, EventMask::NO_EVENT);
        }
        self.window = id;
        self.last.clear();
        if id != 0 {
            self.watch(id, EventMask::PROPERTY_CHANGE);
            self.examine();
        }
        let _ = self.connection.flush();
    }
    fn examine(&mut self) {
        // When the installed program is removed or replaced, this old process stops recording.
        let same = match (std::fs::metadata(&self.installed), std::fs::metadata("/proc/self/exe")) {
            (Ok(a), Ok(b)) => a.ino() == b.ino() && a.dev() == b.dev(),
            _ => false,
        };
        let history = read_recent();
        if !same || !history.error.is_empty() || history.value["enabled"] != true {
            return;
        }
        let kind = self.word(self.window, self.kind, AtomEnum::ATOM);
        if kind != 0 && kind != self.normal && kind != self.dialog {
            return;
        }
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes.split(|b| *b == 0).next().unwrap_or_default()).into_owned();
        let names: Vec<String> = [self.file, self.gtk_id].iter().map(|a| self.property(self.window, *a, AtomEnum::ANY, 8)).filter(|s| !s.is_empty()).map(|s| text(&s)).collect();
        let classes: Vec<String> = self.property(self.window, AtomEnum::WM_CLASS.into(), AtomEnum::STRING, 8).split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| s.iter().map(|b| *b as char).collect()).collect();
        let catalog = self.catalog.lock().map(|c| c.clone()).unwrap_or_default();
        if let Some(key) = identify_app(&catalog, &names, &classes).filter(|key| key != &self.last && !EXCLUDED.contains(&key.as_str())) {
            if update_history(&key, None, false, None, None).is_ok() {
                self.last = key;
            }
        }
    }
}

/// Watch the active window on a thread of its own for as long as the X connection lasts.
pub fn start(catalog: Arc<Mutex<Arc<Catalog>>>, installed: PathBuf) {
    std::thread::spawn(move || {
        let Ok((connection, screen)) = x11rb::connect(None) else { return };
        let root = connection.setup().roots[screen].root;
        let a = |name: &str| atom(&connection, name);
        let (active, file, gtk_id, kind, normal, dialog) = (a("_NET_ACTIVE_WINDOW"), a("_KDE_NET_WM_DESKTOP_FILE"), a("_GTK_APPLICATION_ID"), a("_NET_WM_WINDOW_TYPE"), a("_NET_WM_WINDOW_TYPE_NORMAL"), a("_NET_WM_WINDOW_TYPE_DIALOG"));
        let mut tracker = Tracker { connection, catalog, installed, root, window: 0, last: String::new(), active, file, gtk_id, kind, normal, dialog };
        tracker.watch(root, EventMask::PROPERTY_CHANGE);
        tracker.select_active();
        // Nothing waits for a reply here, so the event selection must be sent explicitly.
        let _ = tracker.connection.flush();
        while let Ok(event) = tracker.connection.wait_for_event() {
            // Errors for windows that closed meanwhile arrive here too and are skipped.
            let Event::PropertyNotify(p) = event else { continue };
            if p.window == tracker.root && p.atom == tracker.active {
                tracker.select_active();
            } else if p.window == tracker.window && [tracker.kind, tracker.file, tracker.gtk_id, AtomEnum::WM_CLASS.into()].contains(&p.atom) {
                tracker.examine();
                let _ = tracker.connection.flush();
            }
        }
    });
}
