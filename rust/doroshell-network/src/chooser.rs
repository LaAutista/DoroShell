// SPDX-License-Identifier: GPL-2.0-or-later
//! The chooser window's behaviour: what each row shows and what each action asks of NetworkManager.
use crate::model::{self, Settings, Snapshot, Target};
use crate::nm::Nm;
use crate::{MenuEntry, Network, WifiRow, WireRow};
use gio::glib::prelude::*;
use gio::prelude::*;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

enum Activation {
    /// A saved profile path, or "/" to let NetworkManager choose one for the device.
    Saved(String),
    New(Settings),
}

enum MenuAction {
    Default { t: Target, original: Option<String>, active: bool },
    Profile { t: Target, path: String, version: u64, forget: bool },
}

/// What the open prompt will do when accepted.
enum Pending {
    Join { t: Target, settings: Settings, key: String },
    Change { t: Target, path: String, version: u64, settings: Settings, key: String },
    Forget { t: Target, path: String, version: u64, active: Option<String>, was_active: bool },
    Hotspot { t: Target },
    Hidden,
}

enum Extra {
    Hotspot(Target),
    Disconnect(Target, String),
}

#[derive(Default)]
struct State {
    snap: Snapshot,
    wifi: Vec<Target>,
    // Each Ethernet row with the active connection its button was drawn for.
    wires: Vec<(Target, Option<String>)>,
    extras: Vec<Extra>,
    // Device path -> active connection path of an activation this window started.
    connecting: HashMap<String, String>,
    wifi_activations: HashSet<String>,
    menu: Vec<MenuAction>,
    pending: Option<Pending>,
}

pub struct Chooser {
    ui: slint::Weak<Network>,
    nm: Nm,
    state: RefCell<State>,
}

const HIDDEN_KEYS: [&str; 3] = ["open", "wpa-psk", "sae"];

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

fn present(s: &State, t: &Target) -> bool {
    let Some(device) = s.snap.device(&t.device) else { return false };
    if !device.managed || s.connecting.contains_key(&t.device) {
        return false;
    }
    t.ap.is_none() || (s.snap.wireless && s.snap.hardware && s.snap.ap(t).is_some())
}

fn stale(ui: &Network) {
    ui.set_feedback("The network changed. Open its menu again.".into());
}

fn profile_id(s: &State, path: &str) -> String {
    s.snap.profiles.get(path).map(|p| model::text(&p.settings, "connection", "id")).unwrap_or_default()
}
fn profile_uuid(s: &State, path: &str) -> String {
    s.snap.profiles.get(path).map(|p| model::text(&p.settings, "connection", "uuid")).unwrap_or_default()
}
/// The profile's name, with its UUID when another saved profile of the row has the same name.
fn profile_label(s: &State, saved: &[&str], path: &str) -> String {
    let name = profile_id(s, path);
    if saved.iter().filter(|other| profile_id(s, other) == name).count() > 1 {
        format!("{name} · {}", profile_uuid(s, path))
    } else {
        name
    }
}

/// The profile is still the one the user was shown: same object, same contents.
fn current(s: &State, t: &Target, path: &str, version: u64) -> bool {
    present(s, t) && s.snap.saved(t).contains(&path) && s.snap.profiles.get(path).is_some_and(|p| p.version == version)
}

fn set_psk(settings: &mut Settings, secret: &str) {
    settings.entry("802-11-wireless-security".into()).or_default().insert("psk".into(), secret.to_variant());
}

/// A 16-character hotspot password from the kernel's random source.
fn random_password() -> String {
    use std::io::Read;
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut bytes = [0u8; 16];
    match std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut bytes)) {
        Ok(()) => bytes.iter().map(|b| ALPHABET[(b & 63) as usize] as char).collect(),
        Err(_) => String::new(), // the user types one; the Start button stays off until it is valid
    }
}

