// SPDX-License-Identifier: GPL-2.0-or-later
//! The X11 CLIPBOARD selection: reading it, watching it and owning it, including INCR transfers both ways.
use crate::entry::Entry;
use std::rc::Rc;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub struct X {
    pub conn: RustConnection,
    pub window: Window,
    clipboard: Atom,
    targets: Atom,
    incr: Atom,
    property: Atom,
}

impl X {
    pub fn connect() -> Option<X> {
        let (conn, screen) = x11rb::connect(None).ok()?;
        let window = conn.generate_id().ok()?;
        let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        conn.create_window(0, window, conn.setup().roots[screen].root, 0, 0, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &aux).ok()?;
        let atom = |name: &[u8]| Some(conn.intern_atom(false, name).ok()?.reply().ok()?.atom);
        let (clipboard, targets, incr, property) = (atom(b"CLIPBOARD")?, atom(b"TARGETS")?, atom(b"INCR")?, atom(b"DOROSHELL_CLIPBOARD")?);
        Some(X { conn, window, clipboard, targets, incr, property })
    }

    fn atom(&self, name: &str) -> Option<Atom> {
        Some(self.conn.intern_atom(false, name.as_bytes()).ok()?.reply().ok()?.atom)
    }

    pub fn owner(&self) -> Window {
        self.conn.get_selection_owner(self.clipboard).ok().and_then(|cookie| cookie.reply().ok()).map_or(0, |reply| reply.owner)
    }

    /// Ask for an XFIXES event whenever the clipboard gets a new owner or loses it.
    pub fn watch(&self) -> Option<()> {
        self.conn.xfixes_query_version(5, 0).ok()?.reply().ok()?;
        let mask = SelectionEventMask::SET_SELECTION_OWNER | SelectionEventMask::SELECTION_WINDOW_DESTROY | SelectionEventMask::SELECTION_CLIENT_CLOSE;
        self.conn.xfixes_select_selection_input(self.window, self.clipboard, mask).ok()?;
        self.conn.flush().ok()
    }

    /// True for the event that reports another program's copy.
    pub fn changed(&self, event: &Event) -> bool {
        matches!(event, Event::XfixesSelectionNotify(e) if e.selection == self.clipboard && e.owner != self.window && e.owner != x11rb::NONE)
    }

    /// True for the event that reports the clipboard's owner leaving without a successor.
    pub fn lost(&self, event: &Event) -> bool {
        matches!(event, Event::XfixesSelectionNotify(e) if e.selection == self.clipboard && e.owner == x11rb::NONE)
    }

