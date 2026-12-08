// SPDX-License-Identifier: GPL-2.0-or-later
//! XInput2 device properties on the running X server, with udev supplying each device's identity.
use crate::preferences::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xinput::{self, ConnectionExt as _, DeviceType, HierarchyMask, XIChangePropertyAux, XIEventMask, XIGetPropertyItems};
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt as _, PropMode, Window};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

fn reply<T, E>(result: std::result::Result<T, E>) -> Result<T> {
    result.or_else(|_| fail("XInput device changed or the X server disconnected."))
}
fn checked<T, E>(result: std::result::Result<T, E>) -> Result<T> {
    result.or_else(|_| fail("X server rejected an input property request."))
}

pub struct XInput {
    connection: RustConnection,
    root: Window,
    names: HashMap<Atom, String>,
    atoms: HashMap<String, Atom>,
}

impl XInput {
    pub fn new() -> Result<XInput> {
        if std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("x11") || std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
            return fail("Requires an X11 session; Wayland is unsupported.");
        }
        let Ok((connection, screen)) = x11rb::connect(None) else { return fail("Cannot open the X11 display.") };
        if !matches!(connection.extension_information(xinput::X11_EXTENSION_NAME), Ok(Some(_))) {
            return fail("XInput is unavailable.");
        }
        if reply(reply(connection.xinput_xi_query_version(2, 0))?.reply())?.major_version < 2 {
            return fail("XInput 2 is required.");
        }
        let Some(root) = connection.setup().roots.get(screen).map(|s| s.root) else { return fail("Missing X11 root window.") };
        Ok(XInput { connection, root, names: HashMap::new(), atoms: HashMap::new() })
    }

    fn atom(&mut self, name: &str) -> Result<Atom> {
        if let Some(atom) = self.atoms.get(name) {
            return Ok(*atom);
        }
        let atom = reply(reply(self.connection.intern_atom(false, name.as_bytes()))?.reply())?.atom;
        self.names.insert(atom, name.into());
        self.atoms.insert(name.into(), atom);
        Ok(atom)
    }
    fn atom_name(&mut self, atom: Atom) -> Result<String> {
        if let Some(name) = self.names.get(&atom) {
            return Ok(name.clone());
        }
        let name: String = reply(reply(self.connection.get_atom_name(atom))?.reply())?.name.iter().map(|b| *b as char).collect();
        self.atoms.insert(name.clone(), atom);
        self.names.insert(atom, name.clone());
        Ok(name)
    }

    fn get(&mut self, id: u16, prop: &str) -> Result<Value> {
        let atom = self.atom(prop)?;
        let r = reply(reply(self.connection.xinput_xi_get_property(id, false, atom, 0u32, 0, 1024))?.reply())?;
        if r.type_ == 0 || r.bytes_after != 0 {
            return Ok(json!({}));
        }
        Ok(match r.items {
            XIGetPropertyItems::Data8(v) => value(r.type_, 8, json!(v)),
            XIGetPropertyItems::Data16(v) => value(r.type_, 16, json!(v)),
            XIGetPropertyItems::Data32(v) => value(r.type_, 32, json!(v)),
            _ => json!({}),
        })
    }

    fn change(&mut self, id: u16, prop: &str, v: &Value) -> Result<()> {
        let values: Vec<u64> = v["values"].as_array().into_iter().flatten().map(|n| n.as_u64().unwrap_or(0)).collect();
        let data = match v["format"].as_u64() {
            Some(8) => XIChangePropertyAux::Data8(values.iter().map(|n| *n as u8).collect()),
            Some(32) => XIChangePropertyAux::Data32(values.iter().map(|n| *n as u32).collect()),
            _ => return fail("Unsupported property format."),
        };
        let atom = self.atom(prop)?;
        let kind = v["type"].as_u64().unwrap_or(0) as u32;
        checked(checked(self.connection.xinput_xi_change_property(id, PropMode::REPLACE, atom, kind, values.len() as u32, &data))?.check())?;
        if self.get(id, prop)? != *v {
            return fail("Driver did not accept the requested property.");
        }
        Ok(())
    }

    // Runs with the server grabbed: the final compare and the write see one consistent device state.
    fn write_grabbed(&mut self, all: &[Device], device: &Device, prop: &str, desired: &Value) -> Result<()> {
        let mut fresh = device.clone();
        fresh.props.insert(MARKER_PROP.into(), self.get(device.id, MARKER_PROP)?);
        if fresh.marker() != device.marker() {
            return fail("Device instance was replaced before apply.");
        }
        if self.get(device.id, prop)? != device.get(prop) {
            return fail("Property changed elsewhere before apply.");
        }
        if prop == ENABLED_PROP && desired["values"] == json!([0]) {
            let mut live = false;
            for mouse in all.iter().filter(|m| m.usable_mouse && m.enabled) {
                if self.get(mouse.id, ENABLED_PROP)?["values"] == json!([1]) && self.get(mouse.id, "Device Node")? == mouse.get("Device Node") {
                    live = true;
                    break;
                }
            }
            if !live {
                return fail("The other mouse disappeared; touchpad disable refused.");
            }
        }
        if prop == LIBINPUT_PROP {
            let offered = self.get(device.id, AVAILABLE_PROP)?;
            let (offered, wanted) = (offered["values"].as_array().cloned().unwrap_or_default(), desired["values"].as_array().cloned().unwrap_or_default());
            if wanted.len() != offered.len() || wanted.iter().zip(&offered).any(|(w, o)| *w == json!(1) && *o != json!(1)) {
                return fail("Requested profile is no longer offered.");
            }
        }
        self.change(device.id, prop, desired)
    }

    fn collect(&mut self) -> Result<bool> {
        let wanted = u32::from(HierarchyMask::SLAVE_ADDED | HierarchyMask::DEVICE_ENABLED);
        let mut changed = false;
        loop {
            match self.connection.poll_for_event() {
                Ok(Some(Event::XinputHierarchy(event))) => changed |= u32::from(event.flags) & wanted != 0,
                Ok(Some(_)) => {}
                Ok(None) => return Ok(changed),
                Err(_) => return fail("X server disconnected."),
            }
        }
    }

    /// The login-session watcher: applies saved choices now and again whenever a device is added or
    /// enabled, and returns once nothing is left to manage. One watcher per user.
    pub fn watch(&mut self, store: &Preferences) -> Result<()> {
        let _guard = match Lock::new(&store.watch_lock()?, false) {
            Err(Error::Busy) => return Ok(()),
            other => other?,
        };
        let mask = xinput::EventMask { deviceid: 0, mask: vec![XIEventMask::HIERARCHY] }; // 0: all devices
        checked(checked(self.connection.xinput_xi_select_events(self.root, &[mask]))?.check())?;
        let mut pending = true;
        loop {
            if pending {
                match store.run(self, &Edit::default()) {
                    Ok((messages, _)) => {
                        println!("{}", messages.join("\n"));
                        pending = false;
                    }
                    // The preferences window holds the lock: retry on the next pass.
                    Err(Error::Busy) => {}
                    Err(error) => return Err(error),
                }
            }
            if !pending && !Preferences::needed(&store.read()?.data) {
                return Ok(());
            }
            if self.collect()? {
                // Let the driver finish initialising the new device before reading its properties.
                std::thread::sleep(std::time::Duration::from_millis(500));
                self.collect()?;
                pending = true;
                continue;
            }
            let mut fd = libc::pollfd { fd: self.connection.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // Safety: `fd` is one valid pollfd for the duration of the call.
            if unsafe { libc::poll(&mut fd, 1, 5000) } < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return fail("Input watcher could not wait for devices.");
            }
        }
    }
}

