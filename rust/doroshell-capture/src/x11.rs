// SPDX-License-Identifier: GPL-2.0-or-later
//! Everything read from or served to the X server: the frozen frame, the pointer image, window
//! rectangles and the clipboard selection. All coordinates are native root pixels.
use crate::editor::WindowBounds;
use crate::render::{Image, Rect};
use std::collections::HashMap;
use x11rb::connection::{Connection, RequestConnection as _};
use x11rb::protocol::xproto::{self, Atom, ConnectionExt as _, Window};
use x11rb::protocol::{randr::ConnectionExt as _, xfixes::ConnectionExt as _, Event};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub struct Shot {
    pub image: Image,
    /// Captured area on the root window.
    pub bounds: Rect,
    /// Monitors and windows, relative to `bounds`.
    pub monitors: Vec<Rect>,
    pub windows: Vec<WindowBounds>,
    /// Monitor under the pointer at capture time, relative to `bounds`.
    pub monitor: Rect,
}

type Failure = Box<dyn std::error::Error>;

fn atom(c: &RustConnection, name: &str) -> Result<Atom, Failure> {
    Ok(c.intern_atom(false, name.as_bytes())?.reply()?.atom)
}

fn cardinals(c: &RustConnection, window: Window, key: Atom) -> Vec<u32> {
    let reply = c.get_property(false, window, key, xproto::AtomEnum::ANY, 0, 65536).ok().and_then(|cookie| cookie.reply().ok());
    reply.and_then(|r| r.value32().map(Iterator::collect)).unwrap_or_default()
}

/// Visible top-level windows, topmost first, without docks and the desktop.
fn windows(c: &RustConnection, root: Window) -> Result<Vec<WindowBounds>, Failure> {
    let (kind, dock, desktop) = (atom(c, "_NET_WM_WINDOW_TYPE")?, atom(c, "_NET_WM_WINDOW_TYPE_DOCK")?, atom(c, "_NET_WM_WINDOW_TYPE_DESKTOP")?);
    let extents = atom(c, "_NET_FRAME_EXTENTS")?;
    let mut result = Vec::new();
    for window in cardinals(c, root, atom(c, "_NET_CLIENT_LIST_STACKING")?).into_iter().rev() {
        let viewable = c.get_window_attributes(window)?.reply().is_ok_and(|a| a.map_state == xproto::MapState::VIEWABLE);
        let kinds = cardinals(c, window, kind);
        if !viewable || kinds.contains(&dock) || kinds.contains(&desktop) {
            continue;
        }
        let (Ok(size), Ok(place)) = (c.get_geometry(window)?.reply(), c.translate_coordinates(window, root, 0, 0)?.reply()) else { continue };
        let client = Rect::new(place.dst_x as i64, place.dst_y as i64, size.width as i64, size.height as i64);
        let frame = match cardinals(c, window, extents)[..] {
            [left, right, top, bottom] => client.adjusted(-(left as i64), -(top as i64), right as i64, bottom as i64),
            _ => client,
        };
        result.push(WindowBounds { client, frame });
    }
    Ok(result)
}

/// Blend the X11 pointer image, read now, into a frozen frame.
pub fn paint_pointer(shot: &mut Shot) -> Result<(), Failure> {
    let (c, _) = x11rb::connect(None)?;
    let (image, origin) = (&mut shot.image, (shot.bounds.x, shot.bounds.y));
    if c.xfixes_query_version(4, 0)?.reply()?.major_version < 2 {
        return Err("XFixes is too old".into());
    }
    let cursor = c.xfixes_get_cursor_image()?.reply()?;
    if cursor.cursor_image.len() != cursor.width as usize * cursor.height as usize {
        return Err("malformed cursor image".into());
    }
    let (left, top) = ((cursor.x - cursor.xhot as i16) as i64 - origin.0, (cursor.y - cursor.yhot as i16) as i64 - origin.1);
    for (i, argb) in cursor.cursor_image.iter().enumerate() {
        let at = (left + (i % cursor.width as usize) as i64, top + (i / cursor.width as usize) as i64);
        if !image.rect().contains(at) {
            continue;
        }
        // Premultiplied ARGB over opaque pixels.
        let [b, g, r, a] = argb.to_le_bytes();
        let under = image.pixel(at.0, at.1);
        let over = |s: u8, d: u8| (s as u32 + d as u32 * (255 - a as u32) / 255).min(255) as u8;
        image.set_pixel(at.0, at.1, [over(r, under[0]), over(g, under[1]), over(b, under[2]), 255]);
    }
    Ok(())
}

