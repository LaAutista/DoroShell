// SPDX-License-Identifier: GPL-2.0-or-later
//! doroshell-input-preferences: the session helper (--login, --first-login) and the command-line
//! interface the settings dialogs use to read and change the saved choices.
use doroshell_input::preferences::*;
use doroshell_input::xinput::XInput;
use serde_json::{json, Value};

fn x11_session() -> bool {
    std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("x11") && std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty())
}

fn run(args: &[&str]) -> Result<()> {
    let home = std::env::var("HOME").unwrap_or_default();
    let helper = std::env::current_exe()?.display().to_string();
    let store = Preferences::new(&home, &helper)?;
    match args {
        ["--remove-first-login"] | ["--remove-first-login", "--offline"] => {
            return store.remove_first_login(|| {
                if args.contains(&"--offline") || !x11_session() {
                    return fail("Device receipts need the original X11 session for restoration.");
                }
                XInput::new()
            });
        }
        ["--global-status"] => {
            let saved = store.read()?;
            println!("{}", encode(&json!({"enabled": saved.data["all_mice"] == true, "revision": saved.revision()})));
            return Ok(());
        }
        ["--first-login"] => {
            if !x11_session() || !store.first_login()? {
                return Ok(());
            }
        }
        ["--login"] => {}
        ["--list"] => {
            let rows: Vec<Value> = XInput::new()?
                .devices()?
                .iter()
                .map(|d| {
                    let mut row = json!({"name": d.name, "id": d.id, "key": d.key, "kind": d.kind, "driver": d.driver, "node": d.node});
                    if let Some(cap) = capability(d) {
                        row["action"] = json!(cap.action);
                        row["observed"] = d.get(&cap.property);
                        row["target"] = cap.values;
                    }
                    row
                })
                .collect();
            println!("{}", encode(&Value::Array(rows)));
            return Ok(());
        }
        _ => {
            let saved = store.read()?;
            let mut edit = Edit::default();
            let mut device = None;
            match args {
                ["--global-set", state @ ("on" | "off"), _] => edit.global = Some(*state == "on"),
                ["--stop", _] => edit.stop = true,
                ["--device-set", key, state @ ("on" | "off"), _] => device = Some((*key, *state == "on")),
                _ => return fail("Use --global-status, --global-set on|off REVISION, --list, --device-set KEY on|off REVISION, --stop REVISION, --first-login or --login."),
            }
            edit.revision = args[args.len() - 1].to_string();
            if saved.revision() != edit.revision {
                return fail("Preferences changed elsewhere; refresh before saving.");
            }
            let mut xi = XInput::new()?;
            if let Some((key, enabled)) = device {
                let devices = xi.devices()?;
                let mut matches = devices.iter().filter(|d| d.key == key);
                let (Some(found), None) = (matches.next(), matches.next()) else { return fail("The selected device is absent, ambiguous or unsupported.") };
                let Some(cap) = capability(found) else { return fail("The selected device is absent, ambiguous or unsupported.") };
                edit.key = found.key.clone();
                edit.rule = json!({"name": found.name, "action": cap.action, "enabled": enabled});
            }
            let (messages, incomplete) = store.run(&mut xi, &edit)?;
            if Preferences::needed(&store.read()?.data) {
                store.start_watcher()?;
            }
            if incomplete {
                println!("Preference saved.");
            }
            println!("{}", messages.join("\n"));
            return Ok(());
        }
    }
    XInput::new()?.watch(&store)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = run(&args.iter().map(String::as_str).collect::<Vec<_>>()) {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