impl Backend for XInput {
    fn devices(&mut self) -> Result<Vec<Device>> {
        let infos = reply(reply(self.connection.xinput_xi_query_device(0u16))?.reply())?.infos; // 0: all devices
        let mut output = Vec::new();
        for info in infos.into_iter().filter(|info| info.type_ == DeviceType::SLAVE_POINTER) {
            let mut d = Device { id: info.deviceid, enabled: info.enabled, name: info.name.iter().map(|b| *b as char).collect(), ..Default::default() };
            let Some(list) = self.connection.xinput_xi_list_properties(d.id).ok().and_then(|cookie| cookie.reply().ok()) else { continue };
            let (mut evdev, mut libinput, mut synaptics, mut absolute) = (false, false, false, false);
            for property in list.properties {
                let name = self.atom_name(property)?;
                evdev |= name.starts_with("Evdev ");
                libinput |= name.starts_with("libinput ");
                synaptics |= name.starts_with("Synaptics ");
                absolute |= name == "libinput Calibration Matrix";
                if ["Device Node", MARKER_PROP, ENABLED_PROP, EVDEV_PROP, LIBINPUT_PROP, AVAILABLE_PROP].contains(&name.as_str()) {
                    let current = self.get(d.id, &name)?;
                    d.props.insert(name, current);
                }
            }
            d.driver = if evdev { "evdev" } else if libinput { "libinput" } else if synaptics { "synaptics" } else { "unknown" }.into();
            d.node = d.node_bytes().trim_end_matches('\0').to_string();
            let number = d.node.strip_prefix("/dev/input/event").unwrap_or_default();
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Some(meta) = std::fs::metadata(&d.node).ok().filter(|m| m.file_type().is_char_device()) else { continue };
            let Ok(device) = udev::Device::from_devnum(udev::DeviceType::Character, meta.rdev()) else { continue };
            let field = |key: &str| device.property_value(key).map(|v| v.to_string_lossy().into_owned()).unwrap_or_default();
            // Classified by udev, never by name.
            let touch = field("ID_INPUT_TOUCHPAD") == "1";
            let mouse = field("ID_INPUT_MOUSE") == "1" && field("ID_INPUT_KEYBOARD") != "1" && field("ID_INPUT_TOUCHSCREEN") != "1";
            let (serial, path) = (field("ID_SERIAL"), field("ID_PATH"));
            d.kind = if serial.is_empty() && path.is_empty() { "other" } else if touch { "touchpad" } else if mouse { "mouse" } else { "other" }.into();
            d.key = identity(&[&d.name, &serial, &path, &field("ID_VENDOR_ID"), &field("ID_MODEL_ID")]);
            let bus = field("ID_BUS");
            d.usable_mouse = d.kind == "mouse" && (bus == "usb" || bus == "bluetooth") && !field("DEVPATH").contains("/virtual/") && !absolute;
            output.push(d);
        }
        Ok(output)
    }