    fn wait(&self, deadline: Instant, mut wanted: impl FnMut(&Event) -> bool) -> Option<Event> {
        loop {
            match self.conn.poll_for_event().ok()? {
                Some(event) if wanted(&event) => return Some(event),
                Some(_) => {}
                None if Instant::now() > deadline => return None,
                None => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    fn read(&self, limit: usize) -> Option<GetPropertyReply> {
        let reply = self.conn.get_property(true, self.window, self.property, AtomEnum::ANY, 0, (limit / 4 + 1) as u32).ok()?.reply().ok()?;
        if reply.bytes_after > 0 {
            let _ = self.conn.delete_property(self.window, self.property);
            return None;
        }
        Some(reply)
    }

    /// One target of the current clipboard, at most `limit` bytes. Must not share a connection with a thread reading events.
    pub fn fetch_atom(&self, target: Atom, limit: usize) -> Option<GetPropertyReply> {
        let deadline = Instant::now() + Duration::from_secs(1);
        self.conn.convert_selection(self.window, self.clipboard, target, self.property, x11rb::CURRENT_TIME).ok()?;
        self.conn.flush().ok()?;
        let Event::SelectionNotify(done) = self.wait(deadline, |e| matches!(e, Event::SelectionNotify(n) if n.target == target))? else { return None };
        if done.property == x11rb::NONE {
            return None;
        }
        let mut reply = self.read(limit)?;
        if reply.type_ != self.incr {
            return Some(reply);
        }
        // INCR: the owner writes one piece each time the property is deleted; an empty piece ends it.
        reply.value.clear();
        loop {
            self.wait(deadline, |e| matches!(e, Event::PropertyNotify(n) if n.atom == self.property && n.state == Property::NEW_VALUE))?;
            let piece = self.read(limit)?;
            // A notification left over from an earlier write finds the property already taken.
            if piece.type_ == x11rb::NONE {
                continue;
            }
            if piece.value.is_empty() {
                reply.type_ = piece.type_;
                return Some(reply);
            }
            reply.value.extend_from_slice(&piece.value);
            if reply.value.len() > limit {
                return None;
            }
        }
    }

    pub fn fetch(&self, target: &str, limit: usize) -> Option<Vec<u8>> {
        Some(self.fetch_atom(self.atom(target)?, limit)?.value)
    }

    /// Names of the formats the clipboard owner offers.
    pub fn target_names(&self) -> Vec<String> {
        let Some(reply) = self.fetch_atom(self.targets, 4096) else { return Vec::new() };
        let atoms: Vec<Atom> = reply.value32().map(Iterator::collect).unwrap_or_default();
        let name = |atom| Some(String::from_utf8_lossy(&self.conn.get_atom_name(atom).ok()?.reply().ok()?.name).into_owned());
        atoms.into_iter().filter_map(name).collect()
    }
}

struct Transfer {
    requestor: Window,
    property: Atom,
    kind: Atom,
    data: Vec<u8>,
    sent: usize,
}

/// What this program currently offers as the clipboard, and the large replies still being sent.
#[derive(Default)]
pub struct Owner {
    serving: Option<(Rc<Entry>, bool)>,
    transfers: Vec<Transfer>,
}

impl Owner {
    /// Become the clipboard owner with `entry`. `replay` marks a pick from the history.
    pub fn publish(&mut self, x: &X, entry: Rc<Entry>, replay: bool) -> bool {
        let _ = x.conn.set_selection_owner(x.window, x.clipboard, x11rb::CURRENT_TIME);
        let owned = x.owner() == x.window;
        self.serving = owned.then_some((entry, replay));
        owned
    }

    fn piece(&self, x: &X) -> usize {
        (x.conn.maximum_request_bytes() / 2).min(256 * 1024)
    }

    /// Fill the requested property. Returns false when the request cannot be answered.
    fn answer(&mut self, x: &X, request: &SelectionRequestEvent, property: Atom) -> Option<()> {
        let (entry, replay) = self.serving.as_ref().filter(|_| request.selection == x.clipboard)?;
        if request.target == x.targets {
            let mut atoms = vec![x.targets];
            for name in entry.targets() {
                atoms.push(x.atom(&name)?);
            }
            return x.conn.change_property32(PropMode::REPLACE, request.requestor, property, AtomEnum::ATOM, &atoms).ok().map(drop);
        }
        let name = x.conn.get_atom_name(request.target).ok()?.reply().ok()?.name;
        let (kind, data) = entry.data(std::str::from_utf8(&name).ok()?, *replay)?;
        let kind = x.atom(&kind)?;
        if data.len() <= self.piece(x) {
            return x.conn.change_property8(PropMode::REPLACE, request.requestor, property, kind, &data).ok().map(drop);
        }
        // Too large for one request: announce INCR and send pieces as the requestor deletes the property.
        let aux = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY);
        x.conn.change_window_attributes(request.requestor, &aux).ok()?;
        x.conn.change_property32(PropMode::REPLACE, request.requestor, property, x.incr, &[data.len() as u32]).ok()?;
        self.transfers.push(Transfer { requestor: request.requestor, property, kind, data, sent: 0 });
        Some(())
    }

    /// Feed every X event here while owning, or after having owned, the clipboard.
    pub fn handle(&mut self, x: &X, event: &Event) {
        match event {
            Event::SelectionRequest(request) => {
                // Clients from before ICCCM 2 leave the property empty and mean the target atom.
                let property = if request.property == x11rb::NONE { request.target } else { request.property };
                let answered = self.answer(x, request, property).is_some();
                let notify = SelectionNotifyEvent {
                    response_type: SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: request.time,
                    requestor: request.requestor,
                    selection: request.selection,
                    target: request.target,
                    property: if answered { property } else { x11rb::NONE },
                };
                let _ = x.conn.send_event(false, request.requestor, EventMask::NO_EVENT, notify);
            }
            Event::SelectionClear(clear) if clear.selection == x.clipboard => self.serving = None,
            Event::PropertyNotify(notify) if notify.state == Property::DELETE => {
                let piece = self.piece(x);
                if let Some(index) = self.transfers.iter().position(|t| t.requestor == notify.window && t.property == notify.atom) {
                    let transfer = &mut self.transfers[index];
                    let end = (transfer.sent + piece).min(transfer.data.len());
                    let _ = x.conn.change_property8(PropMode::REPLACE, transfer.requestor, transfer.property, transfer.kind, &transfer.data[transfer.sent..end]);
                    if transfer.sent == end {
                        // Done: stop listening to the other program's window.
                        let _ = x.conn.change_window_attributes(transfer.requestor, &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT));
                        self.transfers.remove(index);
                    } else {
                        transfer.sent = end;
                    }
                }
            }
            // A requestor that went away never asks for the rest.
            Event::DestroyNotify(gone) => self.transfers.retain(|t| t.requestor != gone.window),
            _ => {}
        }
        let _ = x.conn.flush();
    }
}
