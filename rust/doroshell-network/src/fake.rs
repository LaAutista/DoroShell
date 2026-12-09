// SPDX-License-Identifier: GPL-2.0-or-later
//! A stand-in NetworkManager for tests, served on a private bus. It holds the object tree that
//! GetManagedObjects returns and applies the few methods the chooser calls.
use crate::model::{self, Settings};
use crate::nm::{object_path, ACCESS_POINT, ACTIVE, DEVICE, IP4, NAME, PROFILE, ROOT, WIRED, WIRELESS};
use gio::glib::{prelude::*, Variant, VariantTy};
use std::collections::{BTreeMap, HashMap};
use std::io::BufRead;
use std::sync::{Arc, Mutex};

/// A private `dbus-daemon`, stopped when dropped.
pub struct Bus {
    daemon: std::process::Child,
    pub address: String,
}
impl Bus {
    pub fn start() -> Bus {
        let mut daemon = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        std::io::BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Bus { daemon, address: address.trim().to_string() }
    }
}
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

pub fn connect(address: &str) -> gio::DBusConnection {
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    gio::DBusConnection::for_address_sync(address, flags, None, gio::Cancellable::NONE).expect("private bus")
}

fn paths<'a>(list: impl IntoIterator<Item = &'a String>) -> Variant {
    Variant::array_from_iter_with_type(VariantTy::OBJECT_PATH, list.into_iter().map(|path| object_path(path)))
}
fn list(props: &HashMap<String, Variant>, key: &str) -> Vec<String> {
    props[key].iter().map(|v| v.str().unwrap().to_string()).collect()
}
fn props(pairs: Vec<(&str, Variant)>) -> HashMap<String, Variant> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

#[derive(Default)]
pub struct Fake {
    /// Object path -> interface -> property.
    pub objects: BTreeMap<String, Settings>,
    /// Saved profiles by object path, including the secrets a real GetSettings would withhold.
    pub profiles: HashMap<String, Settings>,
    /// "Method path" for each call received.
    pub calls: Vec<String>,
    /// When set, the next changing call fails with this message.
    pub fail: Option<String>,
    pub fail_at: Option<String>,
    next: u32,
}