    fn token(&mut self) -> Result<String> {
        let property = self.atom("_DOROSHELL_INPUT_SESSION")?;
        let mut current = reply(reply(self.connection.get_property(false, self.root, property, AtomEnum::ANY, 0, 64))?.reply())?;
        if current.type_ == 0 {
            let data = gio::glib::uuid_string_random().replace('-', "");
            checked(checked(self.connection.change_property8(PropMode::REPLACE, self.root, property, AtomEnum::STRING, data.as_bytes()))?.check())?;
            current = reply(reply(self.connection.get_property(false, self.root, property, AtomEnum::ANY, 0, 64))?.reply())?;
        }
        if current.format != 8 || current.type_ != u32::from(AtomEnum::STRING) || current.value.len() != 32 {
            return fail("The X11 input session marker is invalid.");
        }
        Ok(current.value.iter().map(|b| *b as char).collect())
    }

    fn mark(&mut self, device: &Device, marker: &str) -> Result<()> {
        self.change(device.id, MARKER_PROP, &value(AtomEnum::STRING.into(), 8, marker.bytes().collect()))
    }

    fn write(&mut self, device: &Device, prop: &str, desired: &Value) -> Result<()> {
        // Hold the server for the final compare and write, never across disk I/O or UI.
        let all = self.devices()?;
        let mut matches = all.iter().filter(|d| d.key == device.key);
        if !matches!((matches.next(), matches.next()), (Some(d), None) if d.id == device.id && d.node == device.node) {
            return fail("Device changed before apply.");
        }
        if prop == ENABLED_PROP && desired["values"] == json!([0]) && !other_mouse(&all) {
            return fail("The other mouse disappeared; touchpad disable refused.");
        }
        checked(checked(self.connection.grab_server())?.check())?;
        let result = self.write_grabbed(&all, device, prop, desired);
        let _ = self.connection.ungrab_server();
        let _ = self.connection.flush();
        result
    }
}
