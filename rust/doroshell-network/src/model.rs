// SPDX-License-Identifier: GPL-2.0-or-later
//! NetworkManager state as plain data, and the rules the chooser applies to it.
use gio::glib::{self, prelude::*, Variant};
use std::collections::{BTreeMap, HashMap};

/// A connection profile in NetworkManager's D-Bus form (a{sa{sv}}).
pub type Group = HashMap<String, Variant>;
pub type Settings = HashMap<String, Group>;

// NM80211ApFlags / NM80211ApSecurityFlags / NMDeviceWifiCapabilities / NMDeviceState values.
pub const AP_PRIVACY: u32 = 0x1;
pub const SEC_PSK: u32 = 0x100;
pub const SEC_802_1X: u32 = 0x200;
pub const SEC_SAE: u32 = 0x400;
pub const SEC_OWE: u32 = 0x800;
pub const SEC_OWE_TM: u32 = 0x1000;
pub const SEC_SUITE_B_192: u32 = 0x2000;
const HOTSPOT_CAPS: u32 = 0x40 | 0x20 | 0x8; // AP | RSN | CCMP
pub const ACTIVE_ACTIVATING: u32 = 1;
pub const ACTIVE_ACTIVATED: u32 = 2;
pub const ACTIVE_DEACTIVATED: u32 = 4;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ap {
    pub path: String,
    pub ssid: Vec<u8>,
    pub bssid: String,
    pub flags: u32,
    pub wpa: u32,
    pub rsn: u32,
    pub strength: u8,
}

/// Addresses a device holds now (IP4Config / IP6Config), for the Status dialog.
#[derive(Clone, Debug, Default)]
pub struct IpInfo {
    /// Address and prefix length.
    pub addresses: Vec<(String, u32)>,
    pub gateway: String,
    pub dns: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Device {
    pub path: String,
    pub iface: String,
    pub wifi: bool, // false: Ethernet
    pub state: u32,
    pub managed: bool,
    pub carrier: bool,
    pub caps: u32,
    pub active: Option<String>,
    pub active_ap: Option<String>,
    pub available: Vec<String>,
    pub aps: Vec<Ap>,
    pub driver: String,
    pub hw: String,
    /// Device.Autoconnect: false after "Disable this network device".
    pub autoconnect: bool,
    /// NMConnectivityState of each address family.
    pub ip4_connectivity: u32,
    pub ip6_connectivity: u32,
    /// Link speed in kbit/s: Ethernet's Speed or Wi-Fi's Bitrate.
    pub bitrate: u32,
    pub ip4: IpInfo,
    pub ip6: IpInfo,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub version: u64,
    pub settings: Settings,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileId {
    pub owner: String,
    pub path: String,
    pub uuid: String,
    pub version: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Active {
    pub id: String,
    pub connection: String,
    pub state: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub owner: String,
    pub running: bool,
    pub wireless: bool,
    pub hardware: bool,
    /// NMConnectivityState of the whole system.
    pub connectivity: u32,
    /// The active connection that holds the default route.
    pub primary: Option<String>,
    pub devices: Vec<Device>,
    pub profiles: HashMap<String, Profile>,
    pub actives: HashMap<String, Active>,
}

/// One list row: a device, and for Wi-Fi the access point.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub device: String,
    pub ap: Option<String>,
}

pub fn security(flags: u32, ap_flags: u32) -> &'static str {
    if flags & SEC_SUITE_B_192 != 0 {
        "wpa-eap-suite-b-192"
    } else if flags & SEC_802_1X != 0 {
        "wpa-eap"
    } else if flags & SEC_SAE != 0 {
        "sae"
    } else if flags & SEC_PSK != 0 {
        "wpa-psk"
    } else if flags & (SEC_OWE | SEC_OWE_TM) != 0 {
        "owe"
    } else if flags != 0 {
        "unsupported"
    } else if ap_flags & AP_PRIVACY != 0 {
        "none"
    } else {
        "open"
    }
}

impl Ap {
    pub fn security(&self) -> &'static str {
        security(self.wpa | self.rsn, self.flags)
    }
}

pub fn personal(key: &str) -> bool {
    key == "sae" || key == "wpa-psk"
}

pub fn ssid_name(ssid: &[u8]) -> String {
    String::from_utf8_lossy(ssid).into_owned()
}