impl Fake {
    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next
    }
    fn device(&mut self, iface: &str, kind: u32, extra: (&str, HashMap<String, Variant>)) -> String {
        let path = format!("{ROOT}/Devices/{}", self.id());
        let device = props(vec![
            ("Interface", iface.to_variant()),
            ("DeviceType", kind.to_variant()),
            ("State", 30u32.to_variant()),
            ("Managed", true.to_variant()),
            ("ActiveConnection", object_path("/")),
            ("AvailableConnections", paths([])),
            ("Driver", (if kind == 2 { "mt7921e" } else { "r8169" }).to_variant()),
            ("HwAddress", format!("02:00:00:00:00:{:02X}", self.next).to_variant()),
            ("Autoconnect", true.to_variant()),
            ("Ip4Connectivity", 1u32.to_variant()),
            ("Ip6Connectivity", 1u32.to_variant()),
            ("Ip4Config", object_path("/")),
            ("Ip6Config", object_path("/")),
        ]);
        self.objects.insert(path.clone(), HashMap::from([(DEVICE.to_string(), device), (extra.0.to_string(), extra.1)]));
        path
    }
    pub fn add_wifi(&mut self, iface: &str, caps: u32) -> String {
        let wireless = props(vec![
            ("AccessPoints", paths([])),
            ("ActiveAccessPoint", object_path("/")),
            ("WirelessCapabilities", caps.to_variant()),
            ("Bitrate", 866_700u32.to_variant()),
        ]);
        self.device(iface, 2, (WIRELESS, wireless))
    }
    pub fn add_ethernet(&mut self, iface: &str, carrier: bool) -> String {
        self.device(iface, 1, (WIRED, props(vec![("Carrier", carrier.to_variant()), ("Speed", 1000u32.to_variant())])))
    }
    pub fn add_ap(&mut self, device: &str, ssid: &str, strength: u8, rsn: u32) -> String {
        let path = format!("{ROOT}/AccessPoint/{}", self.id());
        let ap = props(vec![
            ("Ssid", Variant::array_from_fixed_array(ssid.as_bytes())),
            ("HwAddress", "02:00:00:00:00:01".to_variant()),
            ("Flags", (if rsn != 0 { model::AP_PRIVACY } else { 0 }).to_variant()),
            ("WpaFlags", 0u32.to_variant()),
            ("RsnFlags", rsn.to_variant()),
            ("Strength", strength.to_variant()),
        ]);
        self.objects.insert(path.clone(), HashMap::from([(ACCESS_POINT.to_string(), ap)]));
        self.edit_list(device, WIRELESS, "AccessPoints", |aps| aps.push(path.clone()));
        path
    }
    fn edit_list(&mut self, object: &str, interface: &str, key: &str, edit: impl FnOnce(&mut Vec<String>)) {
        let group = self.objects.get_mut(object).unwrap().get_mut(interface).unwrap();
        let mut items = list(group, key);
        edit(&mut items);
        group.insert(key.to_string(), paths(&items));
    }
    pub fn set(&mut self, object: &str, interface: &str, key: &str, value: Variant) {
        self.objects.get_mut(object).unwrap().get_mut(interface).unwrap().insert(key.to_string(), value);
    }
    pub fn get(&self, object: &str, interface: &str, key: &str) -> Variant {
        self.objects[object][interface][key].clone()
    }
    /// Saves a profile and offers it on the device.
    pub fn add_profile(&mut self, device: &str, settings: Settings) -> String {
        let path = format!("{ROOT}/Settings/{}", self.id());
        self.objects.insert(path.clone(), HashMap::from([(PROFILE.to_string(), props(vec![("VersionId", 1u64.to_variant())]))]));
        self.profiles.insert(path.clone(), settings);
        self.edit_list(device, DEVICE, "AvailableConnections", |all| all.push(path.clone()));
        path
    }
    pub fn remove_profile(&mut self, path: &str) {
        self.objects.remove(path);
        self.profiles.remove(path);
        let devices: Vec<String> = self.objects.iter().filter(|(_, o)| o.contains_key(DEVICE)).map(|(p, _)| p.clone()).collect();
        for device in devices {
            self.edit_list(&device, DEVICE, "AvailableConnections", |all| all.retain(|p| p != path));
        }
    }
    pub fn actives(&self) -> Vec<&String> {
        self.objects.iter().filter(|(_, o)| o.contains_key(ACTIVE)).map(|(p, _)| p).collect()
    }
    fn deactivate(&mut self, device: &str) {
        let old = self.objects[device][DEVICE]["ActiveConnection"].str().unwrap().to_string();
        self.objects.remove(&old);
        if let Some(config) = self.objects[device][DEVICE]["Ip4Config"].str().filter(|p| p.len() > 1).map(String::from) {
            self.objects.remove(&config);
        }
        if self.get(ROOT, NAME, "PrimaryConnection").str() == Some(&old) {
            self.set(ROOT, NAME, "PrimaryConnection", object_path("/"));
        }
        self.set(device, DEVICE, "ActiveConnection", object_path("/"));
        self.set(device, DEVICE, "Ip4Config", object_path("/"));
        self.set(device, DEVICE, "Ip4Connectivity", 1u32.to_variant());
        self.set(device, DEVICE, "State", 30u32.to_variant());
        if self.objects[device].contains_key(WIRELESS) {
            self.set(device, WIRELESS, "ActiveAccessPoint", object_path("/"));
        }
    }
    pub fn activate(&mut self, profile: &str, device: &str, ap: &str) -> String {
        self.deactivate(device);
        let path = format!("{ROOT}/ActiveConnection/{}", self.id());
        let id = self.profiles.get(profile).map(|p| model::text(p, "connection", "id")).unwrap_or_else(|| "Wired connection".into());
        let active = props(vec![("Id", id.to_variant()), ("Connection", object_path(profile)), ("State", 2u32.to_variant())]);
        self.objects.insert(path.clone(), HashMap::from([(ACTIVE.to_string(), active)]));
        // The addresses a router would hand out: 192.168.1.<n>/24 behind 192.168.1.1.
        let config = format!("{ROOT}/IP4Config/{}", self.id());
        let entry = |address: String, prefix: Option<u32>| {
            let mut e = HashMap::from([("address".to_string(), address.to_variant())]);
            e.extend(prefix.map(|p| ("prefix".to_string(), p.to_variant())));
            e
        };
        let ip4 = props(vec![
            ("AddressData", vec![entry(format!("192.168.1.{}", 10 + self.next % 200), Some(24))].to_variant()),
            ("Gateway", "192.168.1.1".to_variant()),
            ("NameserverData", vec![entry("192.168.1.1".into(), None)].to_variant()),
        ]);
        self.objects.insert(config.clone(), HashMap::from([(IP4.to_string(), ip4)]));
        self.set(device, DEVICE, "Ip4Config", object_path(&config));
        self.set(device, DEVICE, "Ip4Connectivity", 4u32.to_variant());
        self.set(ROOT, NAME, "PrimaryConnection", object_path(&path));
        self.set(device, DEVICE, "ActiveConnection", object_path(&path));
        self.set(device, DEVICE, "State", 100u32.to_variant());
        if ap != "/" {
            self.set(device, WIRELESS, "ActiveAccessPoint", object_path(ap));
        }
        path
    }

    fn handle(&mut self, path: &str, member: &str, body: Option<Variant>) -> Result<Option<Variant>, String> {
        let arg = |index: usize| body.as_ref().map(|b| b.child_value(index)).ok_or("missing arguments");
        let text = |index: usize| arg(index).map(|v| v.str().unwrap_or_default().to_string());
        if member == "GetManagedObjects" {
            let entries = self.objects.iter().map(|(path, o)| Variant::from_dict_entry(&object_path(path), &o.to_variant()));
            let all = Variant::array_from_iter_with_type(VariantTy::new("{oa{sa{sv}}}").unwrap(), entries);
            return Ok(Some(Variant::tuple_from_iter([all])));
        }
        if member == "Get" {
            let value = self.get(path, &text(0)?, &text(1)?);
            return Ok(Some((value,).to_variant()));
        }
        if member == "GetSettings" {
            let mut settings = self.profiles.get(path).ok_or("No such profile")?.clone();
            if let Some(security) = settings.get_mut("802-11-wireless-security") {
                security.remove("psk");
            }
            return Ok(Some((settings,).to_variant()));
        }
        self.calls.push(format!("{member} {path}"));
        if self.fail_at.is_none() || self.fail_at.as_ref() == self.calls.last() {
            if let Some(message) = self.fail.take() {
                self.fail_at = None;
                return Err(message);
            }
        }
        match member {
            "Set" => {
                let value = arg(2)?.as_variant().ok_or("not a variant")?;
                self.set(path, &text(0)?, &text(1)?, value);
                Ok(None)
            }
            "RequestScan" => Ok(None),
            "CheckConnectivity" => Ok(Some((self.get(ROOT, NAME, "Connectivity").get::<u32>().unwrap_or(0),).to_variant())),
            "Disconnect" => {
                if self.objects[path][DEVICE]["ActiveConnection"].str() == Some("/") {
                    return Err("This device is not active".into());
                }
                self.deactivate(path);
                self.set(path, DEVICE, "Autoconnect", false.to_variant());
                Ok(None)
            }
            "AddAndActivateConnection" => {
                let settings: Settings = arg(0)?.get().ok_or("bad profile")?;
                let (device, ap) = (text(1)?, text(2)?);
                let profile = self.add_profile(&device, settings);
                let active = self.activate(&profile, &device, &ap);
                Ok(Some(Variant::tuple_from_iter([object_path(&profile), object_path(&active)])))
            }
            "ActivateConnection" => {
                let active = self.activate(&text(0)?, &text(1)?, &text(2)?);
                Ok(Some(Variant::tuple_from_iter([object_path(&active)])))
            }
            "DeactivateConnection" => {
                let active = text(0)?;
                let device = self.objects.iter().find(|(_, o)| o.get(DEVICE).is_some_and(|d| d["ActiveConnection"].str() == Some(&active)));
                let device = device.map(|(path, _)| path.clone()).ok_or("Not active")?;
                self.deactivate(&device);
                Ok(None)
            }
            "Update2" => {
                let expected: Option<u64> = arg(2)?.get::<HashMap<String, Variant>>().and_then(|o| o.get("version-id")?.get());
                let version: u64 = self.objects.get(path).ok_or("No such profile")?[PROFILE]["VersionId"].get().unwrap();
                if expected != Some(version) {
                    return Err("Update failed because the profile changed in the meantime".into());
                }
                self.profiles.insert(path.to_string(), arg(0)?.get().ok_or("bad profile")?);
                self.set(path, PROFILE, "VersionId", (version + 1).to_variant());
                Ok(Some((HashMap::<String, Variant>::new(),).to_variant()))
            }
            "Delete" => {
                self.profiles.get(path).ok_or("No such profile")?;
                self.remove_profile(path);
                Ok(None)
            }
            _ => Err(format!("No such method {member}")),
        }
    }
}

