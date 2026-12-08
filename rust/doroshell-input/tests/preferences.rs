// SPDX-License-Identifier: GPL-2.0-or-later
//! Saved choices and restoration receipts against in-memory devices and a temporary HOME.
use doroshell_input::fake::{mouse, Fake};
use doroshell_input::preferences::*;
use serde_json::{json, Value};
use std::path::Path;

fn store(home: &Path) -> Preferences {
    // Any executable file satisfies the "helper is installed" check.
    Preferences::new(&home.display().to_string(), &std::env::current_exe().unwrap().display().to_string()).unwrap()
}
fn set_global(store: &Preferences, backend: &mut Fake, global: bool) {
    let edit = Edit { global: Some(global), revision: store.read().unwrap().revision(), ..Default::default() };
    store.run(backend, &edit).unwrap();
}
fn profile(backend: &Fake) -> Value {
    backend.list[0].get(LIBINPUT_PROP)["values"].clone()
}
fn receipts(store: &Preferences) -> serde_json::Map<String, Value> {
    store.read().unwrap().data["receipts"].as_object().unwrap().clone()
}

#[test]
fn apply_restore_and_refusals() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let mut backend = Fake::new(vec![mouse()]);
    let desktop = dir.path().join(".config/autostart/doroshell-input.desktop");
    assert!(store.read().unwrap().raw.is_none(), "no file before inspection");
    assert!(store.first_login().unwrap(), "first login");
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".config/doroshell/input-preferences.json")).unwrap(),
        r#"{"all_mice":true,"first_login_default":true,"receipts":{},"rules":{},"startup":"installed","version":1}"#,
        "the bytes the C++ helper wrote"
    );
    assert!(!store.first_login().unwrap(), "default seeded only once");
    // Replace the fixture's native entry with the exact pre-rewrite payload.
    let legacy = format!("[Desktop Entry]\nType=Application\nName=DoroShell input preferences\nExec=\"/usr/bin/python\" \"{}/.local/share/doroshell/toolkit/input_preferences.py\" --login\nOnlyShowIn=LXQt;\n", dir.path().display());
    std::fs::write(&desktop, legacy).unwrap();
    assert!(store.first_login().unwrap(), "RC2 watcher migrated");
    assert!(!std::fs::read_to_string(&desktop).unwrap().contains("/usr/bin/python"), "native watcher selected");
    store.run(&mut backend, &Edit::default()).unwrap();
    assert!(backend.writes == 1 && profile(&backend) == json!([0, 1, 0]), "flat applied");
    let saved = receipts(&store);
    assert!(saved.len() == 1 && saved.values().next().unwrap()["before"]["values"] == json!([0, 0, 1]), "custom saved");
    assert!(!backend.list[0].marker().is_empty(), "instance marked");
    store.run(&mut backend, &Edit::default()).unwrap();
    assert_eq!(backend.writes, 1, "idempotent");
    backend.list[0].props.insert(AVAILABLE_PROP.into(), value(19, 8, json!([1, 1, 0])));
    set_global(&store, &mut backend, false);
    assert!(backend.writes == 1 && !receipts(&store).is_empty(), "withdrawn profile retained");
    backend.list[0].props.insert(AVAILABLE_PROP.into(), value(19, 8, json!([1, 1, 1])));
    store.run(&mut backend, &Edit::default()).unwrap();
    assert!(backend.writes == 2 && !Preferences::needed(&store.read().unwrap().data), "baseline restored");
    assert!(!desktop.exists(), "autostart removed");
    set_global(&store, &mut backend, true);
    backend.list[0].props.remove(MARKER_PROP);
    set_global(&store, &mut backend, false);
    assert_eq!(backend.writes, 3, "replacement not overwritten");
    let archive = dir.path().join(".local/state/doroshell/input-restoration");
    assert_eq!(std::fs::read_dir(archive).unwrap().count(), 1, "receipt archived");
    backend.list[0] = mouse();
    backend.replace_on_mark = true;
    set_global(&store, &mut backend, true);
    assert_eq!(backend.writes, 3, "replacement baseline captured after mark");
    set_global(&store, &mut backend, false);
    assert_eq!(backend.writes, 3, "replacement baseline restored without write");
    let stale = Edit { global: Some(true), revision: digest(b"old"), ..Default::default() };
    assert!(store.run(&mut backend, &stale).is_err(), "stale revision refused");

    let duplicate = mouse();
    backend.list = vec![duplicate.clone(), duplicate];
    set_global(&store, &mut backend, true);
    assert_eq!(backend.writes, 3, "duplicate refused");
    let mut pad = mouse();
    pad.key = "b".repeat(64);
    pad.kind = "touchpad".into();
    pad.usable_mouse = false;
    backend.list = vec![pad.clone()];
    let edit = Edit { key: pad.key.clone(), rule: json!({"name": "pad", "action": "touchpad", "enabled": true}), revision: store.read().unwrap().revision(), ..Default::default() };
    let (messages, incomplete) = store.run(&mut backend, &edit).unwrap();
    assert!(backend.writes == 3 && incomplete, "touchpad alone remains enabled");
    assert!(messages.contains(&"Mouse: another enabled identified mouse is required.".to_string()), "{messages:?}");
}

