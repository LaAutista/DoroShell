// SPDX-License-Identifier: GPL-2.0-or-later
//! X11 pieces the toolkit does not provide: placement on the pointer's monitor, the window
//! shape (no compositor, so the portrait corner is cut with the Shape extension), and
//! dragging an application out of the menu as an XDND source.
use std::path::Path;
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{self, AtomEnum, ConnectionExt, EventMask, Rectangle, Window};
use x11rb::protocol::{randr::ConnectionExt as _, shape, Event};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub fn atom(connection: &RustConnection, name: &str) -> u32 {
    connection.intern_atom(false, name.as_bytes()).ok().and_then(|cookie| cookie.reply().ok()).map_or(0, |reply| reply.atom)
}

fn cardinals(connection: &RustConnection, window: Window, property: u32, kind: impl Into<u32>, count: u32) -> Option<Vec<u32>> {
    Some(connection.get_property(false, window, property, kind.into(), 0, count).ok()?.reply().ok()?.value32()?.collect())
}

/// The monitor under the pointer and the part of it panels leave free: (x, y, width, height) in pixels.
pub struct Screen {
    pub work: (i32, i32, i32, i32),
    pub monitor: (i32, i32, i32, i32),
    /// The scale winit gives a new window: WINIT_X11_SCALE_FACTOR, else Xft.dpi / 96, else its
    /// guess from the monitor's physical size.
    pub scale: f32,
}

type Monitor = x11rb::protocol::randr::MonitorInfo;

fn monitors(connection: &RustConnection, root: Window) -> Vec<Monitor> {
    connection.randr_get_monitors(root, true).ok().and_then(|cookie| cookie.reply().ok()).map(|reply| reply.monitors).unwrap_or_default()
}

/// The scale a winit window started now would get, on the primary monitor.
pub fn ui_scale() -> f32 {
    x11rb::connect(None).map_or(1.0, |(connection, number)| {
        let root = connection.setup().roots[number].root;
        let all = monitors(&connection, root);
        scale(&connection, root, all.iter().find(|m| m.primary).or(all.first()))
    })
}

/// What winit 0.30 does, in its order: WINIT_X11_SCALE_FACTOR (a number, or "randr" for the
/// physical guess), then Xft.dpi / 96, then the physical guess. Assuming 1.0 without Xft.dpi made
/// the menu miss that it was drawn at 192% on a small 2560x1600 laptop panel.
fn scale(connection: &RustConnection, root: Window, monitor: Option<&Monitor>) -> f32 {
    let physical = || monitor.map_or(1.0, |m| physical_scale(m.width.into(), m.height.into(), m.width_in_millimeters, m.height_in_millimeters));
    let variable = std::env::var("WINIT_X11_SCALE_FACTOR").unwrap_or_default();
    if variable.eq_ignore_ascii_case("randr") {
        return physical();
    }
    let numeric = variable.parse::<f32>().ok().filter(|s| s.is_finite() && *s > 0.0);
    let xft = || {
        let reply = connection.get_property(false, root, AtomEnum::RESOURCE_MANAGER, AtomEnum::STRING, 0, u32::MAX / 4).ok()?.reply().ok()?;
        let dpi = String::from_utf8_lossy(&reply.value).lines().find_map(|line| line.strip_prefix("Xft.dpi:")?.trim().parse::<f32>().ok())?;
        Some(dpi / 96.0).filter(|s| *s > 0.0)
    };
    numeric.or_else(xft).unwrap_or_else(physical)
}

/// winit 0.30's calc_dpi_factor: pixels per millimetre against 96 dpi, in steps of 1/12, at least 1.
/// A monitor that reports no size, or an absurd result, gives 1.
fn physical_scale(width: u32, height: u32, width_mm: u32, height_mm: u32) -> f32 {
    if width_mm == 0 || height_mm == 0 {
        return 1.0;
    }
    let ppmm = ((f64::from(width) * f64::from(height)) / (f64::from(width_mm) * f64::from(height_mm))).sqrt();
    let factor = ((ppmm * (12.0 * 25.4 / 96.0)).round() / 12.0).max(1.0);
    if factor <= 20.0 { factor as f32 } else { 1.0 }
}

pub fn screen() -> Option<Screen> {
    let (connection, number) = x11rb::connect(None).ok()?;
    let root = &connection.setup().roots[number];
    let area = cardinals(&connection, root.root, atom(&connection, "_NET_WORKAREA"), AtomEnum::CARDINAL, 4).filter(|a| a.len() == 4);
    let mut monitor = (0, 0, i32::from(root.width_in_pixels), i32::from(root.height_in_pixels));
    let pointer = connection.query_pointer(root.root).ok()?.reply().ok()?;
    let monitors = monitors(&connection, root.root);
    let inside = |m: &&Monitor| (m.x..m.x + m.width as i16).contains(&pointer.root_x) && (m.y..m.y + m.height as i16).contains(&pointer.root_y);
    let under = monitors.iter().find(inside);
    if let Some(m) = under {
        monitor = (m.x.into(), m.y.into(), m.width.into(), m.height.into());
    }
    // Without a window manager there is no work area: the whole monitor is free.
    let area = area.map_or(monitor, |a| (a[0] as i32, a[1] as i32, a[2] as i32, a[3] as i32));
    let (x, y) = (area.0.max(monitor.0), area.1.max(monitor.1));
    let (right, bottom) = ((area.0 + area.2).min(monitor.0 + monitor.2), (area.1 + area.3).min(monitor.1 + monitor.3));
    Some(Screen { work: (x, y, right - x, bottom - y), monitor, scale: scale(&connection, root.root, under) })
}

