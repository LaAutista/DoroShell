// SPDX-License-Identifier: GPL-2.0-or-later
//! NetworkManager over D-Bus: one snapshot call to read, plain method calls to change.
use crate::model::{Active, Ap, Device, IpInfo, Profile, Settings, Snapshot, Target};
use gio::glib::{prelude::*, variant::ObjectPath, Variant};
use std::cell::RefCell;
use std::collections::HashMap;

pub const NAME: &str = "org.freedesktop.NetworkManager";
pub const ROOT: &str = "/org/freedesktop/NetworkManager";
pub const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
pub const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
pub const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
pub const IP4: &str = "org.freedesktop.NetworkManager.IP4Config";
pub const IP6: &str = "org.freedesktop.NetworkManager.IP6Config";

pub fn object_path(path: &str) -> Variant {
    ObjectPath::try_from(path).or_else(|_| ObjectPath::try_from("/")).unwrap().to_variant()
}

type Props = HashMap<String, Variant>;
fn text(props: &Props, key: &str) -> String {
    props.get(key).and_then(|v| v.str()).unwrap_or_default().to_string()
}
fn number(props: &Props, key: &str) -> u32 {
    props.get(key).and_then(|v| v.get()).unwrap_or(0)
}
fn flag(props: &Props, key: &str) -> bool {
    props.get(key).and_then(|v| v.get()).unwrap_or(false)
}
fn link(props: &Props, key: &str) -> Option<String> {
    Some(text(props, key)).filter(|path| path.len() > 1)
}
fn paths(props: &Props, key: &str) -> Vec<String> {
    props.get(key).map(|list| list.iter().filter_map(|v| v.str().map(String::from)).collect()).unwrap_or_default()
}
/// The "address" entries of an aa{sv} list such as AddressData or NameserverData.
fn address_data(props: &Props, key: &str) -> Vec<(String, u32)> {
    let list = props.get(key).and_then(|v| v.get::<Vec<Props>>()).unwrap_or_default();
    list.iter().map(|entry| (text(entry, "address"), number(entry, "prefix"))).filter(|(a, _)| !a.is_empty()).collect()
}
fn ip_info(props: Option<&Props>, v6: bool) -> IpInfo {
    let Some(props) = props else { return IpInfo::default() };
    let dns = if v6 {
        let raw = props.get("Nameservers").and_then(|v| v.get::<Vec<Vec<u8>>>()).unwrap_or_default();
        raw.into_iter().filter_map(|b| <[u8; 16]>::try_from(b).ok()).map(|b| std::net::Ipv6Addr::from(b).to_string()).collect()
    } else {
        address_data(props, "NameserverData").into_iter().map(|(a, _)| a).collect()
    };
    IpInfo { addresses: address_data(props, "AddressData"), gateway: text(props, "Gateway"), dns }
}

pub struct Nm {
    bus: gio::DBusConnection,
    // GetSettings replies by profile path, reused while the profile's VersionId is unchanged.
    cache: RefCell<HashMap<String, Profile>>,
}

impl Nm {
    pub fn new(bus: gio::DBusConnection) -> Self {
        // A vanished bus is shown as "NetworkManager is not running", not as a killed window.
        bus.set_exit_on_close(false);
        Nm { bus, cache: RefCell::default() }
    }