/// Only the installer's first-login choices belong to removal. A personally selected global
/// setting must remain untouched.
#[test]
fn first_login_default_is_removed_only_while_untouched() {
    let home = tempfile::tempdir().unwrap();
    let automatic = store(home.path());
    let mut backend = Fake::new(vec![mouse()]);
    assert!(automatic.first_login().unwrap(), "seed undo fixture");
    automatic.run(&mut backend, &Edit::default()).unwrap();
    let saved_default = automatic.read().unwrap().raw;
    backend.session = "e".repeat(32);
    assert!(automatic.remove_first_login(|| Ok(&mut backend)).is_err());
    assert!(automatic.read().unwrap().raw == saved_default && backend.writes == 1, "wrong X session changed defaults");
    backend.session = "c".repeat(32);
    backend.list[0].props.insert(AVAILABLE_PROP.into(), value(19, 8, json!([1, 1, 0])));
    assert!(automatic.remove_first_login(|| Ok(&mut backend)).is_err());
    assert!(!receipts(&automatic).is_empty(), "withdrawn restore target lost its receipt");
    backend.list[0].props.insert(AVAILABLE_PROP.into(), value(19, 8, json!([1, 1, 1])));
    automatic.remove_first_login(|| Ok(&mut backend)).unwrap();
    assert!(automatic.read().unwrap().raw.is_none() && backend.writes == 2 && profile(&backend) == json!([0, 0, 1]), "exact custom baseline restored");
    assert!(!home.path().join(".config/autostart/doroshell-input.desktop").exists());
    assert!(automatic.first_login().unwrap(), "reseed in fresh fixture");
    set_global(&automatic, &mut backend, true);
    let before = automatic.read().unwrap().raw;
    assert!(automatic.remove_first_login(|| Ok(&mut backend)).is_err());
    assert!(automatic.read().unwrap().raw == before, "personal rule overwritten during removal");
}