/// Rows of a rounded rectangle, as the Shape extension wants them.
fn rounded(x: f32, y: f32, width: f32, height: f32, radius: f32) -> Vec<Rectangle> {
    let (x, y, width, height, r) = (x.round() as i32, y.round() as i32, width.round() as i32, height.round() as i32, radius.round() as i32);
    let mut rows: Vec<Rectangle> = (0..r)
        .flat_map(|i| {
            let dy = r as f32 - i as f32 - 0.5;
            let inset = (r as f32 - (r as f32 * r as f32 - dy * dy).sqrt()).round() as i32;
            let row = |top: i32| Rectangle { x: (x + inset) as i16, y: top as i16, width: (width - 2 * inset) as u16, height: 1 };
            [row(y + i), row(y + height - 1 - i)]
        })
        .collect();
    rows.push(Rectangle { x: x as i16, y: (y + r) as i16, width: width as u16, height: (height - 2 * r) as u16 });
    rows
}

/// Cut the Start window to its frame plus the portrait standing above it.
pub fn shape_menu(window: Window, width: f32, height: f32, scale: f32) {
    let Ok((connection, _)) = x11rb::connect(None) else { return };
    let mut rows = rounded(2.0 * scale, 58.0 * scale, width - 4.0 * scale, height - 60.0 * scale, 15.0 * scale);
    rows.extend(rounded(width * 0.8 - 44.0 * scale, 2.0 * scale, 88.0 * scale, 88.0 * scale, 11.0 * scale));
    let _ = shape::rectangles(&connection, shape::SO::SET, shape::SK::BOUNDING, xproto::ClipOrdering::UNSORTED, window, 0, 0, &rows);
    let _ = connection.flush();
}

/// One drag of a file out of the menu, driven by `tick` until it reports the outcome.
pub struct Drag {
    connection: RustConnection,
    root: Window,
    source: Window,
    own: Window,
    uri: Vec<u8>,
    time: u32,
    target: Option<(Window, u32)>,
    accepted: bool,
    last: (i16, i16),
    dropped: Option<Instant>,
    atoms: Atoms,
}

struct Atoms {
    aware: u32,
    selection: u32,
    enter: u32,
    position: u32,
    status: u32,
    leave: u32,
    drop: u32,
    finished: u32,
    copy: u32,
    uri_list: u32,
}

pub enum DragState {
    Moving,
    /// The pointer was released: true if another window took the file.
    Ended(bool),
}

impl Drag {
    /// `own` is the menu's window: releasing over it is a reorder, not a drop.
    pub fn start(own: Window, file: &Path) -> Option<Drag> {
        let (connection, screen) = x11rb::connect(None).ok()?;
        let root = connection.setup().roots[screen].root;
        let a = |name: &str| atom(&connection, name);
        let atoms = Atoms { aware: a("XdndAware"), selection: a("XdndSelection"), enter: a("XdndEnter"), position: a("XdndPosition"), status: a("XdndStatus"), leave: a("XdndLeave"), drop: a("XdndDrop"), finished: a("XdndFinished"), copy: a("XdndActionCopy"), uri_list: a("text/uri-list") };
        let source = connection.generate_id().ok()?;
        let values = xproto::CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        connection.create_window(0, source, root, -1, -1, 1, 1, 0, xproto::WindowClass::INPUT_ONLY, 0, &values).ok()?;
        // A property change on our own window is the way to learn the server time for the selection.
        connection.change_property8(xproto::PropMode::REPLACE, source, AtomEnum::WM_NAME, AtomEnum::STRING, b"DoroShell Start drag").ok()?;
        connection.flush().ok()?;
        let time = loop {
            if let Event::PropertyNotify(event) = connection.wait_for_event().ok()? {
                break event.time;
            }
        };
        connection.set_selection_owner(source, atoms.selection, time).ok()?;
        let uri = format!("{}\r\n", gio::glib::filename_to_uri(file, None).ok()?).into_bytes();
        Some(Drag { connection, root, source, own, uri, time, target: None, accepted: false, last: (-1, -1), dropped: None, atoms })
    }

    fn send(&self, to: Window, kind: u32, data: [u32; 5]) {
        let event = xproto::ClientMessageEvent::new(32, to, kind, data);
        let _ = self.connection.send_event(false, to, EventMask::NO_EVENT, event);
    }