/// Freeze the whole desktop, or only the monitor under the pointer.
pub fn capture(monitor_only: bool) -> Result<Shot, Failure> {
    let (c, screen) = x11rb::connect(None)?;
    let setup = c.setup();
    let screen = &setup.roots[screen];
    let root = screen.root;
    let visual = screen.allowed_depths.iter().flat_map(|d| &d.visuals).find(|v| v.visual_id == screen.root_visual);
    let pixel = setup.pixmap_formats.iter().find(|f| f.depth == screen.root_depth).map(|f| f.bits_per_pixel);
    if pixel != Some(32) || setup.image_byte_order != xproto::ImageOrder::LSB_FIRST || visual.map(|v| v.red_mask) != Some(0xff0000) {
        return Err("unsupported root window pixel format".into());
    }
    let mut monitors: Vec<Rect> = c
        .randr_get_monitors(root, true)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.monitors.iter().map(|m| Rect::new(m.x as i64, m.y as i64, m.width as i64, m.height as i64)).collect())
        .unwrap_or_default();
    monitors.retain(|m| !m.is_empty());
    if monitors.is_empty() {
        monitors.push(Rect::new(0, 0, screen.width_in_pixels as i64, screen.height_in_pixels as i64));
    }
    let at = c.query_pointer(root)?.reply()?;
    let under = *monitors.iter().find(|m| m.contains((at.root_x as i64, at.root_y as i64))).unwrap_or(&monitors[0]);
    if monitor_only {
        monitors = vec![under];
    }
    let bounds = monitors.iter().fold(Rect::default(), |all, m| all.united(*m));
    if bounds.is_empty() || bounds.w * bounds.h > 100_000_000 {
        return Err("unsupported desktop size".into());
    }
    let mut image = Image::new(bounds.w as u32, bounds.h as u32, [0, 0, 0, 255]);
    for m in &monitors {
        let frame = c.get_image(xproto::ImageFormat::Z_PIXMAP, root, m.x as i16, m.y as i16, m.w as u16, m.h as u16, !0)?.reply()?;
        if frame.data.len() != (m.w * m.h * 4) as usize {
            return Err("short screen image".into());
        }
        for (y, line) in frame.data.chunks_exact(m.w as usize * 4).enumerate() {
            let start = ((m.y - bounds.y + y as i64) * bounds.w + m.x - bounds.x) as usize * 4;
            for (to, from) in image.data[start..start + line.len()].chunks_exact_mut(4).zip(line.chunks_exact(4)) {
                to.copy_from_slice(&[from[2], from[1], from[0], 255]);
            }
        }
    }
    let shift = (-bounds.x, -bounds.y);
    let windows = windows(&c, root)?.into_iter().map(|w| WindowBounds { client: w.client.translated(shift), frame: w.frame.translated(shift) }).collect();
    Ok(Shot { image, bounds, monitors: monitors.iter().map(|m| m.translated(shift)).collect(), windows, monitor: under.translated(shift) })
}

/// The window that has the keyboard now.
pub fn keyboard_owner() -> Result<Window, Failure> {
    let (c, _) = x11rb::connect(None)?;
    let owner = c.get_input_focus()?.reply()?.focus;
    Ok(owner)
}