/// A choice made in the preferences window is read from disk and reapplied by the session helper
/// in the next session: new X server, the mouse back on its driver default.
#[test]
fn saved_choice_is_reapplied_in_a_new_session() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join(".config/doroshell/input-preferences.json");
    let mut first = Fake::new(vec![mouse()]);
    {
        let window = store(home.path());
        let choice = json!({"name": "Mouse", "action": "acceleration", "enabled": true});
        let edit = Edit { key: mouse().key, rule: choice, revision: window.read().unwrap().revision(), ..Default::default() };
        assert_eq!(window.run(&mut first, &edit).unwrap().0, ["Mouse: applied and read back."]);
    }
    assert_eq!(profile(&first), json!([0, 1, 0]));
    let exec = format!("Exec=\"{}\" --login\n", std::env::current_exe().unwrap().display());
    assert!(std::fs::read_to_string(home.path().join(".config/autostart/doroshell-input.desktop")).unwrap().contains(&exec), "the session starts the helper");

    // Next login: a separate helper process state, another X server token, an unmarked device.
    let mut second = Fake::new(vec![mouse()]);
    second.session = "d".repeat(32);
    let helper = store(home.path());
    let (messages, incomplete) = helper.run(&mut second, &Edit::default()).unwrap();
    assert_eq!(messages, ["Mouse: previous-session restoration evidence archived.", "Mouse: applied and read back."]);
    assert!(!incomplete && second.writes == 1 && profile(&second) == json!([0, 1, 0]), "flat profile reapplied");
    let data: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(data["rules"][mouse().key], json!({"name": "Mouse", "action": "acceleration", "enabled": true}));
    assert_eq!(data["receipts"][mouse().key]["token"], "d".repeat(32));
    assert_eq!(data["receipts"][mouse().key]["before"]["values"], json!([0, 0, 1]), "this session's own baseline");

    // The same holds for the global switch and a mouse first seen in the later session.
    set_global(&helper, &mut second, true);
    let mut newcomer = mouse();
    newcomer.key = "f".repeat(64);
    newcomer.name = "Later".into();
    newcomer.id = 13;
    let mut third = Fake::new(vec![newcomer]);
    third.session = "9".repeat(32);
    store(home.path()).run(&mut third, &Edit::default()).unwrap();
    assert_eq!(profile(&third), json!([0, 1, 0]), "hotplugged mouse covered by the saved global switch");
}

#[test]
fn capabilities_identity_and_file_safety() {
    let mut malformed = mouse();
    malformed.props.insert(LIBINPUT_PROP.into(), value(19, 8, json!([1, 1, 0])));
    assert!(capability(&malformed).is_none(), "malformed libinput state refused");
    let mut no_flat = mouse();
    no_flat.props.insert(AVAILABLE_PROP.into(), value(19, 8, json!([1, 0, 1])));
    assert!(capability(&no_flat).is_none(), "a mouse without a flat profile is unsupported");
    let mut evdev = mouse();
    evdev.driver = "evdev".into();
    evdev.props.insert(EVDEV_PROP.into(), value(19, 32, json!([0])));
    assert_eq!(capability(&evdev).unwrap().values, json!([4294967295u32]), "evdev -1");
    assert_eq!(identity(&["Mouse", "SSé", "port", "1", "2"]), digest(b"[\"Mouse\", \"SS\\u00e9\", \"port\", \"1\", \"2\"]"), "RC2 identity digest");
    assert_eq!(digest(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    assert_eq!(encode(&json!({"b": [1, 4294967295u32, true, null], "a": "é\"\n\u{1}"})), "{\"a\":\"é\\\"\\n\\u0001\",\"b\":[1,4294967295,true,null]}");

    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let config = dir.path().join(".config/doroshell");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("input-preferences.json"), r#"{"version":2,"rules":{},"receipts":{}}"#).unwrap();
    assert_eq!(store.read().err().unwrap().to_string(), "Unsupported input preferences; existing file preserved.");
    std::fs::remove_file(config.join("input-preferences.json")).unwrap();
    std::fs::write(dir.path().join("elsewhere.json"), "{}").unwrap();
    std::os::unix::fs::symlink(dir.path().join("elsewhere.json"), config.join("input-preferences.json")).unwrap();
    assert_eq!(store.read().err().unwrap().to_string(), "Refusing symlinked preference path.");
    assert!(store.first_login().is_err() && std::fs::read_to_string(dir.path().join("elsewhere.json")).unwrap() == "{}", "symlink target untouched");

    // The lock that keeps the window, the helper and helper removal from interleaving.
    let lock = dir.path().join("lock").display().to_string();
    let held = Lock::new(&lock, false).unwrap();
    assert!(matches!(Lock::new(&lock, false), Err(Error::Busy)));
    drop(held);
    assert!(Lock::new(&lock, false).is_ok());
}