    /// Deepest window under the pointer that accepts drops, with the protocol version it speaks.
    fn aware_at(&self, x: i16, y: i16) -> Option<(Window, u32)> {
        let mut window = self.root;
        for _ in 0..32 {
            let child = self.connection.translate_coordinates(self.root, window, x, y).ok()?.reply().ok()?.child;
            if child == x11rb::NONE {
                return None;
            }
            window = child;
            if let Some(version) = cardinals(&self.connection, window, self.atoms.aware, AtomEnum::ATOM, 1).and_then(|v| v.first().copied()) {
                return (window != self.own && version >= 3).then_some((window, version.min(5)));
            }
        }
        None
    }

    fn leave(&mut self) {
        if let Some((window, _)) = self.target.take() {
            self.send(window, self.atoms.leave, [self.source, 0, 0, 0, 0]);
        }
        self.accepted = false;
    }

    fn events(&mut self) -> Option<bool> {
        while let Ok(Some(event)) = self.connection.poll_for_event() {
            match event {
                Event::ClientMessage(message) if message.type_ == self.atoms.status => {
                    let data = message.data.as_data32();
                    if Some(data[0]) == self.target.map(|t| t.0) {
                        self.accepted = data[1] & 1 == 1;
                    }
                }
                Event::ClientMessage(message) if message.type_ == self.atoms.finished => return Some(true),
                Event::SelectionRequest(request) => {
                    let wanted = request.selection == self.atoms.selection && request.target == self.atoms.uri_list && request.property != x11rb::NONE;
                    if wanted {
                        let _ = self.connection.change_property8(xproto::PropMode::REPLACE, request.requestor, request.property, self.atoms.uri_list, &self.uri);
                    }
                    let reply = xproto::SelectionNotifyEvent { response_type: xproto::SELECTION_NOTIFY_EVENT, sequence: 0, time: request.time, requestor: request.requestor, selection: request.selection, target: request.target, property: if wanted { request.property } else { x11rb::NONE } };
                    let _ = self.connection.send_event(false, request.requestor, EventMask::NO_EVENT, reply);
                }
                _ => {}
            }
        }
        None
    }

    pub fn tick(&mut self) -> DragState {
        let finished = self.events();
        if let Some(since) = self.dropped {
            // After the drop the target fetches the file list, then says it is done.
            let _ = self.connection.flush();
            return if finished.is_some() || since.elapsed() > Duration::from_secs(2) { DragState::Ended(true) } else { DragState::Moving };
        }
        let Some(pointer) = self.connection.query_pointer(self.root).ok().and_then(|cookie| cookie.reply().ok()) else { return DragState::Ended(false) };
        let (x, y) = (pointer.root_x, pointer.root_y);
        let found = self.aware_at(x, y);
        if found.map(|t| t.0) != self.target.map(|t| t.0) {
            self.leave();
            if let Some((window, version)) = found {
                self.send(window, self.atoms.enter, [self.source, version << 24, self.atoms.uri_list, 0, 0]);
                self.target = found;
                self.last = (-1, -1);
            }
        }
        if let (Some((window, _)), true) = (self.target, self.last != (x, y)) {
            let place = ((x as u16 as u32) << 16) | y as u16 as u32;
            self.send(window, self.atoms.position, [self.source, 0, place, self.time, self.atoms.copy]);
            self.last = (x, y);
        }
        let state = if u16::from(pointer.mask) & u16::from(xproto::KeyButMask::BUTTON1) != 0 {
            DragState::Moving
        } else if let (Some((window, _)), true) = (self.target, self.accepted) {
            self.send(window, self.atoms.drop, [self.source, 0, self.time, 0, 0]);
            self.dropped = Some(Instant::now());
            DragState::Moving
        } else {
            self.leave();
            DragState::Ended(false)
        };
        let _ = self.connection.flush();
        state
    }
}

impl Drop for Drag {
    fn drop(&mut self) {
        let _ = self.connection.destroy_window(self.source);
        let _ = self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn physical_scale_matches_winit() {
        // A 16-inch 2560x1600 laptop panel: winit drew Start 973 px wide instead of 508 (23/12).
        assert_eq!(super::physical_scale(2560, 1600, 340, 220), 23.0 / 12.0);
        // A living-room TV reports large millimetres and stays at 1.
        assert_eq!(super::physical_scale(3840, 2160, 1600, 900), 1.0);
        assert_eq!(super::physical_scale(1920, 1080, 0, 0), 1.0);
        assert_eq!(super::physical_scale(2560, 1440, 1, 1), 1.0);
    }

    #[test]
    fn rounded_shape_covers_the_rectangle_and_trims_corners() {
        let rows = super::rounded(2.0, 58.0, 504.0, 574.0, 15.0);
        assert_eq!(rows.iter().map(|r| u32::from(r.height)).sum::<u32>(), 574);
        assert!(rows[0].x > 2 && rows[0].width < 504, "top row is inset");
        let body = rows.last().unwrap();
        assert_eq!((body.x, body.y, body.width, body.height), (2, 73, 504, 544));
    }
}