/// One row per network name and security, the connected or else strongest access point first.
pub fn nearby(device: &Device) -> Vec<&Ap> {
    let active = |ap: &Ap| device.active_ap.as_deref() == Some(ap.path.as_str());
    let mut best: BTreeMap<(&[u8], &str), &Ap> = BTreeMap::new();
    for ap in device.aps.iter().filter(|ap| !ap.ssid.is_empty()) {
        let slot = best.entry((&ap.ssid, ap.security())).or_insert(ap);
        if active(ap) || (!active(slot) && ap.strength > slot.strength) {
            *slot = ap;
        }
    }
    let mut rows: Vec<&Ap> = best.into_values().collect();
    rows.sort_by_key(|ap| (!active(ap), std::cmp::Reverse(ap.strength)));
    rows
}

pub fn text(settings: &Settings, group: &str, key: &str) -> String {
    settings.get(group).and_then(|g| g.get(key)).and_then(|v| v.str()).unwrap_or_default().to_string()
}

fn mac(text: &str) -> Vec<u8> {
    text.split(':').filter_map(|part| u8::from_str_radix(part, 16).ok()).collect()
}

/// Whether a saved profile belongs to this access point (nm_access_point_connection_valid).
// shortcut: band, channel and cipher lists are not compared; add them if two profiles for one
// name and security ever need telling apart by those.
fn profile_matches(ap: &Ap, settings: &Settings) -> bool {
    let Some(wifi) = settings.get("802-11-wireless") else { return false };
    if text(settings, "connection", "type") != "802-11-wireless" {
        return false;
    }
    if wifi.get("ssid").and_then(|v| v.fixed_array::<u8>().ok().map(<[u8]>::to_vec)) != Some(ap.ssid.clone()) {
        return false;
    }
    if let Some(bssid) = wifi.get("bssid").and_then(|v| v.fixed_array::<u8>().ok()) {
        if bssid != mac(&ap.bssid) {
            return false;
        }
    }
    if !matches!(text(settings, "802-11-wireless", "mode").as_str(), "" | "infrastructure") {
        return false;
    }
    let flags = ap.wpa | ap.rsn;
    match settings.get("802-11-wireless-security").map(|_| text(settings, "802-11-wireless-security", "key-mgmt")) {
        None => flags & !SEC_OWE_TM == 0 && ap.flags & AP_PRIVACY == 0,
        Some(key) => match key.as_str() {
            "none" | "ieee8021x" => flags == 0 && ap.flags & AP_PRIVACY != 0,
            "wpa-psk" => flags & (SEC_PSK | SEC_SAE) != 0,
            "sae" => flags & SEC_SAE != 0,
            "owe" => flags & (SEC_OWE | SEC_OWE_TM) != 0,
            "wpa-eap" => flags & SEC_802_1X != 0,
            "wpa-eap-suite-b-192" => flags & SEC_SUITE_B_192 != 0,
            _ => false,
        },
    }
}

impl Snapshot {
    pub fn profile_id(&self, path: &str) -> Option<ProfileId> {
        let profile = self.profiles.get(path)?;
        let uuid = text(&profile.settings, "connection", "uuid");
        if uuid.is_empty() || self.owner.is_empty() {
            return None;
        }
        Some(ProfileId { owner: self.owner.clone(), path: path.into(), uuid, version: profile.version })
    }