impl Chooser {
    pub fn new(ui: &Network, nm: Nm) -> Rc<Self> {
        let chooser = Rc::new(Chooser { ui: ui.as_weak(), nm, state: RefCell::default() });
        macro_rules! on {
            ($setter:ident, |$this:ident $(, $arg:ident)*| $body:expr) => {{
                let $this = chooser.clone();
                ui.$setter(move |$($arg),*| $body);
            }};
        }
        on!(on_refresh, |c| c.refresh());
        on!(on_select_wifi, |c| c.selected());
        on!(on_activate_wifi, |c, index| c.act(|c, s, ui| {
            if let Some(t) = s.wifi.get(index as usize).cloned() {
                c.default_action(s, ui, &t);
            }
        }));
        on!(on_activate_wire, |c, index| c.act(|c, s, ui| {
            if let Some((t, _)) = s.wires.get(index as usize).cloned() {
                c.default_action(s, ui, &t);
            }
        }));
        on!(on_wire_action, |c, index| c.act(|c, s, ui| {
            let Some((t, drawn)) = s.wires.get(index as usize).cloned() else { return };
            if s.snap.active(&t) != drawn.as_deref() {
                stale(ui);
            } else {
                c.default_action(s, ui, &t);
            }
        }));
        on!(on_menu_wifi, |c, index, x, y| c.act(|_, s, ui| {
            if let Some(t) = s.wifi.get(index as usize).cloned() {
                Self::menu(s, ui, t, x, y);
            }
        }));
        on!(on_menu_wire, |c, index, x, y| c.act(|_, s, ui| {
            if let Some((t, _)) = s.wires.get(index as usize).cloned() {
                Self::menu(s, ui, t, x, y);
            }
        }));
        on!(on_menu_pick, |c, index| c.act(|c, s, ui| {
            ui.set_menu_open(false);
            if (index as usize) < s.menu.len() {
                match s.menu.swap_remove(index as usize) {
                    MenuAction::Default { t, original, active } => {
                        if !present(s, &t) || s.snap.active(&t) != original.as_deref() || s.snap.selected(&t) != active {
                            stale(ui);
                        } else {
                            c.default_action(s, ui, &t);
                        }
                    }
                    MenuAction::Profile { t, path, version, forget } => c.profile_action(s, ui, t, path, version, forget),
                }
            }
        }));
        on!(on_toggle_radio, |c, on| c.act(|c, _, ui| c.report(ui, c.nm.set_wireless(on))));
        on!(on_rescan, |c| c.act(|c, s, ui| {
            for device in s.snap.devices.iter().filter(|d| d.wifi && d.managed) {
                c.report(ui, c.nm.scan(&device.path));
            }
        }));
        on!(on_join, |c| c.act(|c, s, ui| {
            if let Some(t) = s.wifi.get(ui.get_current_wifi() as usize).cloned() {
                c.default_action(s, ui, &t);
            }
        }));
        on!(on_change, |c| c.act(|c, s, ui| {
            let Some(t) = s.wifi.get(ui.get_current_wifi() as usize).cloned() else { return };
            let newest = s.snap.newest(&s.snap.saved(&t)).map(String::from);
            if let Some(path) = newest {
                let version = s.snap.profiles[&path].version;
                c.profile_action(s, ui, t, path, version, false);
            }
        }));
        on!(on_extra, |c, index| c.act(|c, s, ui| match s.extras.get(index as usize) {
            Some(Extra::Hotspot(t)) => {
                s.pending = Some(Pending::Hotspot { t: t.clone() });
                Self::prompt(
                    ui,
                    "hotspot",
                    "Create a Wi-Fi hotspot",
                    "",
                    "Starting a hotspot replaces the Wi-Fi connection on this adapter.",
                    "Use a name of up to 32 bytes and a password of 8 to 63 printable ASCII characters.",
                    "Start hotspot",
                );
                ui.set_dialog_name("My hotspot".into());
                ui.set_dialog_secret(random_password().into());
                ui.set_dialog_ok_enabled(model::valid_hotspot(&ui.get_dialog_name(), &ui.get_dialog_secret()));
            }
            Some(Extra::Disconnect(t, active)) => {
                if present(s, t) && s.snap.active(t) == Some(active.as_str()) {
                    c.disconnect(ui, active);
                } else {
                    stale(ui);
                }
            }
            None => {}
        }));
        on!(on_hidden, |c| {
            c.state.borrow_mut().pending = Some(Pending::Hidden);
            if let Some(ui) = c.ui.upgrade() {
                Self::prompt(&ui, "hidden", "Connect to a hidden Wi-Fi network", "", "Enter the network's name and security.", "", "Connect");
                ui.set_dialog_security(1);
            }
        });
        on!(on_advanced, |c| {
            if let Some(ui) = c.ui.upgrade() {
                Self::edit_advanced(&ui, None);
            }
        });
        on!(on_dialog_edited, |c| c.dialog_edited());
        on!(on_dialog_accept, |c| c.dialog_accept());
        on!(on_dialog_cancel, |c| drop(c.dialog_close()));
        chooser.refresh();
        chooser
    }

