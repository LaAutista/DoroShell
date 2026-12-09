// SPDX-License-Identifier: GPL-2.0-or-later
//! The IPv4 and IPv6 dialogs as plain data: a profile's "ipv4"/"ipv6" group to dialog values and
//! back, and the checks a dialog runs before OK. A section the user did not change is neither
//! checked nor rewritten, so whatever NetworkManager keeps there survives an OK.
use crate::model::Settings;
use gio::glib::{prelude::*, Variant};
use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

/// What the dialog shows for one protocol.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Form {
    /// NetworkManager's method: the radios choose "auto" or "manual"; others are kept until changed.
    pub method: String,
    pub address: String,
    /// IPv4: a dotted mask; IPv6: the prefix length.
    pub mask: String,
    pub gateway: String,
    pub dns_auto: bool,
    /// Servers in order of use: preferred, alternate, then the Advanced dialog's.
    pub dns: Vec<String>,
    pub search: Vec<String>,
    /// -1: automatic.
    pub metric: i64,
}

impl Form {
    fn addressing(&self) -> (&str, &str, &str, &str) {
        (&self.method, &self.address, &self.mask, &self.gateway)
    }
    fn servers(&self) -> (bool, &[String]) {
        (self.dns_auto, &self.dns)
    }
}

pub fn group(v6: bool) -> &'static str {
    if v6 {
        "ipv6"
    } else {
        "ipv4"
    }
}

pub fn parse4(text: &str) -> Option<Ipv4Addr> {
    // u8 parsing takes "010" as 10, as the dotted field shows it; std's parser refuses it.
    let parts: Vec<u8> = text.split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
    <[u8; 4]>::try_from(parts).ok().map(Ipv4Addr::from)
}

/// The prefix length of a contiguous mask such as 255.255.255.0.
pub fn mask_prefix(mask: Ipv4Addr) -> Option<u32> {
    let bits = u32::from(mask);
    (bits.leading_ones() + bits.trailing_zeros() == 32).then_some(bits.leading_ones())
}

pub fn prefix_mask(prefix: u32) -> Ipv4Addr {
    Ipv4Addr::from(u32::MAX.checked_shl(32 - prefix.min(32)).unwrap_or(0))
}

/// A DNS entry without the DNS-over-TLS server name NetworkManager may keep after '#'.
fn server_address(entry: &str) -> &str {
    entry.split('#').next().unwrap_or_default()
}

pub fn form(settings: &Settings, v6: bool) -> Form {
    let group = settings.get(group(v6));
    let get = |key: &str| group.and_then(|g| g.get(key));
    let text = |key: &str| get(key).and_then(|v| v.str().map(String::from)).unwrap_or_default();
    let method = Some(text("method")).filter(|m| !m.is_empty()).unwrap_or_else(|| "auto".into());
    let first = get("address-data").and_then(|v| v.get::<Vec<HashMap<String, Variant>>>()).and_then(|list| list.into_iter().next());
    let (address, mask) = first
        .and_then(|entry| Some((entry.get("address")?.str()?.to_string(), entry.get("prefix")?.get::<u32>()?)))
        .map(|(address, prefix)| (address, if v6 { prefix.to_string() } else { prefix_mask(prefix).to_string() }))
        .unwrap_or_default();
    let dns: Vec<String> = match get("dns-data").and_then(|v| v.get::<Vec<String>>()) {
        Some(data) => data.iter().map(|entry| server_address(entry).to_string()).collect(),
        None if v6 => get("dns").and_then(|v| v.get::<Vec<Vec<u8>>>()).unwrap_or_default().into_iter()
            .filter_map(|bytes| <[u8; 16]>::try_from(bytes).ok().map(|b| Ipv6Addr::from(b).to_string()))
            .collect(),
        // NetworkManager sends IPv4 servers as numbers holding the address bytes in network order.
        None => get("dns").and_then(|v| v.get::<Vec<u32>>()).unwrap_or_default().into_iter()
            .map(|n| Ipv4Addr::from(n.to_ne_bytes()).to_string())
            .collect(),
    };
    let ignore_auto = get("ignore-auto-dns").and_then(|v| v.get::<bool>()).unwrap_or(false);
    Form {
        dns_auto: method != "manual" && dns.is_empty() && !ignore_auto,
        method,
        address,
        mask,
        gateway: text("gateway"),
        dns,
        search: get("dns-search").and_then(|v| v.get::<Vec<String>>()).unwrap_or_default(),
        metric: get("route-metric").and_then(|v| v.get::<i64>()).unwrap_or(-1),
    }
}