    pub fn matches(&self, id: &ProfileId) -> bool {
        self.profile_id(&id.path).as_ref() == Some(id)
    }
    pub fn device(&self, path: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.path == path)
    }
    pub fn ap(&self, t: &Target) -> Option<&Ap> {
        let path = t.ap.as_deref()?;
        self.device(&t.device)?.aps.iter().find(|ap| ap.path == path)
    }
    /// The device's active connection path.
    pub fn active(&self, t: &Target) -> Option<&str> {
        self.device(&t.device)?.active.as_deref()
    }
    pub fn selected(&self, t: &Target) -> bool {
        self.device(&t.device).is_some_and(|d| d.active.is_some() && (t.ap.is_none() || d.active_ap == t.ap))
    }
    pub fn carrier(&self, t: &Target) -> bool {
        self.device(&t.device).is_some_and(|d| !d.wifi && d.carrier)
    }
    /// Saved profiles usable for this row: matching the access point, or wired ones for Ethernet.
    pub fn saved(&self, t: &Target) -> Vec<&str> {
        let Some(device) = self.device(&t.device) else { return Vec::new() };
        let mut candidates: Vec<&str> = device.available.iter().map(String::as_str).collect();
        let ap = self.ap(t);
        if t.ap.is_none() {
            if let Some(active) = device.active.as_ref().and_then(|path| self.actives.get(path)) {
                if !candidates.contains(&active.connection.as_str()) {
                    candidates.push(&active.connection);
                }
            }
        }
        candidates.retain(|path| {
            self.profiles.get(*path).is_some_and(|profile| match (ap, &t.ap) {
                (Some(ap), _) => profile_matches(ap, &profile.settings),
                (None, Some(_)) => false,
                (None, None) => text(&profile.settings, "connection", "type") == "802-3-ethernet",
            })
        });
        candidates
    }
    /// The most recently used of `saved`.
    pub fn newest<'a>(&self, saved: &[&'a str]) -> Option<&'a str> {
        let stamp = |path: &&&str| {
            self.profiles[**path].settings.get("connection").and_then(|c| c.get("timestamp")).and_then(|v| v.get::<u64>()).unwrap_or(0)
        };
        // Reversed so that ties keep the first profile, as std::max_element does.
        saved.iter().rev().max_by_key(stamp).copied()
    }
    pub fn state_label(&self, device: &Device) -> &'static str {
        match device.state {
            100 => "Connected",
            120 => "Connection failed",
            110 => "Disconnecting…",
            40..=99 => "Connecting…",
            _ if !device.managed => "Unmanaged",
            _ if !device.wifi && !device.carrier => "Cable unplugged",
            _ => "Disconnected",
        }
    }
}

pub fn supports_hotspot(device: &Device) -> bool {
    device.caps & HOTSPOT_CAPS == HOTSPOT_CAPS
}

pub fn valid_hotspot(name: &str, password: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && (8..=63).contains(&password.len()) && password.chars().all(|c| (' '..='~').contains(&c))
}