/// Announces a change, as NetworkManager's property signals do.
pub fn changed(bus: &gio::DBusConnection) {
    let body = (NAME, HashMap::<String, Variant>::new(), Vec::<String>::new()).to_variant();
    let _ = bus.emit_signal(None, ROOT, "org.freedesktop.DBus.Properties", "PropertiesChanged", Some(&body));
}

/// Takes the NetworkManager name on the bus at `address` and answers calls from a D-Bus thread.
pub fn serve(address: &str) -> (gio::DBusConnection, Arc<Mutex<Fake>>) {
    let bus = connect(address);
    let state = Arc::new(Mutex::new(Fake::default()));
    let root = props(vec![
        ("Version", "1.58.1".to_variant()),
        ("WirelessEnabled", true.to_variant()),
        ("WirelessHardwareEnabled", true.to_variant()),
        ("Connectivity", 4u32.to_variant()),
        ("PrimaryConnection", object_path("/")),
    ]);
    state.lock().unwrap().objects.insert(ROOT.to_string(), HashMap::from([(NAME.to_string(), root)]));
    let shared = state.clone();
    bus.add_filter(move |bus, message, incoming| {
        if !incoming || message.message_type() != gio::DBusMessageType::MethodCall {
            return Some(message.clone());
        }
        let (path, member) = (message.path().unwrap_or_default(), message.member().unwrap_or_default());
        let result = shared.lock().unwrap().handle(&path, &member, message.body());
        let reply = match result {
            Ok(body) => {
                let reply = message.new_method_reply();
                if let Some(body) = body {
                    reply.set_body(&body);
                }
                reply
            }
            Err(text) => message.new_method_error_literal("org.freedesktop.NetworkManager.Failed", &text),
        };
        let _ = bus.send_message(&reply, gio::DBusSendMessageFlags::NONE);
        // Reads stay silent, as with the real service; a signal per read would loop the client.
        if !member.starts_with("Get") {
            changed(bus);
        }
        None
    });
    bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(NAME, 4u32).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        5000,
        gio::Cancellable::NONE,
    )
    .expect("own the NetworkManager name");
    (bus, state)
}