/// Give the keyboard to `window`. False while the window is not on screen yet. The overlay bypasses
/// the window manager so that it also covers panels, which leaves the keyboard for us to move.
pub fn give_keyboard(window: Window) -> Result<bool, Failure> {
    let (c, _) = x11rb::connect(None)?;
    if c.get_window_attributes(window)?.reply()?.map_state != xproto::MapState::VIEWABLE {
        return Ok(false);
    }
    c.set_input_focus(xproto::InputFocus::POINTER_ROOT, window, x11rb::CURRENT_TIME)?.check()?;
    Ok(true)
}

/// Own the CLIPBOARD selection and hand `png` to everyone who asks, until another client takes the
/// selection. `owned` runs once the selection is ours. False if the selection could not be taken.
/// Images above `limit` bytes, or above what one request may carry, go in pieces.
pub fn serve_clipboard(png: &[u8], limit: usize, owned: impl FnOnce()) -> Result<bool, Failure> {
    let (c, screen) = x11rb::connect(None)?;
    let root = c.setup().roots[screen].root;
    let window = c.generate_id()?;
    let events = xproto::CreateWindowAux::new().event_mask(xproto::EventMask::PROPERTY_CHANGE);
    c.create_window(0, window, root, -1, -1, 1, 1, 0, xproto::WindowClass::INPUT_ONLY, 0, &events)?;
    let (clipboard, targets, image, incr) = (atom(&c, "CLIPBOARD")?, atom(&c, "TARGETS")?, atom(&c, "image/png")?, atom(&c, "INCR")?);
    // ICCCM: take the selection with a real server time, which a property change on our window gives.
    c.change_property32(xproto::PropMode::REPLACE, window, incr, xproto::AtomEnum::INTEGER, &[0])?;
    c.flush()?;
    let time = loop {
        if let Event::PropertyNotify(event) = c.wait_for_event()? {
            break event.time;
        }
    };
    c.set_selection_owner(window, clipboard, time)?;
    if c.get_selection_owner(clipboard)?.reply()?.owner != window {
        return Ok(false);
    }
    owned();
    // ICCCM INCR: one request cannot carry more than the server allows.
    let piece = c.maximum_request_bytes().saturating_sub(1024).min(limit).max(1);
    let mut transfers: HashMap<(Window, Atom), usize> = HashMap::new();
    loop {
        match c.wait_for_event()? {
            Event::SelectionClear(event) if event.selection == clipboard => return Ok(true),
            Event::SelectionRequest(request) => {
                // Obsolete clients leave the property empty and mean the target.
                let property = if request.property == x11rb::NONE { request.target } else { request.property };
                let mut answer = property;
                if request.target == targets {
                    c.change_property32(xproto::PropMode::REPLACE, request.requestor, property, xproto::AtomEnum::ATOM, &[targets, image])?;
                } else if request.target == image && png.len() <= piece {
                    c.change_property8(xproto::PropMode::REPLACE, request.requestor, property, image, png)?;
                } else if request.target == image {
                    c.change_window_attributes(request.requestor, &xproto::ChangeWindowAttributesAux::new().event_mask(xproto::EventMask::PROPERTY_CHANGE))?;
                    c.change_property32(xproto::PropMode::REPLACE, request.requestor, property, incr, &[png.len() as u32])?;
                    transfers.insert((request.requestor, property), 0);
                } else {
                    answer = x11rb::NONE;
                }
                let notify = xproto::SelectionNotifyEvent {
                    response_type: xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: request.time,
                    requestor: request.requestor,
                    selection: request.selection,
                    target: request.target,
                    property: answer,
                };
                c.send_event(false, request.requestor, xproto::EventMask::NO_EVENT, notify)?;
            }
            // The requestor took the last piece: send the next one; an empty piece ends the transfer.
            Event::PropertyNotify(event) if event.state == xproto::Property::DELETE => {
                if let Some(sent) = transfers.get_mut(&(event.window, event.atom)) {
                    let part = &png[*sent..(*sent + piece).min(png.len())];
                    c.change_property8(xproto::PropMode::REPLACE, event.window, event.atom, image, part)?;
                    *sent += part.len();
                    if part.is_empty() {
                        transfers.remove(&(event.window, event.atom));
                    }
                }
            }
            _ => {}
        }
        c.flush()?;
    }
}