/// nm_utils_wpa_psk_valid: a passphrase of 8 to 63 bytes, or a 64-digit hexadecimal key.
pub fn psk_valid(text: &str) -> bool {
    (8..=63).contains(&text.len()) || (text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Whether the profile is simple enough for the password prompt to rewrite it.
pub fn editable_secret(profile: &Profile) -> bool {
    const ALLOWED: [&str; 8] =
        ["connection", "802-11-wireless", "802-11-wireless-security", "ipv4", "ipv6", "proxy", "match", "link"];
    profile.version != 0 && profile.settings.keys().all(|name| ALLOWED.contains(&name.as_str()))
}

/// A new profile for the network, owned by the current user. `key` is a `security` result.
pub fn wifi_profile(ssid: &[u8], key: &str, hotspot: bool) -> Option<Settings> {
    let user = glib::user_name().into_string().ok().filter(|name| !name.is_empty())?;
    let group = |pairs: Vec<(&str, Variant)>| pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect::<HashMap<_, _>>();
    let mut profile = Settings::new();
    profile.insert(
        "connection".into(),
        group(vec![
            ("id", ssid_name(ssid).to_variant()),
            ("uuid", glib::uuid_string_random().as_str().to_variant()),
            ("type", "802-11-wireless".to_variant()),
            ("autoconnect", (!hotspot).to_variant()),
            ("permissions", vec![format!("user:{user}:")].to_variant()),
        ]),
    );
    profile.insert(
        "802-11-wireless".into(),
        group(vec![
            ("ssid", Variant::array_from_fixed_array(ssid)),
            ("mode", if hotspot { "ap" } else { "infrastructure" }.to_variant()),
        ]),
    );
    if key != "open" {
        let mut sec = vec![("key-mgmt", key.to_variant())];
        if hotspot {
            sec.push(("proto", vec!["rsn"].to_variant()));
            sec.push(("pairwise", vec!["ccmp"].to_variant()));
        }
        profile.insert("802-11-wireless-security".into(), group(sec));
    }
    if key.starts_with("wpa-eap") {
        let suite_b = key == "wpa-eap-suite-b-192";
        let mut enterprise = vec![("eap", vec![if suite_b { "tls" } else { "peap" }].to_variant())];
        if !suite_b {
            enterprise.push(("phase2-auth", "mschapv2".to_variant()));
        }
        profile.insert("802-1x".into(), group(enterprise));
    }
    if hotspot {
        profile.insert("ipv4".into(), group(vec![("method", "shared".to_variant())]));
    }
    Some(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(settings: &Settings, group: &str, key: &str) -> Vec<String> {
        settings[group][key].get().unwrap()
    }

    // The cases of native/network/model_test.cpp.
    #[test]
    fn security_names_and_new_profiles() {
        assert_eq!(security(0, 0), "open");
        assert_eq!(security(0, AP_PRIVACY), "none"); // WEP
        assert_eq!(security(SEC_OWE, AP_PRIVACY), "owe");
        assert_eq!(security(SEC_PSK | SEC_SAE, AP_PRIVACY), "sae");
        assert!(valid_hotspot("Home", "password"));
        assert!(!valid_hotspot(&"é".repeat(17), "password"), "SSID byte limit");
        assert!(!valid_hotspot("Home", "passwörd"));

        let ap = wifi_profile(b"phone", "wpa-psk", true).unwrap();
        assert_eq!(strings(&ap, "connection", "permissions").len(), 1, "profiles belong to the user");
        assert_eq!(ap["connection"]["autoconnect"].get::<bool>(), Some(false));
        assert_eq!(text(&ap, "802-11-wireless", "mode"), "ap");
        assert_eq!(strings(&ap, "802-11-wireless-security", "proto"), ["rsn"]);
        assert_eq!(strings(&ap, "802-11-wireless-security", "pairwise"), ["ccmp"]);
        assert_eq!(text(&ap, "ipv4", "method"), "shared");
        assert_eq!(ap.to_variant().type_().as_str(), "a{sa{sv}}");
        assert!(!wifi_profile(b"phone", "open", false).unwrap().contains_key("802-11-wireless-security"));
        assert_eq!(strings(&wifi_profile(b"phone", "wpa-eap-suite-b-192", false).unwrap(), "802-1x", "eap"), ["tls"]);
    }

    fn ap(path: &str, ssid: &str, rsn: u32, strength: u8) -> Ap {
        Ap { path: path.into(), ssid: ssid.into(), bssid: "02:00:00:00:00:01".into(), flags: AP_PRIVACY, rsn, strength, ..Ap::default() }
    }

    #[test]
    fn rows_and_saved_profiles() {
        let mut device = Device { path: "/d".into(), wifi: true, managed: true, state: 100, ..Device::default() };
        device.aps = vec![ap("/1", "home", SEC_PSK, 40), ap("/2", "home", SEC_PSK, 90), ap("/3", "cafe", 0, 95), ap("/4", "", 0, 99)];
        device.aps[2].flags = 0;
        assert_eq!(nearby(&device).iter().map(|ap| ap.path.as_str()).collect::<Vec<_>>(), ["/3", "/2"]);
        device.active_ap = Some("/1".into());
        device.active = Some("/a".into());
        assert_eq!(nearby(&device).iter().map(|ap| ap.path.as_str()).collect::<Vec<_>>(), ["/1", "/3"]);

        let mut home = wifi_profile(b"home", "wpa-psk", false).unwrap();
        let mut snap = Snapshot::default();
        device.available = vec!["/p/home".into(), "/p/cafe".into(), "/p/spot".into()];
        snap.profiles.insert("/p/home".into(), Profile { version: 1, settings: home.clone() });
        snap.profiles.insert("/p/cafe".into(), Profile { version: 1, settings: wifi_profile(b"cafe", "open", false).unwrap() });
        snap.profiles.insert("/p/spot".into(), Profile { version: 1, settings: wifi_profile(b"home", "wpa-psk", true).unwrap() });
        snap.devices.push(device);
        let row = |ap: &str| Target { device: "/d".into(), ap: Some(ap.into()) };
        assert_eq!(snap.saved(&row("/1")), ["/p/home"]);
        assert_eq!(snap.saved(&row("/3")), ["/p/cafe"]);
        assert!(snap.saved(&row("/gone")).is_empty());
        assert!(snap.selected(&row("/1")) && !snap.selected(&row("/3")));
        assert_eq!(snap.state_label(&snap.devices[0]), "Connected");

        assert!(editable_secret(&snap.profiles["/p/home"]));
        home.insert("802-1x".into(), HashMap::new());
        assert!(!editable_secret(&Profile { version: 1, settings: home.clone() }));
        assert!(!editable_secret(&snap.profiles.get("/p/cafe").map(|p| Profile { version: 0, ..p.clone() }).unwrap()));
        assert!(psk_valid("12345678") && !psk_valid("1234567") && psk_valid(&"a".repeat(64)) && !psk_valid(&"z".repeat(64)));
    }
}
