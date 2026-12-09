// SPDX-License-Identifier: GPL-2.0-or-later
use super::*;
use crate::{fake, ip};

#[test]
fn update_prefers_modern_fields_and_keeps_legacy_only_inputs() {
    let bus = fake::Bus::start();
    let (_server, state) = fake::serve(&bus.address);
    let nm = Nm::new(fake::connect(&bus.address));
    let mut original = model::wifi_profile(b"test", "open", false).unwrap();
    for family in ["ipv4", "ipv6"] {
        let addresses = if family == "ipv4" { Vec::<Vec<u32>>::new().to_variant() } else { Vec::<(Vec<u8>, u32, Vec<u8>)>::new().to_variant() };
        let routes = if family == "ipv4" { Vec::<Vec<u32>>::new().to_variant() } else { Vec::<(Vec<u8>, u32, Vec<u8>, u32)>::new().to_variant() };
        let dns = if family == "ipv4" { vec![16843009u32].to_variant() } else { vec![vec![0u8; 16]].to_variant() };
        original.insert(family.into(), Props::from([
            ("addresses".into(), addresses), ("routes".into(), routes), ("dns".into(), dns),
            ("address-data".into(), Vec::<Props>::new().to_variant()), ("route-data".into(), Vec::<Props>::new().to_variant()),
            ("dns-data".into(), Vec::<String>::new().to_variant()),
        ]));
    }
    let path = {
        let mut f = state.lock().unwrap();
        let device = f.add_wifi("wlan0", 0);
        f.add_profile(&device, original.clone())
    };
    let id = nm.snapshot().profile_id(&path).unwrap();
    nm.update(&id, &original).unwrap();
    for family in ["ipv4", "ipv6"] {
        let f = state.lock().unwrap();
        let group = &f.profiles[&path][family];
        for (modern, old) in [("address-data", "addresses"), ("route-data", "routes"), ("dns-data", "dns")] {
            assert_eq!(group.get(modern), original[family].get(modern));
            assert!(!group.contains_key(old));
            original.get_mut(family).unwrap().remove(modern);
        }
    }
    nm.update(&nm.snapshot().profile_id(&path).unwrap(), &original).unwrap();
    assert_eq!(state.lock().unwrap().profiles[&path], original);
}

#[test]
fn replaced_owner_cannot_receive_an_old_edit_or_delete() {
    let bus = fake::Bus::start();
    let nm = Nm::new(fake::connect(&bus.address));
    let serve = || {
        let (server, state) = fake::serve(&bus.address);
        let mut f = state.lock().unwrap();
        let device = f.add_wifi("wlan0", 0);
        let path = f.add_profile(&device, model::wifi_profile(b"fixture", "open", false).unwrap());
        drop(f);
        (server, state, path)
    };
    let (first, _, path) = serve();
    let old = nm.snapshot().profile_id(&path).unwrap();
    first.close_sync(gio::Cancellable::NONE).unwrap();
    let (_next, state, replacement) = serve();
    assert_eq!(path, replacement);
    let current = nm.snapshot();
    let new = current.profile_id(&path).unwrap();
    assert_eq!(old.version, new.version);
    assert_ne!(old.owner, new.owner);
    assert_ne!(old.uuid, new.uuid);
    assert!(!current.matches(&old));
    let settings = &current.profiles[&path].settings;
    assert!(nm.update(&old, settings).is_err());
    assert!(nm.delete(&old).is_err());
    assert!(nm.delete(&ProfileId { uuid: old.uuid, ..new.clone() }).is_err());
    state.lock().unwrap().set(ROOT, NAME, "Version", "1.42.8".to_variant());
    state.lock().unwrap().set(&path, PROFILE, "VersionId", 0u64.to_variant());
    let unversioned = nm.snapshot().profile_id(&path).unwrap();
    assert!(nm.update(&unversioned, settings).unwrap_err().contains("1.44"));
    assert!(nm.delete(&unversioned).unwrap_err().contains("1.44"));
    assert!(state.lock().unwrap().calls.is_empty());
}