    /// Runs a user action against fresh NetworkManager state, then redraws from what it left.
    fn act(&self, action: impl FnOnce(&Self, &mut State, &Network)) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut s = self.state.borrow_mut();
        s.snap = self.nm.snapshot();
        action(self, &mut s, &ui);
        s.snap = self.nm.snapshot();
        self.render(&mut s, &ui);
    }

    pub fn refresh(&self) {
        self.act(|_, _, _| {});
    }

    fn report(&self, ui: &Network, result: Result<(), String>) {
        if let Err(message) = result {
            ui.set_feedback(message.into());
        }
    }

    fn selected(&self) {
        if let Some(ui) = self.ui.upgrade() {
            Self::show_selection(&self.state.borrow(), &ui);
        }
    }

    fn show_selection(s: &State, ui: &Network) {
        let t = s.wifi.get(ui.get_current_wifi() as usize);
        let usable = t.is_some_and(|t| present(s, t));
        ui.set_join_enabled(usable);
        ui.set_join_text(if t.is_some_and(|t| s.snap.selected(t)) { "Disconnect" } else { "Connect" }.into());
        ui.set_change_visible(t.is_some_and(|t| {
            s.snap.ap(t).is_some_and(|ap| model::personal(ap.security())) && !s.snap.saved(t).is_empty()
        }));
        ui.set_change_enabled(usable);
    }

    /// Reports how the activations this window started ended.
    fn check_activations(s: &mut State, ui: &Network) {
        let State { connecting, wifi_activations, snap, .. } = s;
        connecting.retain(|device, active| {
            match snap.actives.get(active).map(|a| a.state) {
                Some(model::ACTIVE_ACTIVATED) => ui.set_feedback("".into()),
                // NetworkManager removes a failed activation's object soon after deactivating it.
                Some(model::ACTIVE_DEACTIVATED) | None => ui.set_feedback(
                    if wifi_activations.contains(device) {
                        "Could not connect. Check the Wi-Fi password, then use Change password if it is saved. Rescan if the network disappeared."
                    } else {
                        "Could not connect. Check the Ethernet cable and try again."
                    }
                    .into(),
                ),
                Some(_) => return true,
            }
            wifi_activations.remove(device);
            false
        });
    }

    fn render(&self, s: &mut State, ui: &Network) {
        Self::check_activations(s, ui);
        let previous = s.wifi.get(ui.get_current_wifi() as usize).cloned();
        let wire = s.wires.get(ui.get_current_wire() as usize).map(|(t, _)| t.clone());
        let (mut wifi, mut wires, mut extras) = (Vec::new(), Vec::new(), Vec::new());
        let (mut wifi_rows, mut wire_rows, mut extra_rows) = (Vec::new(), Vec::new(), Vec::<SharedString>::new());
        let snap = &s.snap;
        let wifi_count = snap.devices.iter().filter(|d| d.wifi).count();
        let wire_count = snap.devices.len() - wifi_count;
        let mut available = false;
        for d in &snap.devices {
            let dev = Target { device: d.path.clone(), ap: None };
            let active = d.active.as_ref().map(|path| snap.actives.get(path).map(|a| a.id.clone()).unwrap_or_default());
            if !d.wifi {
                let mut state = snap.state_label(d).to_string();
                if let Some(id) = active.as_ref().filter(|id| !id.is_empty()) {
                    state = format!("{state} · {id}");
                }
                wire_rows.push(WireRow {
                    name: if wire_count > 1 { format!("Ethernet · {}", d.iface) } else { "Ethernet".into() }.into(),
                    state: state.into(),
                    action: match (&d.active, d.carrier && d.managed) {
                        (Some(_), _) => "Disconnect",
                        (None, true) => "Connect",
                        (None, false) => "",
                    }
                    .into(),
                    enabled: present(s, &dev),
                });
                wires.push((dev, d.active.clone()));
                continue;
            }
            if !snap.wireless || !snap.hardware || !d.managed {
                continue;
            }
            available = true;
            for ap in model::nearby(d) {
                let row = Target { device: d.path.clone(), ap: Some(ap.path.clone()) };
                let key = ap.security();
                let mut parts = vec![model::ssid_name(&ap.ssid)];
                if wifi_count > 1 {
                    parts.push(d.iface.clone());
                }
                if snap.selected(&row) {
                    parts.push(snap.state_label(d).into());
                } else if !snap.saved(&row).is_empty() {
                    parts.push("Saved".into());
                }
                parts.push(match key {
                    "open" => "Open",
                    "owe" => "Enhanced open",
                    _ => "Secured", // the lock emoji is a smudge in the software renderer's font
                }
                .into());
                wifi_rows.push(WifiRow {
                    text: parts.join("    ").into(),
                    strength: ap.strength.into(),
                    label: format!("{}, Signal {}%", parts.join(", "), ap.strength).into(),
                });
                wifi.push(row);
            }
            if model::supports_hotspot(d) {
                extra_rows.push(if wifi_count > 1 { format!("Create hotspot on {}…", d.iface) } else { "Create hotspot…".into() }.into());
                extras.push(Extra::Hotspot(dev.clone()));
            }
            if let (Some(path), Some(id), None) = (&d.active, &active, &d.active_ap) {
                extra_rows.push(format!("Disconnect {id}").into());
                extras.push(Extra::Disconnect(dev, path.clone()));
            }
        }
        let reason = if !snap.running {
            "NetworkManager is not running."
        } else if wifi_count == 0 {
            "No Wi-Fi adapter detected."
        } else if !snap.hardware {
            "Wi-Fi is blocked by hardware."
        } else if !snap.wireless {
            "Wi-Fi is off."
        } else if !available {
            "Wi-Fi adapter is unmanaged."
        } else {
            "No networks found. Turn on your phone hotspot or rescan."
        };
        ui.set_wifi_placeholder(reason.into());
        ui.set_wires_placeholder("No Ethernet adapter detected.".into());
        ui.set_radio_on(snap.wireless);
        ui.set_radio_enabled(wifi_count > 0 && snap.hardware);
        ui.set_scan_enabled(available);
        ui.set_current_wifi(previous.and_then(|t| wifi.iter().position(|row| *row == t)).map_or(-1, |i| i as i32));
        ui.set_current_wire(wire.and_then(|t| wires.iter().position(|(row, _)| *row == t)).map_or(-1, |i| i as i32));
        ui.set_wifi(model(wifi_rows));
        ui.set_wires(model(wire_rows));
        ui.set_extras(model(extra_rows));
        (s.wifi, s.wires, s.extras) = (wifi, wires, extras);
        Self::show_selection(s, ui);
    }

    fn disconnect(&self, ui: &Network, active: &str) {
        ui.set_feedback("".into());
        self.report(ui, self.nm.deactivate(active));
    }

    fn default_action(&self, s: &mut State, ui: &Network, t: &Target) {
        if !present(s, t) {
            stale(ui);
        } else if s.snap.selected(t) {
            let active = s.snap.active(t).unwrap_or_default().to_string();
            self.disconnect(ui, &active);
        } else if t.ap.is_some() {
            self.join(s, ui, t);
        } else if s.snap.carrier(t) {
            self.activate(s, ui, t, Activation::Saved("/".into()));
        }
    }

    fn menu(s: &mut State, ui: &Network, t: Target, x: f32, y: f32) {
        if !present(s, &t) {
            return stale(ui);
        }
        let active = s.snap.selected(&t);
        let mut entries = vec![MenuEntry {
            text: if active { "Disconnect" } else { "Connect" }.into(),
            enabled: active || t.ap.is_some() || s.snap.carrier(&t),
        }];
        let mut actions = vec![MenuAction::Default { t: t.clone(), original: s.snap.active(&t).map(String::from), active }];
        let saved = s.snap.saved(&t);
        let changeable = s.snap.ap(&t).is_some_and(|ap| model::personal(ap.security()));
        for (title, forget) in [("Change password…", false), ("Forget saved network…", true)] {
            if !forget && !changeable {
                continue;
            }
            for path in &saved {
                // Several saved profiles: one entry each, named (Qt showed these as a submenu).
                let text = if saved.len() > 1 { format!("{title} · {}", profile_label(s, &saved, path)) } else { title.into() };
                entries.push(MenuEntry { text: text.into(), enabled: true });
                actions.push(MenuAction::Profile { t: t.clone(), path: path.to_string(), version: s.snap.profiles[*path].version, forget });
            }
        }
        s.menu = actions;
        ui.set_menu(model(entries));
        ui.set_menu_x(x);
        ui.set_menu_y(y);
        ui.set_menu_current(0);
        ui.set_menu_open(true);
    }

    fn edit_advanced(ui: &Network, uuid: Option<&str>) {
        if let Some(uuid) = uuid {
            match std::process::Command::new("/usr/bin/nm-connection-editor").args(["--edit", uuid]).spawn() {
                // Reap the editor when it exits; the chooser does not wait for it.
                Ok(mut editor) => drop(std::thread::spawn(move || editor.wait())),
                Err(_) => ui.set_feedback("Could not open the connection editor.".into()),
            }
            return;
        }
        let entry = gio::AppInfo::all().into_iter().find(|app| app.id().is_some_and(|id| id == "nm-connection-editor.desktop"));
        match entry {
            None => ui.set_feedback("Install nm-connection-editor to manage saved networks.".into()),
            Some(entry) => {
                if let Err(error) = entry.launch(&[], gio::AppLaunchContext::NONE) {
                    ui.set_feedback(error.message().into());
                }
            }
        }
    }

    fn prompt(ui: &Network, kind: &str, title: &str, heading: &str, text: &str, hint: &str, ok: &str) {
        ui.set_dialog_title(title.into());
        ui.set_dialog_heading(heading.into());
        ui.set_dialog_text(text.into());
        ui.set_dialog_hint(hint.into());
        ui.set_dialog_ok(ok.into());
        ui.set_dialog_ok_enabled(kind == "forget");
        ui.set_dialog_name("".into());
        ui.set_dialog_secret("".into());
        ui.set_dialog_show(false);
        ui.set_dialog_security(0);
        ui.set_dialog(kind.into());
    }

    fn ask_password(ui: &Network, id: &str, changing: bool) {
        Self::prompt(
            ui,
            "password",
            "Connect to Wi-Fi",
            id,
            "Enter the Wi-Fi password from your router or phone’s hotspot settings.",
            "",
            if changing { "Save and connect" } else { "Connect" },
        );
    }

    fn dialog_edited(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (name, secret) = (ui.get_dialog_name(), ui.get_dialog_secret());
        let personal = |key: &str| !secret.is_empty() && (key == "sae" || model::psk_valid(&secret));
        ui.set_dialog_ok_enabled(match &self.state.borrow().pending {
            Some(Pending::Join { key, .. } | Pending::Change { key, .. }) => personal(key),
            Some(Pending::Hotspot { .. }) => model::valid_hotspot(&name, &secret),
            Some(Pending::Hidden) => {
                let key = HIDDEN_KEYS[ui.get_dialog_security().clamp(0, 2) as usize];
                !name.is_empty() && name.len() <= 32 && (key == "open" || personal(key))
            }
            Some(Pending::Forget { .. }) => true,
            None => false,
        });
    }

    /// Closes the prompt and wipes its fields; returns what was typed.
    fn dialog_close(&self) -> Option<(Pending, String, String, usize)> {
        let ui = self.ui.upgrade()?;
        let typed = (ui.get_dialog_name().to_string(), ui.get_dialog_secret().to_string(), ui.get_dialog_security().clamp(0, 2) as usize);
        ui.set_dialog_secret("".into());
        ui.set_dialog("".into());
        let pending = self.state.borrow_mut().pending.take()?;
        Some((pending, typed.0, typed.1, typed.2))
    }

    fn dialog_accept(&self) {
        let Some((pending, name, secret, security)) = self.dialog_close() else { return };
        self.act(|c, s, ui| match pending {
            Pending::Join { t, mut settings, key } => {
                set_psk(&mut settings, &secret);
                if !present(s, &t) || s.snap.ap(&t).map(|ap| ap.security()) != Some(key.as_str()) {
                    stale(ui);
                } else {
                    c.activate(s, ui, &t, Activation::New(settings));
                }
            }
            Pending::Change { t, path, version, mut settings, .. } => {
                if !current(s, &t, &path, version) {
                    return stale(ui);
                }
                set_psk(&mut settings, &secret);
                if let Err(message) = c.nm.update(&path, &settings, version) {
                    return ui.set_feedback(message.into());
                }
                s.snap = c.nm.snapshot();
                if !present(s, &t) || !s.snap.saved(&t).contains(&path.as_str()) {
                    stale(ui);
                } else {
                    c.activate(s, ui, &t, Activation::Saved(path));
                }
            }
            Pending::Forget { t, path, version, active, was_active } => {
                let in_use = s.snap.active(&t).and_then(|a| s.snap.actives.get(a)).is_some_and(|a| a.connection == path);
                if !current(s, &t, &path, version) || in_use != was_active || (was_active && s.snap.active(&t) != active.as_deref()) {
                    stale(ui);
                } else {
                    c.report(ui, c.nm.delete(&path));
                }
            }
            Pending::Hotspot { t } => {
                let capable = s.snap.device(&t.device).is_some_and(model::supports_hotspot);
                if !present(s, &t) || !s.snap.wireless || !s.snap.hardware || !capable {
                    return stale(ui);
                }
                match model::wifi_profile(name.as_bytes(), "wpa-psk", true) {
                    None => ui.set_feedback("Could not create a personal hotspot profile.".into()),
                    Some(mut settings) => {
                        set_psk(&mut settings, &secret);
                        c.activate(s, ui, &t, Activation::New(settings));
                    }
                }
            }
            Pending::Hidden => {
                let device = s.snap.devices.iter().find(|d| d.wifi && d.managed).map(|d| d.path.clone());
                let Some(t) = device.map(|device| Target { device, ap: None }).filter(|t| present(s, t) && s.snap.wireless && s.snap.hardware)
                else {
                    return stale(ui);
                };
                let key = HIDDEN_KEYS[security];
                match model::wifi_profile(name.as_bytes(), key, false) {
                    None => ui.set_feedback("Could not create a personal Wi-Fi profile.".into()),
                    Some(mut settings) => {
                        settings.entry("802-11-wireless".into()).or_default().insert("hidden".into(), true.to_variant());
                        if key != "open" {
                            set_psk(&mut settings, &secret);
                        }
                        c.activate(s, ui, &t, Activation::New(settings));
                    }
                }
            }
        });
    }

    fn profile_action(&self, s: &mut State, ui: &Network, t: Target, path: String, version: u64, forget: bool) {
        if !current(s, &t, &path, version) {
            return stale(ui);
        }
        if forget {
            let active = s.snap.active(&t).map(String::from);
            let was_active = active.as_ref().and_then(|a| s.snap.actives.get(a)).is_some_and(|a| a.connection == path);
            let mut text = format!("Remove the saved connection “{}” from NetworkManager?", profile_label(s, &s.snap.saved(&t), &path));
            if was_active {
                text += " This connection is currently active.";
            }
            s.pending = Some(Pending::Forget { t, path, version, active, was_active });
            return Self::prompt(ui, "forget", "Forget saved network?", "", &text, "", "Forget");
        }
        let profile = &s.snap.profiles[&path];
        if !model::editable_secret(profile) {
            return Self::edit_advanced(ui, Some(&profile_uuid(s, &path)));
        }
        let settings = profile.settings.clone();
        let key = model::text(&settings, "802-11-wireless-security", "key-mgmt");
        if model::personal(&key) {
            Self::ask_password(ui, &profile_id(s, &path), true);
            s.pending = Some(Pending::Change { t, path, version, settings, key });
        }
    }

    fn join(&self, s: &mut State, ui: &Network, t: &Target) {
        if let Some(path) = s.snap.newest(&s.snap.saved(t)).map(String::from) {
            return self.activate(s, ui, t, Activation::Saved(path));
        }
        let Some(ap) = s.snap.ap(t) else { return stale(ui) };
        let key = ap.security();
        if key == "unsupported" {
            return ui.set_feedback("Unsupported wireless security. Open advanced settings for more options.".into());
        }
        let Some(settings) = model::wifi_profile(&ap.ssid, key, false) else {
            return ui.set_feedback("Could not create a personal Wi-Fi profile.".into());
        };
        if model::personal(key) {
            Self::ask_password(ui, &model::ssid_name(&ap.ssid), false);
            s.pending = Some(Pending::Join { t: t.clone(), settings, key: key.into() });
        } else if key != "open" && key != "owe" {
            // Enterprise and WEP need certificates or key formats this window does not ask for.
            ui.set_feedback("This network uses enterprise or legacy security. Add it in the connection editor.".into());
            Self::edit_advanced(ui, None);
        } else {
            self.activate(s, ui, t, Activation::New(settings));
        }
    }

    fn activate(&self, s: &mut State, ui: &Network, t: &Target, what: Activation) {
        if !present(s, t) {
            return stale(ui);
        }
        let result = match &what {
            Activation::Saved(path) => self.nm.activate(path, t),
            Activation::New(settings) => self.nm.add_and_activate(settings, t),
        };
        match result {
            Err(message) => ui.set_feedback(message.into()),
            Ok(active) => {
                if s.snap.device(&t.device).is_some_and(|d| d.wifi) {
                    s.wifi_activations.insert(t.device.clone());
                }
                s.connecting.insert(t.device.clone(), active);
                ui.set_feedback("Connecting…".into());
            }
        }
    }
}