pub fn valid_server(text: &str, v6: bool) -> bool {
    if v6 {
        text.parse::<Ipv6Addr>().is_ok()
    } else {
        parse4(text).is_some()
    }
}

pub fn valid_domain(name: &str) -> bool {
    // A leading "~" makes a routing-only domain; "~." routes every lookup through this connection.
    let name = name.strip_prefix('~').unwrap_or(name);
    name == "."
        || (name.len() <= 253
            && name.trim_end_matches('.').split('.').all(|label| {
                (1..=63).contains(&label.len()) && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
}

/// The first problem with the sections the user changed, worded for the dialog.
pub fn check(before: &Form, after: &Form, v6: bool) -> Result<(), String> {
    if after.addressing() != before.addressing() && after.method == "manual" {
        if v6 {
            let address = after.address.parse::<Ipv6Addr>().map_err(|_| "Enter a valid IPv6 address.")?;
            if address.is_unspecified() || address.is_loopback() || address.is_multicast() {
                return Err(format!("{address} cannot be used as this computer's address."));
            }
            if !matches!(after.mask.parse::<u32>(), Ok(1..=128)) {
                return Err("The subnet prefix length must be a number from 1 to 128.".into());
            }
            if !after.gateway.is_empty() {
                let gateway = after.gateway.parse::<Ipv6Addr>().map_err(|_| "The default gateway is not a valid IPv6 address.")?;
                if gateway.is_unspecified() || gateway.is_multicast() || gateway == address {
                    return Err(format!("{gateway} cannot be the default gateway."));
                }
            }
        } else {
            let address = parse4(&after.address).ok_or("Enter a valid IP address.")?;
            if !(1..=223).contains(&address.octets()[0]) || address.is_loopback() {
                return Err(format!("{address} cannot be used as this computer's address."));
            }
            if after.mask.is_empty() {
                return Err("Enter a subnet mask.".into());
            }
            let prefix = parse4(&after.mask)
                .and_then(mask_prefix)
                .filter(|p| *p > 0)
                .ok_or("The subnet mask must be contiguous, such as 255.255.255.0.")?;
            if !after.gateway.is_empty() {
                let gateway = parse4(&after.gateway).ok_or("The default gateway is not a valid IP address.")?;
                let net = |a: Ipv4Addr| u32::from(a) & u32::from(prefix_mask(prefix));
                if gateway == address {
                    return Err("The default gateway must differ from the IP address.".into());
                }
                if prefix < 32 && net(gateway) != net(address) {
                    return Err("The default gateway is not on the same subnet as the IP address and subnet mask.".into());
                }
            }
        }
    }
    if after.servers() != before.servers() && !after.dns_auto {
        if let Some(bad) = after.dns.iter().find(|server| !valid_server(server, v6)) {
            return Err(format!("The DNS server address “{bad}” is not valid."));
        }
    }
    if after.search != before.search {
        if let Some(bad) = after.search.iter().find(|name| !valid_domain(name)) {
            return Err(format!("“{bad}” is not a valid DNS suffix."));
        }
    }
    if !(-1..=u32::MAX as i64).contains(&after.metric) {
        return Err("The interface metric must be a number from 0 to 4294967295.".into());
    }
    Ok(())
}

/// Writes the sections that differ between `before` and `after` into the profile.
pub fn apply(settings: &mut Settings, v6: bool, before: &Form, after: &Form) {
    let g = settings.entry(group(v6).to_string()).or_default();
    if after.addressing() != before.addressing() {
        g.insert("method".into(), after.method.to_variant());
        // Sent together, the deprecated "addresses" would win over "address-data" on older daemons.
        g.remove("addresses");
        let mut data = g.get("address-data").and_then(|v| v.get::<Vec<HashMap<String, Variant>>>()).unwrap_or_default();
        if after.method == "manual" {
            let prefix = if v6 { after.mask.parse().unwrap_or(64) } else { parse4(&after.mask).and_then(mask_prefix).unwrap_or(24) };
            let mut first = data.first().cloned().unwrap_or_default();
            first.insert("address".into(), after.address.to_variant());
            first.insert("prefix".into(), prefix.to_variant());
            // shortcut: only the first address is editable; further ones stay as NetworkManager has them.
            if data.is_empty() {
                data.push(first);
            } else {
                data[0] = first;
            }
            g.insert("address-data".into(), data.to_variant());
            if after.gateway.is_empty() {
                g.remove("gateway");
            } else {
                g.insert("gateway".into(), after.gateway.to_variant());
            }
        } else {
            // Automatic addressing: NetworkManager refuses a gateway without static addresses.
            g.insert("address-data".into(), Vec::<HashMap<String, Variant>>::new().to_variant());
            g.remove("gateway");
        }
    }
    if after.servers() != before.servers() {
        let servers: Vec<&String> = if after.dns_auto { Vec::new() } else { after.dns.iter().filter(|s| !s.is_empty()).collect() };
        if before.dns_auto != after.dns_auto {
            g.insert("ignore-auto-dns".into(), (!after.dns_auto).to_variant());
        }
        if let Some(old) = g.get("dns-data").and_then(|v| v.get::<Vec<String>>()) {
            // Keep the DNS-over-TLS server name of every server that stays.
            let named = |server: &String| old.iter().find(|entry| server_address(entry) == server).cloned().unwrap_or_else(|| server.clone());
            g.insert("dns-data".into(), servers.iter().map(|s| named(s)).collect::<Vec<_>>().to_variant());
            g.remove("dns");
        } else if v6 {
            let bytes: Vec<Vec<u8>> = servers.iter().filter_map(|s| s.parse::<Ipv6Addr>().ok()).map(|a| a.octets().to_vec()).collect();
            g.insert("dns".into(), bytes.to_variant());
        } else {
            let numbers: Vec<u32> = servers.iter().filter_map(|s| parse4(s)).map(|a| u32::from_ne_bytes(a.octets())).collect();
            g.insert("dns".into(), numbers.to_variant());
        }
    }
    if after.search != before.search {
        g.insert("dns-search".into(), after.search.to_variant());
    }
    if after.metric != before.metric {
        g.insert("route-metric".into(), after.metric.to_variant());
    }
}

/// Whether the adapter dialog's checkbox for this protocol is ticked.
pub fn enabled(settings: &Settings, v6: bool) -> bool {
    !matches!(form(settings, v6).method.as_str(), "disabled" | "ignore")
}

/// The checkbox: off turns the protocol off (NetworkManager accepts no addresses or DNS with that),
/// on turns automatic configuration back on.
pub fn set_enabled(settings: &mut Settings, v6: bool, on: bool) {
    let g = settings.entry(group(v6).to_string()).or_default();
    if on {
        g.insert("method".into(), "auto".to_variant());
        return;
    }
    g.insert("method".into(), "disabled".to_variant());
    for key in ["address-data", "addresses", "gateway", "dns", "dns-data", "dns-search"] {
        g.remove(key);
    }
}

/// A comma- or space-separated list as typed in the Advanced dialog.
pub fn list(text: &str) -> Vec<String> {
    text.split([',', ' ', ';']).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// Priorities in the requested order after swapping adjacent rows at `at`. A gap is 1
/// for neighbours whose order NetworkManager must preserve regardless of last use.
pub fn ranked(priorities: &[i32], gaps: &[i32], at: usize) -> Option<Vec<i32>> {
    let mut best = None;
    let mut cost = (usize::MAX, i64::MAX);
    // Only this pair is out of order. Try its possible split and change neighbours
    // only as far as necessary. NM accepts priorities between -999 and 999.
    for split in (priorities[at] - gaps[at]).max(-999)..=priorities[at + 1] {
        let mut ranks = priorities.to_vec();
        ranks[at + 1] = split;
        for i in (0..=at).rev() {
            ranks[i] = ranks[i].max(ranks[i + 1] + gaps[i]);
        }
        for i in at + 2..ranks.len() {
            ranks[i] = ranks[i].min(ranks[i - 1] - gaps[i - 1]);
        }
        if ranks[0] > 999 || *ranks.last()? < -999 { continue; }
        let edits = ranks.iter().zip(priorities).filter(|(a, b)| a != b).count();
        let distance = ranks.iter().zip(priorities).map(|(a, b)| i64::from((a - b).abs())).sum();
        if (edits, distance) < cost {
            cost = (edits, distance);
            best = Some(ranks);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(group: &str, pairs: Vec<(&str, Variant)>) -> Settings {
        HashMap::from([(group.to_string(), pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())])
    }
    fn address(text: &str, prefix: u32) -> HashMap<String, Variant> {
        HashMap::from([("address".to_string(), text.to_variant()), ("prefix".to_string(), prefix.to_variant())])
    }
    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn masks_and_addresses() {
        assert_eq!(mask_prefix(Ipv4Addr::new(255, 255, 255, 0)), Some(24));
        assert_eq!(mask_prefix(Ipv4Addr::new(255, 255, 255, 255)), Some(32));
        assert_eq!(mask_prefix(Ipv4Addr::new(255, 255, 128, 0)), Some(17));
        assert_eq!(mask_prefix(Ipv4Addr::new(255, 0, 255, 0)), None, "not contiguous");
        assert_eq!(mask_prefix(Ipv4Addr::new(0, 255, 255, 255)), None);
        assert_eq!(prefix_mask(24), Ipv4Addr::new(255, 255, 255, 0));
        assert_eq!(prefix_mask(0), Ipv4Addr::new(0, 0, 0, 0));
        assert_eq!(prefix_mask(32), Ipv4Addr::new(255, 255, 255, 255));
        for prefix in 0..=32 {
            assert_eq!(mask_prefix(prefix_mask(prefix)), Some(prefix));
        }
        assert_eq!(parse4("192.168.001.10"), Some(Ipv4Addr::new(192, 168, 1, 10)));
        assert_eq!(parse4("192.168.1.256"), None);
        assert_eq!(parse4("192.168..1"), None);
        assert_eq!(parse4("1.2.3"), None);
        assert_eq!(parse4("1.2.3.4.5"), None);
        assert_eq!(list("a.example, b.example;c  d"), ["a.example", "b.example", "c", "d"]);
    }

    #[test]
    fn profile_to_dialog() {
        // The live format: DNS-over-TLS names in dns-data, the numeric list beside it.
        let live = settings(
            "ipv4",
            vec![
                ("method", "auto".to_variant()),
                ("address-data", Vec::<HashMap<String, Variant>>::new().to_variant()),
                ("dns", vec![16843009u32, 16777217].to_variant()),
                ("dns-data", strings(&["1.1.1.1#cloudflare-dns.com", "1.0.0.1#cloudflare-dns.com"]).to_variant()),
            ],
        );
        let f = form(&live, false);
        assert_eq!((f.method.as_str(), f.address.as_str(), f.dns_auto, f.metric), ("auto", "", false, -1));
        assert_eq!(f.dns, ["1.1.1.1", "1.0.0.1"]);

        // Without dns-data: the numbers are the address bytes in network order.
        let numeric = settings("ipv4", vec![("dns", vec![u32::from_ne_bytes([208, 67, 222, 222])].to_variant())]);
        assert_eq!(form(&numeric, false).dns, ["208.67.222.222"]);
        assert_eq!(form(&Settings::new(), false), Form { method: "auto".into(), dns_auto: true, metric: -1, ..Form::default() });

        let fixed = settings(
            "ipv4",
            vec![
                ("method", "manual".to_variant()),
                ("address-data", vec![address("192.168.1.20", 24)].to_variant()),
                ("gateway", "192.168.1.1".to_variant()),
                ("dns-search", strings(&["home.arpa"]).to_variant()),
                ("route-metric", 50i64.to_variant()),
            ],
        );
        let f = form(&fixed, false);
        assert_eq!((f.address.as_str(), f.mask.as_str(), f.gateway.as_str()), ("192.168.1.20", "255.255.255.0", "192.168.1.1"));
        assert!(!f.dns_auto, "a static address takes static DNS");
        assert_eq!((f.search.clone(), f.metric), (strings(&["home.arpa"]), 50));

        let v6 = settings(
            "ipv6",
            vec![
                ("method", "manual".to_variant()),
                ("address-data", vec![address("2001:db8::5", 64)].to_variant()),
                ("dns", vec!["2606:4700:4700::1111".parse::<Ipv6Addr>().unwrap().octets().to_vec()].to_variant()),
            ],
        );
        let f = form(&v6, true);
        assert_eq!((f.address.as_str(), f.mask.as_str()), ("2001:db8::5", "64"));
        assert_eq!(f.dns, ["2606:4700:4700::1111"]);
    }

    #[test]
    fn checks() {
        let before = Form { method: "auto".into(), dns_auto: true, metric: -1, ..Form::default() };
        let manual = |address: &str, mask: &str, gateway: &str| Form {
            method: "manual".into(),
            address: address.into(),
            mask: mask.into(),
            gateway: gateway.into(),
            dns_auto: false,
            ..before.clone()
        };
        assert_eq!(check(&before, &manual("192.168.1.20", "255.255.255.0", "192.168.1.1"), false), Ok(()));
        assert_eq!(check(&before, &manual("192.168.1.", "255.255.255.0", "192.168.1.1"), false).unwrap_err(), "Enter a valid IP address.");
        assert!(check(&before, &manual("127.0.0.1", "255.0.0.0", "127.0.0.2"), false).is_err());
        assert!(check(&before, &manual("224.0.0.1", "255.0.0.0", "224.0.0.2"), false).is_err());
        assert!(check(&before, &manual("192.168.1.20", "255.0.255.0", "192.168.1.1"), false).unwrap_err().contains("contiguous"));
        assert!(check(&before, &manual("192.168.1.20", "0.0.0.0", "192.168.1.1"), false).is_err());
        assert!(check(&before, &manual("192.168.1.20", "255.255.255.0", ""), false).is_ok());
        assert!(check(&before, &manual("2001:db8::1", "64", ""), true).is_ok());
        assert!(check(&before, &manual("192.168.1.20", "255.255.255.0", "192.168.2.1"), false).unwrap_err().contains("same subnet"));
        assert_eq!(check(&before, &manual("192.168.1.20", "255.255.0.0", "192.168.2.1"), false), Ok(()));
        assert_eq!(check(&before, &manual("10.0.0.2", "255.255.255.255", "10.9.9.9"), false), Ok(()), "/32 routes to any gateway");

        let mut dns = Form { dns_auto: false, dns: strings(&["1.1.1.1", "1.1.1"]), ..before.clone() };
        assert!(check(&before, &dns, false).unwrap_err().contains("“1.1.1”"));
        dns.dns.pop();
        assert_eq!(check(&before, &dns, false), Ok(()));
        // An entry NetworkManager wrote in a form the dialog cannot type does not block an OK that leaves it alone.
        let odd = Form { dns_auto: false, dns: strings(&["[2001:db8::1]:53"]), ..before.clone() };
        assert_eq!(check(&odd, &odd, true), Ok(()));

        let search = Form { search: strings(&["home.arpa", "~."]), ..before.clone() };
        assert_eq!(check(&before, &search, false), Ok(()));
        assert!(check(&before, &Form { search: strings(&["bad_name"]), ..before.clone() }, false).is_err());

        assert_eq!(check(&before, &manual("2001:db8::5", "64", "fe80::1"), true), Ok(()));
        assert!(check(&before, &manual("2001:db8::5", "129", "fe80::1"), true).unwrap_err().contains("1 to 128"));
        assert!(check(&before, &manual("ff02::1", "64", "fe80::1"), true).is_err());
        assert!(check(&before, &manual("2001:db8::5", "64", ""), true).is_ok());
        assert!(check(&before, &Form { metric: -2, ..before.clone() }, false).is_err());
    }

    #[test]
    fn dialog_to_profile() {
        let live = settings(
            "ipv4",
            vec![
                ("method", "auto".to_variant()),
                ("address-data", Vec::<HashMap<String, Variant>>::new().to_variant()),
                ("addresses", Vec::<Vec<u32>>::new().to_variant()),
                ("dns", vec![16843009u32, 16777217].to_variant()),
                ("dns-data", strings(&["1.1.1.1#cloudflare-dns.com", "1.0.0.1#cloudflare-dns.com"]).to_variant()),
                ("dns-priority", (-1i32).to_variant()),
            ],
        );
        let before = form(&live, false);

        // OK with nothing changed leaves the profile exactly as it was.
        let mut same = live.clone();
        apply(&mut same, false, &before, &before);
        assert_eq!(same, live);

        // A static address: method, address-data and gateway; DNS untouched, names and all.
        let mut fixed = live.clone();
        let after = Form { method: "manual".into(), address: "192.168.1.20".into(), mask: "255.255.255.0".into(), gateway: "192.168.1.1".into(), ..before.clone() };
        apply(&mut fixed, false, &before, &after);
        let g = &fixed["ipv4"];
        assert_eq!(g["method"].str(), Some("manual"));
        assert!(!g.contains_key("addresses"));
        assert_eq!(g["address-data"].get::<Vec<HashMap<String, Variant>>>().unwrap(), [address("192.168.1.20", 24)]);
        assert_eq!(g["gateway"].str(), Some("192.168.1.1"));
        assert_eq!(g["dns-data"], live["ipv4"]["dns-data"]);
        assert_eq!(g["dns-priority"], live["ipv4"]["dns-priority"], "other keys stay");
        assert_eq!(form(&fixed, false), after, "the dialog reads back what it wrote");

        // Changing the alternate server keeps the preferred server's DNS-over-TLS name.
        let mut dns = live.clone();
        let after = Form { dns: strings(&["1.1.1.1", "9.9.9.9", "8.8.8.8"]), ..before.clone() };
        apply(&mut dns, false, &before, &after);
        assert_eq!(dns["ipv4"]["dns-data"].get::<Vec<String>>().unwrap(), ["1.1.1.1#cloudflare-dns.com", "9.9.9.9", "8.8.8.8"]);
        assert!(!dns["ipv4"].contains_key("dns"));
        assert!(!dns["ipv4"].contains_key("ignore-auto-dns"), "editing a DNS address preserves DHCP DNS");

        // Back to automatic: no static address, gateway or servers.
        let mut auto = fixed.clone();
        let fixed_form = form(&fixed, false);
        apply(&mut auto, false, &fixed_form, &Form { method: "auto".into(), address: "".into(), mask: "".into(), gateway: "".into(), dns_auto: true, dns: vec![], ..fixed_form.clone() });
        assert_eq!(auto["ipv4"]["address-data"], Vec::<HashMap<String, Variant>>::new().to_variant());
        assert!(!auto["ipv4"].contains_key("gateway"));
        assert_eq!(auto["ipv4"]["dns-data"].get::<Vec<String>>().unwrap(), Vec::<String>::new());
        assert_eq!(auto["ipv4"]["ignore-auto-dns"].get::<bool>(), Some(false));

        // Without dns-data: numbers for IPv4, byte arrays for IPv6; search domains and metric.
        let mut plain = Settings::new();
        let before = form(&plain, false);
        apply(&mut plain, false, &before, &Form { dns_auto: false, dns: strings(&["208.67.222.222"]), search: strings(&["home.arpa"]), metric: 100, ..before.clone() });
        assert_eq!(plain["ipv4"]["dns"].get::<Vec<u32>>().unwrap(), [u32::from_ne_bytes([208, 67, 222, 222])]);
        assert_eq!(plain["ipv4"]["dns-search"].get::<Vec<String>>().unwrap(), ["home.arpa"]);
        assert_eq!(plain["ipv4"]["route-metric"].get::<i64>(), Some(100));
        let before6 = form(&plain, true);
        let after6 = Form { method: "manual".into(), address: "2001:db8::5".into(), mask: "64".into(), gateway: "fe80::1".into(), dns_auto: false, dns: strings(&["2606:4700:4700::1111"]), ..before6.clone() };
        assert_eq!(check(&before6, &after6, true), Ok(()), "a link-local gateway is fine for IPv6");
        apply(&mut plain, true, &before6, &after6);
        assert_eq!(plain["ipv6"]["address-data"].get::<Vec<HashMap<String, Variant>>>().unwrap(), [address("2001:db8::5", 64)]);
        assert_eq!(plain["ipv6"]["dns"].type_().as_str(), "aay");
        assert_eq!(form(&plain, true), after6);
        assert_eq!(plain.to_variant().type_().as_str(), "a{sa{sv}}");
    }

    #[test]
    fn protocol_checkboxes() {
        let mut s = settings("ipv6", vec![("method", "manual".to_variant()), ("address-data", vec![address("2001:db8::5", 64)].to_variant())]);
        assert!(enabled(&s, true) && enabled(&s, false));
        set_enabled(&mut s, true, false);
        assert!(!enabled(&s, true));
        assert!(!s["ipv6"].contains_key("address-data"), "NetworkManager accepts no addresses with method disabled");
        set_enabled(&mut s, true, true);
        assert_eq!(form(&s, true).method, "auto");
        assert!(!enabled(&settings("ipv6", vec![("method", "ignore".to_variant())]), true));
    }

    #[test]
    fn priorities() {
        assert_eq!(ranked(&[0, 0, 0], &[0, 1], 1).unwrap(), [0, 0, -1]);
        assert_eq!(ranked(&[999, 999], &[1], 0).unwrap(), [999, 998]);
        assert_eq!(ranked(&[-999, -999], &[1], 0).unwrap(), [-998, -999]);
        assert_eq!(ranked(&[5, 10, 0], &[0, 0], 0).unwrap().iter().zip([5, 10, 0]).filter(|(a,b)| **a != *b).count(), 1);
    }
}