/// The fixture script starts the daemon and gives this test its own bus, network and keyfile store.
#[test]
#[ignore = "run tests/private-nm.sh with the network test executable"]
fn real_profile_edits_preserve_rich_settings() {
    let pid: u32 = std::env::var("DOROSHELL_PRIVATE_NM_PID").unwrap().parse().unwrap();
    let bus = fake::connect("unix:path=/run/doroshell-nm-test/bus");
    let peer = bus.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus",
        "GetConnectionUnixProcessID", Some(&(NAME,).to_variant()), None, gio::DBusCallFlags::NONE, 5000, gio::Cancellable::NONE).unwrap();
    assert_eq!(peer.child_value(0).get::<u32>(), Some(pid));
    let nm = Nm::new(bus);
    assert!(nm.snapshot().running);
    let mut settings = model::wifi_profile(b"DoroShell private fixture", "wpa-psk", false).unwrap();
    settings.get_mut("connection").unwrap().insert("autoconnect".into(), false.to_variant());
    settings.get_mut("802-11-wireless-security").unwrap().insert("psk".into(), "test-fixture-only".to_variant());
    for (family, address, prefix, dns) in [
        ("ipv4", "192.0.2.15", 24u32, "192.0.2.53#v4.example"),
        ("ipv6", "2001:db8::15", 64, "2001:db8::53#v6.example"),
    ] {
        let addr = Props::from([("address".into(), address.to_variant()), ("prefix".into(), prefix.to_variant())]);
        settings.insert(family.into(), Props::from([
            ("method".into(), "manual".to_variant()), ("address-data".into(), vec![addr].to_variant()),
            ("dns-data".into(), vec![dns].to_variant()), ("dns-search".into(), vec!["~fixture.example"].to_variant()),
            ("route-metric".into(), 120i64.to_variant()),
        ]));
    }
    let route = Props::from([("dest".into(), "198.51.100.0".to_variant()), ("prefix".into(), 24u32.to_variant()),
        ("next-hop".into(), "192.0.2.1".to_variant()), ("table".into(), 101u32.to_variant()), ("mtu".into(), 1400u32.to_variant())]);
    settings.get_mut("ipv4").unwrap().insert("route-data".into(), vec![route].to_variant());
    let reply = nm.call(&format!("{ROOT}/Settings"), "org.freedesktop.NetworkManager.Settings", "AddConnection", Some((settings,).to_variant())).unwrap();
    let path = reply.child_value(0).str().unwrap().to_owned();
    let before = nm.snapshot();
    let original = &before.profiles[&path].settings;
    assert!(original["ipv4"].contains_key("routes") && original["ipv4"].contains_key("dns"));
    let assert_preserved = |saved: &Settings| {
        for family in ["ipv4", "ipv6"] {
            for key in ["dns-data", "dns-search", "route-metric"] {
                assert_eq!(saved[family][key], original[family][key], "{family}.{key}");
            }
        }
        let routes: Vec<Props> = saved["ipv4"]["route-data"].get().unwrap();
        assert_eq!(routes[0]["table"].get::<u32>(), Some(101));
        assert_eq!(routes[0]["mtu"].get::<u32>(), Some(1400));
        assert_eq!(saved["ipv6"]["address-data"], original["ipv6"]["address-data"]);
    };
    let mut ranked = original.clone();
    ranked.get_mut("connection").unwrap().insert("autoconnect-priority".into(), 20i32.to_variant());
    let first = before.profile_id(&path).unwrap();
    nm.update(&first, &ranked).unwrap();
    let next = nm.snapshot();
    let mut edited = next.profiles[&path].settings.clone();
    assert_eq!(edited["connection"]["autoconnect-priority"].get::<i32>(), Some(20));
    assert_preserved(&edited);
    assert!(nm.update(&first, &ranked).is_err());
    let old = ip::form(&edited, false);
    let mut changed = old.clone();
    changed.address = "192.0.2.61".into();
    ip::check(&old, &changed, false).unwrap();
    ip::apply(&mut edited, false, &old, &changed);
    nm.update(&next.profile_id(&path).unwrap(), &edited).unwrap();
    let end = nm.snapshot();
    assert_preserved(&end.profiles[&path].settings);
    assert_eq!(ip::form(&end.profiles[&path].settings, false).address, changed.address);
    let secrets = nm.call(&path, PROFILE, "GetSecrets", Some(("802-11-wireless-security",).to_variant())).unwrap();
    let saved: Settings = secrets.child_value(0).get().unwrap();
    assert_eq!(model::text(&saved, "802-11-wireless-security", "psk"), "test-fixture-only");
}