    /// Runs `changed` on a D-Bus worker thread whenever NetworkManager signals anything.
    pub fn watch(&self, changed: impl Fn() + Send + Sync + 'static) {
        for rule in [
            format!("type='signal',sender='{NAME}'"),
            format!("type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{NAME}'"),
        ] {
            let _ = self.bus.call_sync(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "AddMatch",
                Some(&(rule,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                5000,
                gio::Cancellable::NONE,
            );
        }
        self.bus.add_filter(move |_, message, incoming| {
            if incoming && message.message_type() == gio::DBusMessageType::Signal {
                changed();
            }
            Some(message.clone())
        });
    }

    fn call(&self, path: &str, interface: &str, method: &str, parameters: Option<Variant>) -> Result<Variant, String> {
        self.bus
            .call_sync(Some(NAME), path, interface, method, parameters.as_ref(), None, gio::DBusCallFlags::NONE, 5000, gio::Cancellable::NONE)
            .map_err(|mut error| {
                gio::DBusError::strip_remote_error(&mut error);
                error.message().to_string()
            })
    }

    pub fn snapshot(&self) -> Snapshot {
        let Ok(reply) = self.call("/org/freedesktop", "org.freedesktop.DBus.ObjectManager", "GetManagedObjects", None) else {
            return Snapshot::default();
        };
        let objects: HashMap<String, Settings> = reply
            .child_value(0)
            .iter()
            .filter_map(|entry| Some((entry.child_value(0).str()?.to_string(), entry.child_value(1).get()?)))
            .collect();
        let part = |path: &str, interface: &str| objects.get(path).and_then(|o| o.get(interface));
        let mut snap = Snapshot { running: true, ..Snapshot::default() };
        if let Some(root) = part(ROOT, NAME) {
            snap.wireless = flag(root, "WirelessEnabled");
            snap.hardware = flag(root, "WirelessHardwareEnabled");
            snap.connectivity = number(root, "Connectivity");
            snap.primary = link(root, "PrimaryConnection");
        }
        let mut cache = self.cache.borrow_mut();
        cache.retain(|path, _| objects.contains_key(path));
        for (path, interfaces) in &objects {
            if let Some(props) = interfaces.get(DEVICE) {
                let kind = number(props, "DeviceType");
                if kind != 1 && kind != 2 {
                    continue;
                }
                let wifi = interfaces.get(WIRELESS);
                let wired = interfaces.get(WIRED);
                let config = |key: &str, interface: &str| link(props, key).and_then(|path| part(&path, interface));
                snap.devices.push(Device {
                    path: path.clone(),
                    iface: text(props, "Interface"),
                    wifi: kind == 2,
                    state: number(props, "State"),
                    managed: flag(props, "Managed"),
                    carrier: wired.is_some_and(|wired| flag(wired, "Carrier")),
                    caps: wifi.map_or(0, |w| number(w, "WirelessCapabilities")),
                    active: link(props, "ActiveConnection"),
                    active_ap: wifi.and_then(|w| link(w, "ActiveAccessPoint")),
                    available: paths(props, "AvailableConnections"),
                    aps: wifi
                        .map(|w| paths(w, "AccessPoints"))
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|ap| {
                            let props = part(&ap, ACCESS_POINT)?;
                            Some(Ap {
                                ssid: props.get("Ssid")?.fixed_array::<u8>().ok()?.to_vec(),
                                bssid: text(props, "HwAddress"),
                                flags: number(props, "Flags"),
                                wpa: number(props, "WpaFlags"),
                                rsn: number(props, "RsnFlags"),
                                strength: props.get("Strength").and_then(|v| v.get()).unwrap_or(0),
                                path: ap,
                            })
                        })
                        .collect(),
                    driver: text(props, "Driver"),
                    hw: text(props, "HwAddress"),
                    autoconnect: flag(props, "Autoconnect"),
                    ip4_connectivity: number(props, "Ip4Connectivity"),
                    ip6_connectivity: number(props, "Ip6Connectivity"),
                    bitrate: wifi.map_or_else(|| wired.map_or(0, |w| number(w, "Speed").saturating_mul(1000)), |w| number(w, "Bitrate")),
                    ip4: ip_info(config("Ip4Config", IP4), false),
                    ip6: ip_info(config("Ip6Config", IP6), true),
                });
            }
            if let Some(props) = interfaces.get(ACTIVE) {
                snap.actives.insert(
                    path.clone(),
                    Active { id: text(props, "Id"), connection: text(props, "Connection"), state: number(props, "State") },
                );
            }
            if let Some(props) = interfaces.get(PROFILE) {
                let version: u64 = props.get("VersionId").and_then(|v| v.get()).unwrap_or(0);
                if version == 0 || cache.get(path).map(|p| p.version) != Some(version) {
                    let Some(settings) = self.call(path, PROFILE, "GetSettings", None).ok().and_then(|v| v.child_value(0).get()) else {
                        continue;
                    };
                    cache.insert(path.clone(), Profile { version, settings });
                }
                snap.profiles.insert(path.clone(), cache[path].clone());
            }
        }
        snap.devices.sort_by(|a, b| (a.path.len(), &a.path).cmp(&(b.path.len(), &b.path)));
        snap
    }

    fn target(t: &Target) -> (Variant, Variant) {
        (object_path(&t.device), object_path(t.ap.as_deref().unwrap_or("/")))
    }
    /// Activates a saved profile ("/" lets NetworkManager choose); returns the active connection.
    pub fn activate(&self, profile: &str, t: &Target) -> Result<String, String> {
        let (device, ap) = Self::target(t);
        let reply = self.call(ROOT, NAME, "ActivateConnection", Some(Variant::tuple_from_iter([object_path(profile), device, ap])))?;
        Ok(reply.child_value(0).str().unwrap_or_default().to_string())
    }
    /// Saves a new profile and activates it; returns the active connection.
    pub fn add_and_activate(&self, settings: &Settings, t: &Target) -> Result<String, String> {
        let (device, ap) = Self::target(t);
        let reply = self.call(ROOT, NAME, "AddAndActivateConnection", Some(Variant::tuple_from_iter([settings.to_variant(), device, ap])))?;
        Ok(reply.child_value(1).str().unwrap_or_default().to_string())
    }
    pub fn deactivate(&self, active: &str) -> Result<(), String> {
        self.call(ROOT, NAME, "DeactivateConnection", Some(Variant::tuple_from_iter([object_path(active)]))).map(drop)
    }
    pub fn scan(&self, device: &str) -> Result<(), String> {
        self.call(device, WIRELESS, "RequestScan", Some((HashMap::<String, Variant>::new(),).to_variant())).map(drop)
    }
    fn set(&self, path: &str, interface: &str, key: &str, value: Variant) -> Result<(), String> {
        self.call(path, "org.freedesktop.DBus.Properties", "Set", Some((interface, key, value).to_variant())).map(drop)
    }
    pub fn set_wireless(&self, on: bool) -> Result<(), String> {
        self.set(ROOT, NAME, "WirelessEnabled", on.to_variant())
    }
    /// Whether NetworkManager may connect the device by itself.
    pub fn set_autoconnect(&self, device: &str, on: bool) -> Result<(), String> {
        self.set(device, DEVICE, "Autoconnect", on.to_variant())
    }
    pub fn disconnect(&self, device: &str) -> Result<(), String> {
        self.call(device, DEVICE, "Disconnect", None).map(drop)
    }
    pub fn bus(&self) -> &gio::DBusConnection {
        &self.bus
    }
    /// Runs NetworkManager's connectivity check now and waits for it: an NMConnectivityState.
    pub fn check_connectivity(&self) -> Result<u32, String> {
        // The check itself may take up to about 20 seconds on a network that does not answer.
        let reply = self
            .bus
            .call_sync(Some(NAME), ROOT, NAME, "CheckConnectivity", None, None, gio::DBusCallFlags::NONE, 60_000, gio::Cancellable::NONE)
            .map_err(|mut error| {
                gio::DBusError::strip_remote_error(&mut error);
                error.message().to_string()
            })?;
        reply.child_value(0).get::<u32>().ok_or_else(|| "NetworkManager gave no connectivity state.".into())
    }
    /// Replaces a saved profile, refused by NetworkManager if it changed since `version`.
    pub fn update(&self, profile: &str, settings: &Settings, version: u64) -> Result<(), String> {
        let options = HashMap::from([("version-id".to_string(), version.to_variant())]);
        self.call(profile, PROFILE, "Update2", Some((settings.clone(), 0u32, options).to_variant())).map(drop)
    }
    pub fn delete(&self, profile: &str) -> Result<(), String> {
        self.call(profile, PROFILE, "Delete", None).map(drop)
    }
}
