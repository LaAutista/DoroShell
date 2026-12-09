// SPDX-License-Identifier: GPL-2.0-or-later
//! Network and Sharing Center: the overview, adapter settings, saved Wi-Fi networks, and the
//! adapter and protocol dialogs. NetworkManager does the work and asks for authorization itself.
use crate::ip::{self, Form};
use crate::model::{self, Device, Group, ProfileId, Settings, Snapshot, Target};
use crate::nm::Nm;
use crate::{
    ActiveRow, AdapterProperties, AdapterRow, AdapterStatus, IpAdvanced, IpProperties, ItemRow, Notice, Pair, Quad, SavedRow, SharingCenter,
    Theme, WifiAdd,
};
use gio::glib::prelude::*;
use slint::{CloseRequestResponse, ComponentHandle, ModelRc, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

thread_local! {
    /// Set while a dialog window is created, so that the window manager is told it is a dialog.
    pub static DIALOG: Cell<bool> = const { Cell::new(false) };
}

macro_rules! dialog {
    ($kind:ty) => {{
        DIALOG.set(true);
        let window = <$kind>::new().unwrap();
        DIALOG.set(false);
        crate::style(window.global::<Theme>());
        window
    }};
}

/// Brings a window to the front (a no-op without winit, as in the tests).
fn raise(window: &slint::Window) {
    use slint::winit_030::WinitWindowAccessor;
    window.with_winit_window(|w| {
        w.set_minimized(false);
        w.focus_window();
    });
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

/// An address as the field shows it: four parts for IPv4, all of it in the first for IPv6.
fn quad(text: &str, v6: bool) -> Quad {
    if v6 {
        return Quad { a: text.into(), ..Quad::default() };
    }
    let mut parts = text.splitn(4, '.').map(slint::SharedString::from);
    Quad { a: parts.next().unwrap_or_default(), b: parts.next().unwrap_or_default(), c: parts.next().unwrap_or_default(), d: parts.next().unwrap_or_default() }
}

fn adapter_name(snap: &Snapshot, d: &Device) -> String {
    let kind = if d.wifi { "Wi-Fi" } else { "Ethernet" };
    if snap.devices.iter().filter(|other| other.wifi == d.wifi).count() > 1 {
        format!("{kind} · {}", d.iface)
    } else {
        kind.into()
    }
}

fn hardware(d: &Device) -> String {
    if d.driver.is_empty() {
        d.iface.clone()
    } else {
        format!("{} ({})", d.driver, d.iface)
    }
}

fn disabled(snap: &Snapshot, d: &Device) -> bool {
    (d.wifi && (!snap.wireless || !snap.hardware)) || (!d.autoconnect && d.active.is_none())
}

/// The active connection's name, once it is connected.
fn connected(snap: &Snapshot, d: &Device) -> Option<String> {
    let active = snap.actives.get(d.active.as_deref()?)?;
    (active.state == model::ACTIVE_ACTIVATED).then(|| active.id.clone())
}

fn adapter_state(snap: &Snapshot, d: &Device) -> String {
    if d.wifi && !snap.hardware {
        return "Turned off by a hardware switch".into();
    }
    if disabled(snap, d) {
        return "Disabled".into();
    }
    connected(snap, d).unwrap_or_else(|| match snap.state_label(d) {
        "Disconnected" => "Not connected".into(),
        other => other.into(),
    })
}

fn adapter_iface<'a>(snap: &'a Snapshot, device: &'a str) -> &'a str {
    snap.device(device).map_or(device, |d| d.iface.as_str())
}

fn activation(snap: &Snapshot, device: &str, active: &str) -> Result<bool, String> {
    match snap.actives.get(active).map(|a| a.state) {
        Some(model::ACTIVE_ACTIVATED) if snap.device(device).and_then(|d| d.active.as_deref()) == Some(active) => Ok(true),
        Some(0 | model::ACTIVE_ACTIVATING) => Ok(false),
        _ => Err(format!("{} did not establish this connection.", adapter_iface(snap, device))),
    }
}

fn access(state: u32) -> &'static str {
    match state {
        4 => "Internet",
        3 => "No Internet access",
        2 => "Sign-in required",
        1 => "No network access",
        _ => "Not checked",
    }
}

fn speed(kbits: u32) -> String {
    if kbits >= 1_000_000 {
        format!("{:.1} Gbps", kbits as f64 / 1e6)
    } else {
        format!("{:.1} Mbps", kbits as f64 / 1e3)
    }
}

fn setting<T: gio::glib::variant::FromVariant>(settings: &Settings, group: &str, key: &str) -> Option<T> {
    settings.get(group)?.get(key)?.get()
}

fn security_name(settings: &Settings) -> &'static str {
    if !settings.contains_key("802-11-wireless-security") {
        return "Open";
    }
    match model::text(settings, "802-11-wireless-security", "key-mgmt").as_str() {
        "none" => "WEP",
        "ieee8021x" => "Dynamic WEP (802.1X)",
        "wpa-psk" => "WPA2-Personal",
        "sae" => "WPA3-Personal",
        "wpa-eap" => "WPA2-Enterprise",
        "wpa-eap-suite-b-192" => "WPA3-Enterprise",
        "owe" => "Enhanced Open",
        _ => "Other",
    }
}

fn priority(settings: &Settings) -> i32 {
    setting(settings, "connection", "autoconnect-priority").unwrap_or(0)
}
fn autoconnect(settings: &Settings) -> bool {
    setting(settings, "connection", "autoconnect").unwrap_or(true)
}

/// What a connectivity check found, as a heading and a sentence.
fn verdict(result: &Result<u32, String>) -> (&'static str, String) {
    match result {
        Ok(4) => ("Internet access is working", "This computer can reach the Internet.".into()),
        Ok(3) => (
            "No Internet access",
            "The network answers, but the Internet cannot be reached. Check the router or modem, or the settings you entered.".into(),
        ),
        Ok(2) => ("Sign-in required", "This network wants you to sign in on a web page before it gives Internet access.".into()),
        Ok(1) => ("No network access", "This computer is not connected to a network.".into()),
        Ok(_) => ("Connectivity was not checked", "NetworkManager's connectivity check is turned off, so the Internet connection could not be tested.".into()),
        Err(message) => ("The check could not run", message.clone()),
    }
}

/// The adapter dialog and the copy of the profile it edits.
struct Props {
    window: AdapterProperties,
    id: ProfileId,
    original: Settings,
    working: Settings,
    // A disabled family may have been absent, or used a non-default method.
    toggled: HashMap<&'static str, Option<Group>>,
    validate: bool,
}

/// The IPv4 or IPv6 dialog, with what it opened with and the Advanced dialog's values.
struct Ip {
    window: IpProperties,
    v6: bool,
    before: Form,
    extra_dns: Vec<String>,
    search: Vec<String>,
    metric: i64,
}

type Connections = Vec<(String, String)>; // (device path, active connection path)

struct CheckResult {
    owner: String,
    targets: Connections,
    outcome: Result<u32, String>,
}

enum Ask {
    Forget(ProfileId),
}

#[derive(Default)]
struct State {
    snap: Snapshot,
    // Device per active-network row, device per adapter row, profile per saved-network row.
    actives: Vec<String>,
    adapters: Vec<String>,
    saved: Vec<ProfileId>,
    status: Option<(AdapterStatus, String)>,
    props: Option<Props>,
    ip: Option<Ip>,
    advanced: Option<IpAdvanced>,
    add: Option<WifiAdd>,
    notice: Option<(Notice, Option<Ask>)>,
    // An activation with new settings that the connectivity check waits for.
    validating: Option<Connections>,
    hidden: Option<(String, String, String)>, // network name, device and active connection
}

pub struct Center {
    me: Weak<Center>,
    nm: Nm,
    ui: SharingCenter,
    chooser: Box<dyn Fn()>,
    state: RefCell<State>,
    // A connectivity result from the checking thread, picked up by the next refresh.
    checked: Arc<Mutex<VecDeque<CheckResult>>>,
}

/// Connects a window's callback to a method of the Center, if the Center still exists.
macro_rules! on {
    ($c:expr, $window:expr, $setter:ident, |$this:ident $(, $arg:ident)*| $body:expr) => {{
        let me = $c.me.clone();
        $window.$setter(move |$($arg),*| {
            if let Some($this) = me.upgrade() {
                $body;
            }
        });
    }};
}

/// The window manager's close button: refused while a dialog of this window is open.
macro_rules! on_close {
    ($c:expr, $window:expr, |$this:ident| $body:expr) => {{
        let (me, weak) = ($c.me.clone(), $window.as_weak());
        $window.window().on_close_requested(move || {
            if weak.upgrade().is_some_and(|w| w.get_blocked()) {
                return CloseRequestResponse::KeepWindowShown;
            }
            if let Some($this) = me.upgrade() {
                $body;
            }
            CloseRequestResponse::HideWindow
        });
    }};
}

impl Center {
    pub fn new(nm: Nm, chooser: impl Fn() + 'static) -> Rc<Self> {
        let ui = SharingCenter::new().unwrap();
        crate::style(ui.global::<Theme>());
        for (set, name) in [
            (SharingCenter::set_window_icon as fn(&SharingCenter, slint::Image), "preferences-system-network"),
            (SharingCenter::set_computer_icon, "computer"),
            (SharingCenter::set_network_icon, "user-home"),
            (SharingCenter::set_internet_icon, "applications-internet"),
            (SharingCenter::set_wired_icon, "network-wired"),
            (SharingCenter::set_wireless_icon, "network-wireless"),
            (SharingCenter::set_setup_icon, "network-connect"),
            (SharingCenter::set_troubleshoot_icon, "system-help"),
        ] {
            set(&ui, crate::themed_icon(name));
        }
        let c = Rc::new_cyclic(|me| Center {
            me: me.clone(),
            nm,
            ui,
            chooser: Box::new(chooser),
            state: RefCell::default(),
            checked: Arc::default(),
        });
        let ui = &c.ui;
        on!(c, ui, on_refresh, |c| c.refresh());
        on!(c, ui, on_show_center, |c| c.show(None));
        on!(c, ui, on_navigated, |c| c.ui.set_feedback("".into()));
        on!(c, ui, on_open_chooser, |c| (c.chooser)());
        on!(c, ui, on_add_network, |c| c.open_add());
        on!(c, ui, on_troubleshoot, |c| c.with(|c, s| c.start_check(&s.snap.owner, Vec::new())));
        on!(c, ui, on_active_status, |c, index| c.with(|c, s| {
            if let Some(device) = s.actives.get(index as usize).cloned() {
                c.open_status(s, &device);
            }
        }));
        on!(c, ui, on_adapter_status, |c, index| c.with(|c, s| {
            if let Some(device) = s.adapters.get(index as usize).cloned() {
                c.open_status(s, &device);
            }
        }));
        on!(c, ui, on_adapter_toggle, |c, index| c.with(|c, s| {
            if let Some(device) = s.adapters.get(index as usize).cloned() {
                c.toggle(s, &device);
            }
        }));
        on!(c, ui, on_adapter_properties, |c, index| c.with(|c, s| {
            if let Some(device) = s.adapters.get(index as usize).cloned() {
                c.open_device_props(s, &device);
            }
        }));
        on!(c, ui, on_saved_move, |c, index, step| c.with(|c, s| c.move_saved(s, index as usize, step)));
        on!(c, ui, on_saved_auto, |c, index, on| c.with(|c, s| c.set_saved_auto(s, index as usize, on)));
        on!(c, ui, on_saved_remove, |c, index| c.with(|c, s| c.ask_forget(s, index as usize)));
        on!(c, ui, on_saved_properties, |c, index| c.with(|c, s| {
            if let Some(id) = s.saved.get(index as usize).filter(|id| s.snap.matches(id)) {
                let device = s.snap.devices.iter().find(|d| d.wifi).map(|d| d.path.clone()).unwrap_or_default();
                let path = id.path.clone();
                c.open_props(s, &device, &path);
            }
        }));
        c.ui.window().on_close_requested({
            let weak = c.ui.as_weak();
            move || match weak.upgrade().is_some_and(|ui| ui.get_blocked()) {
                true => CloseRequestResponse::KeepWindowShown,
                false => CloseRequestResponse::HideWindow,
            }
        });
        c
    }

    pub fn window(&self) -> &SharingCenter {
        &self.ui
    }

    /// Shows the Center; with a saved Wi-Fi profile, its properties on the wireless page.
    pub fn show(&self, profile: Option<ProfileId>) {
        let _ = self.ui.show();
        raise(self.ui.window());
        self.refresh();
        let Some(profile) = profile else { return };
        self.ui.set_page("wireless".into());
        self.with(|c, s| {
            if !s.snap.matches(&profile) { return c.ui.set_feedback("The network changed. Choose it again.".into()); }
            if let Some(index) = s.saved.iter().position(|p| *p == profile) {
                c.ui.set_current_saved(index as i32);
            }
            if !c.ui.get_blocked() {
                let device = s.snap.devices.iter().find(|d| d.wifi).map(|d| d.path.clone()).unwrap_or_default();
                c.open_props(s, &device, &profile.path);
            }
        });
    }

    /// Runs an action against fresh NetworkManager state, then redraws from what it left.
    fn with(&self, action: impl FnOnce(&Self, &mut State)) {
        let mut s = self.state.borrow_mut();
        if !self.read_snapshot(&mut s) {
            action(self, &mut s);
            self.read_snapshot(&mut s);
        }
        self.render(&mut s);
    }

    fn read_snapshot(&self, s: &mut State) -> bool {
        let snap = self.nm.snapshot();
        let changed = snap.owner != s.snap.owner;
        if changed {
            if !s.snap.owner.is_empty() { self.ui.set_feedback("NetworkManager restarted or disconnected. Choose the network again.".into()); }
            Self::close_props_in(s);
            if let Some((window, _)) = s.status.take() { let _ = window.hide(); }
            if let Some(window) = s.add.take() { let _ = window.hide(); }
            if let Some((window, _)) = s.notice.take() { let _ = window.hide(); }
            *s = State::default();
        }
        s.snap = snap;
        changed
    }

    pub fn refresh(&self) {
        if !self.ui.window().is_visible() {
            return;
        }
        self.with(|c, s| {
            if let Some((name, device, active)) = &s.hidden {
                let message = match activation(&s.snap, device, active) {
                    Ok(true) => Some(format!("Connected to “{name}”.")),
                    Err(reason) => Some(format!("Could not connect to “{name}”. {reason}")),
                    Ok(false) => None,
                };
                if let Some(message) = message { s.hidden = None; c.ui.set_feedback(message.into()); }
            }
            if s.notice.is_some() { return; }
            if let Some(targets) = &s.validating {
                let states: Result<Vec<_>, _> = targets.iter().map(|(device, active)| activation(&s.snap, device, active)).collect();
                match states {
                    Ok(ready) if ready.iter().all(|r| *r) => c.start_check(&s.snap.owner, s.validating.take().unwrap()),
                    Err(reason) => {
                        s.validating = None;
                        c.ui.set_feedback("".into());
                        return c.notice(s, "Could not reconnect", &reason, None);
                    }
                    _ => {}
                }
            }
            let result = {
                let mut checks = c.checked.lock().unwrap();
                checks.retain(|r| r.owner == s.snap.owner);
                checks.pop_front()
            };
            if let Some(check) = result {
                c.ui.set_feedback("".into());
                if check.targets.is_empty() || check.outcome.is_err() {
                    let (heading, text) = verdict(&check.outcome);
                    c.notice(s, heading, &text, None);
                } else {
                    let mut details = Vec::new();
                    let mut heading = "Connection check";
                    for (device, active) in &check.targets {
                        match activation(&s.snap, device, active) {
                            Ok(true) => {
                                let d = s.snap.device(device).unwrap();
                                let level = d.ip4_connectivity.max(d.ip6_connectivity);
                                if check.targets.len() == 1 { heading = verdict(&Ok(level)).0; }
                                details.push(format!("{} — {}", d.iface, access(level)));
                            }
                            _ => { heading = "Connection changed"; details.push(format!("{} disconnected during the check.", adapter_iface(&s.snap, device))); }
                        }
                    }
                    c.notice(s, heading, &details.join("\n"), None);
                }
            }
        });
    }

    fn render(&self, s: &mut State) {
        let snap = &s.snap;
        let ui = &self.ui;
        ui.set_host(gio::glib::host_name().to_uppercase().into());
        let primary = snap.primary.as_deref().and_then(|p| snap.actives.get(p));
        let primary_device = snap.devices.iter().find(|d| d.active.is_some() && d.active.as_deref() == snap.primary.as_deref());
        ui.set_network(primary.map(|a| a.id.clone()).unwrap_or_default().into());
        ui.set_network_kind(match primary_device.map(|d| d.wifi) {
            Some(true) => "Wi-Fi network",
            Some(false) => "Wired network",
            None => "Network",
        }
        .into());
        ui.set_local_broken(primary.is_none());
        ui.set_internet_broken(matches!(snap.connectivity, 1..=3));

        let (mut actives, mut active_rows) = (Vec::new(), Vec::new());
        let (mut adapters, mut adapter_rows) = (Vec::new(), Vec::new());
        for d in &snap.devices {
            let name = adapter_name(snap, d);
            if let Some(id) = connected(snap, d) {
                active_rows.push(ActiveRow {
                    name: id.clone().into(),
                    kind: if d.wifi { "Wi-Fi network" } else { "Wired network" }.into(),
                    access: access(d.ip4_connectivity.max(d.ip6_connectivity)).into(),
                    link: format!("{name} ({id})").into(),
                    wifi: d.wifi,
                });
                actives.push(d.path.clone());
            }
            adapter_rows.push(AdapterRow {
                name: name.into(),
                state: adapter_state(snap, d).into(),
                detail: hardware(d).into(),
                wifi: d.wifi,
                disabled: disabled(snap, d),
                has_profile: Self::profile_for(snap, d).is_some(),
            });
            adapters.push(d.path.clone());
        }

        // Saved Wi-Fi networks in the order NetworkManager tries them: priority, then last use.
        let mut saved: Vec<&String> =
            snap.profiles.iter().filter(|(path, p)| snap.profile_id(path).is_some() && model::text(&p.settings, "connection", "type") == "802-11-wireless").map(|(path, _)| path).collect();
        let stamp = |path: &String| setting::<u64>(&snap.profiles[path].settings, "connection", "timestamp").unwrap_or(0);
        let id = |path: &String| model::text(&snap.profiles[path].settings, "connection", "id");
        saved.sort_by_key(|path| (std::cmp::Reverse(priority(&snap.profiles[*path].settings)), std::cmp::Reverse(stamp(path)), id(path), (*path).clone()));
        let saved_rows: Vec<SavedRow> = saved
            .iter()
            .map(|path| {
                let settings = &snap.profiles[*path].settings;
                let auto = autoconnect(settings);
                let mut detail = format!("Security: {}", security_name(settings));
                if model::text(settings, "802-11-wireless", "mode") == "ap" {
                    detail += "    Type: Hotspot";
                }
                detail += if auto { "    Connects automatically" } else { "    Connects manually" };
                SavedRow { name: id(path).into(), detail: detail.into(), auto }
            })
            .collect();
        let previous = s.saved.get(ui.get_current_saved() as usize).cloned();
        let saved: Vec<ProfileId> = saved.into_iter().filter_map(|path| snap.profile_id(path)).collect();
        let current = previous.and_then(|p| saved.iter().position(|row| row.path == p.path && row.uuid == p.uuid)).map_or(if saved.is_empty() { -1 } else { 0 }, |i| i as i32);
        let adapter = s.adapters.get(ui.get_current_adapter() as usize).cloned();
        let current_adapter = adapter.and_then(|p| adapters.iter().position(|row| *row == p)).map_or(if adapters.is_empty() { -1 } else { 0 }, |i| i as i32);
        ui.set_wifi_name(snap.devices.iter().find(|d| d.wifi).map(|d| adapter_name(snap, d)).unwrap_or_else(|| "Wi-Fi".into()).into());
        ui.set_actives(model(active_rows));
        ui.set_adapters(model(adapter_rows));
        ui.set_saved(model(saved_rows));
        ui.set_current_saved(current);
        ui.set_current_adapter(current_adapter);
        (s.actives, s.adapters, s.saved) = (actives, adapters, saved);

        if let Some((window, device)) = &s.status {
            if let Some(d) = s.snap.device(device) {
                Self::fill_status(&s.snap, d, window);
            }
        }
        self.block(s);
    }

    /// Each window stops taking input while a dialog it opened is up.
    fn block(&self, s: &State) {
        self.ui.set_blocked(s.status.is_some() || s.props.is_some() || s.add.is_some() || s.notice.is_some());
        if let Some((window, _)) = &s.status {
            window.set_blocked(s.props.is_some());
        }
        if let Some(p) = &s.props {
            p.window.set_blocked(s.ip.is_some());
        }
        if let Some(ip) = &s.ip {
            ip.window.set_blocked(s.advanced.is_some());
        }
    }

    fn notice(&self, s: &mut State, heading: &str, text: &str, ask: Option<Ask>) {
        if let Some((old, _)) = s.notice.take() {
            let _ = old.hide();
        }
        let window = dialog!(Notice);
        window.set_caption(if ask.is_some() { "Manage Wireless Networks" } else { "Network and Sharing Center" }.into());
        window.set_heading(heading.into());
        window.set_text(text.into());
        if let Some(Ask::Forget { .. }) = ask {
            window.set_ok_text("Remove".into());
            window.set_ask(true);
        }
        on!(self, window, on_ok, |c| c.notice_done(true));
        on!(self, window, on_cancel, |c| c.notice_done(false));
        on_close!(self, window, |c| c.notice_done(false));
        let _ = window.show();
        raise(window.window());
        s.notice = Some((window, ask));
        self.block(s);
    }

    fn notice_done(&self, accepted: bool) {
        self.with(|c, s| {
            let Some((window, ask)) = s.notice.take() else { return };
            let _ = window.hide();
            if let (true, Some(Ask::Forget(id))) = (accepted, ask) {
                if !s.snap.matches(&id) {
                    return c.ui.set_feedback("The network changed. Choose it again.".into());
                }
                c.report(c.nm.delete(&id));
            }
        });
        self.refresh();
    }

    fn report(&self, result: Result<(), String>) {
        self.ui.set_feedback(result.err().unwrap_or_default().into());
    }

    fn start_check(&self, owner: &str, targets: Connections) {
        let owner = owner.to_owned();
        self.ui.set_feedback("Checking the connection…".into());
        let (bus, slot, ui) = (self.nm.bus().clone(), self.checked.clone(), self.ui.as_weak());
        std::thread::spawn(move || {
            let outcome = Nm::new(bus).check_connectivity(&owner);
            slot.lock().unwrap().push_back(CheckResult { owner, targets, outcome });
            let _ = ui.upgrade_in_event_loop(|ui| ui.invoke_refresh());
        });
    }

    fn toggle(&self, s: &mut State, device: &str) {
        let Some(d) = s.snap.device(device) else { return };
        let off = disabled(&s.snap, d);
        let result = if d.wifi && (!s.snap.hardware || !s.snap.wireless) {
            Err("Wi-Fi is turned off. Turn it on in Wi-Fi & Network first.".into())
        } else if !off && d.active.is_some() {
            // Disconnect also blocks automatic reconnection on this device.
            self.nm.disconnect(device)
        } else {
            self.nm.set_autoconnect(device, off)
        };
        self.report(result);
    }

    fn fill_status(snap: &Snapshot, d: &Device, window: &AdapterStatus) {
        let pair = |key: &str, value: String| Pair { key: key.into(), value: value.into() };
        let ap = d.active_ap.as_ref().and_then(|path| d.aps.iter().find(|ap| ap.path == *path));
        let mut connection = vec![
            pair("IPv4 Connectivity:", access(d.ip4_connectivity).into()),
            pair("IPv6 Connectivity:", access(d.ip6_connectivity).into()),
            pair(
                "Media State:",
                if disabled(snap, d) {
                    "Disabled"
                } else if !d.wifi && !d.carrier {
                    "Cable unplugged"
                } else {
                    "Enabled"
                }
                .into(),
            ),
        ];
        if let Some(ap) = ap {
            connection.push(pair("SSID:", model::ssid_name(&ap.ssid)));
        }
        if d.active.is_some() && d.bitrate > 0 {
            connection.push(pair("Speed:", speed(d.bitrate)));
        }
        if let Some(ap) = ap {
            connection.push(pair("Signal Quality:", format!("{}%", ap.strength)));
        }
        let mut details = vec![pair("Physical Address:", d.hw.clone())];
        for (address, prefix) in &d.ip4.addresses {
            details.push(pair("IPv4 Address:", address.clone()));
            details.push(pair("IPv4 Subnet Mask:", ip::prefix_mask(*prefix).to_string()));
        }
        details.push(pair("IPv4 Default Gateway:", d.ip4.gateway.clone()));
        details.push(pair("IPv4 DNS Servers:", d.ip4.dns.join(", ")));
        for (address, prefix) in &d.ip6.addresses {
            details.push(pair("IPv6 Address:", format!("{address}/{prefix}")));
        }
        details.push(pair("IPv6 Default Gateway:", d.ip6.gateway.clone()));
        details.push(pair("IPv6 DNS Servers:", d.ip6.dns.join(", ")));
        details.retain(|p| !p.value.is_empty());
        window.set_caption(format!("{} Status", adapter_name(snap, d)).into());
        window.set_connection(model(connection));
        window.set_details(model(details));
        window.set_disabled(disabled(snap, d));
        window.set_has_profile(Self::profile_for(snap, d).is_some());
    }

    fn open_status(&self, s: &mut State, device: &str) {
        let Some(d) = s.snap.device(device) else { return };
        if let Some((old, _)) = s.status.take() {
            let _ = old.hide();
        }
        let window = dialog!(AdapterStatus);
        window.set_window_icon(crate::themed_icon(if d.wifi { "network-wireless" } else { "network-wired" }));
        Self::fill_status(&s.snap, d, &window);
        on!(self, window, on_dismiss, |c| c.close_status());
        on!(self, window, on_toggle, |c| c.with(|c, s| {
            if let Some(device) = s.status.as_ref().map(|(_, d)| d.clone()) {
                c.toggle(s, &device);
            }
        }));
        on!(self, window, on_properties, |c| c.with(|c, s| {
            if let Some(device) = s.status.as_ref().map(|(_, d)| d.clone()) {
                c.open_device_props(s, &device);
            }
        }));
        on_close!(self, window, |c| c.close_status());
        let _ = window.show();
        raise(window.window());
        s.status = Some((window, device.to_string()));
        self.block(s);
    }

    fn close_status(&self) {
        let mut s = self.state.borrow_mut();
        if let Some((window, _)) = s.status.take() {
            let _ = window.hide();
        }
        self.block(&s);
    }

    /// The profile the adapter's settings belong to: the one in use, else the newest it may use.
    fn profile_for(snap: &Snapshot, d: &Device) -> Option<String> {
        if let Some(active) = d.active.as_ref().and_then(|a| snap.actives.get(a)) {
            if snap.profiles.contains_key(&active.connection) {
                return Some(active.connection.clone());
            }
        }
        let kind = if d.wifi { "802-11-wireless" } else { "802-3-ethernet" };
        let usable: Vec<&str> =
            d.available.iter().map(String::as_str).filter(|p| snap.profiles.get(*p).is_some_and(|p| model::text(&p.settings, "connection", "type") == kind)).collect();
        snap.newest(&usable).map(String::from)
    }

    fn open_device_props(&self, s: &mut State, device: &str) {
        match s.snap.device(device).and_then(|d| Self::profile_for(&s.snap, d)) {
            Some(path) => self.open_props(s, device, &path),
            None => self.ui.set_feedback("This adapter has no saved connection yet. Connect it to a network first.".into()),
        }
    }

    fn open_props(&self, s: &mut State, device: &str, path: &str) {
        if s.props.is_some() { return; }
        let Some(id) = s.snap.profile_id(path) else {
            return self.ui.set_feedback("The network changed. Choose it again.".into());
        };
        let profile = s.snap.profiles[path].clone();
        let d = s.snap.device(device);
        let window = dialog!(AdapterProperties);
        let wifi = d.map_or(true, |d| d.wifi);
        window.set_caption(format!("{} Properties", d.map_or("Wi-Fi".into(), |d| adapter_name(&s.snap, d))).into());
        window.set_window_icon(crate::themed_icon("preferences-system-network"));
        window.set_device_icon(crate::themed_icon(if wifi { "network-wireless" } else { "network-wired" }));
        window.set_device(d.map_or("No Wi-Fi adapter".into(), hardware).into());
        let name = model::text(&profile.settings, "connection", "id");
        window.set_profile(format!("These settings belong to the saved connection “{name}”.").into());
        on!(self, window, on_toggle_item, |c, index, on| c.toggle_item(index == 1, on));
        on!(self, window, on_item_properties, |c, index| c.open_ip(index == 1));
        on!(self, window, on_ok, |c| c.props_ok());
        on!(self, window, on_cancel, |c| c.close_props());
        on_close!(self, window, |c| c.close_props());
        Self::fill_items(&window, &profile.settings);
        let _ = window.show();
        raise(window.window());
        s.props = Some(Props {
            window,
            id,
            original: profile.settings.clone(),
            working: profile.settings,
            toggled: Default::default(),
            validate: false,
        });
        self.block(s);
    }

    fn fill_items(window: &AdapterProperties, settings: &Settings) {
        window.set_items(model(vec![
            ItemRow { text: "Internet Protocol Version 4 (TCP/IPv4)".into(), on: ip::enabled(settings, false) },
            ItemRow { text: "Internet Protocol Version 6 (TCP/IPv6)".into(), on: ip::enabled(settings, true) },
        ]));
    }

    fn toggle_item(&self, v6: bool, on: bool) {
        let mut s = self.state.borrow_mut();
        if let Some(p) = s.props.as_mut() {
            let family = ip::group(v6);
            if ip::enabled(&p.working, v6) == on {
                return;
            }
            if let Some(previous) = p.toggled.insert(family, p.working.get(family).cloned()) {
                match previous {
                    Some(group) => { p.working.insert(family.into(), group); }
                    None => { p.working.remove(family); }
                }
            } else {
                ip::set_enabled(&mut p.working, v6, on);
            }
            Self::fill_items(&p.window, &p.working);
        }
    }

    fn close_props(&self) {
        let mut s = self.state.borrow_mut();
        Self::close_props_in(&mut s);
        self.block(&s);
    }

    /// OK: saves the profile, reconnects where it is in use, and checks the result if asked.
    fn props_ok(&self) {
        self.with(|c, s| {
            let Some(p) = s.props.as_ref() else { return };
            if !s.snap.matches(&p.id) { return p.window.set_error("The saved network changed. Open it again.".into()); }
            let changed = p.working != p.original;
            if changed {
                if let Err(message) = c.nm.update(&p.id, &p.working) {
                    return p.window.set_error(message.into());
                }
            }
            let (path, validate) = (p.id.path.clone(), p.validate);
            let users: Vec<String> = s
                .snap
                .devices
                .iter()
                .filter(|d| d.active.as_ref().and_then(|a| s.snap.actives.get(a)).is_some_and(|a| a.connection == path))
                .map(|d| d.path.clone())
                .collect();
            let mut targets = Vec::new();
            let mut failures = Vec::new();
            for device in users {
                let active = if changed {
                    c.nm.activate(&path, &Target { device: device.clone(), ap: None })
                } else {
                    Ok(s.snap.device(&device).unwrap().active.clone().unwrap())
                };
                match active {
                    Ok(active) => targets.push((device, active)),
                    Err(message) => failures.push(format!("{} — {message}", adapter_iface(&s.snap, &device))),
                }
            }
            Self::close_props_in(s);
            if !failures.is_empty() {
                return c.notice(s, "Settings saved, reconnect failed", &failures.join("\n"), None);
            }
            if !validate { return; }
            if !targets.is_empty() {
                c.ui.set_feedback("Checking the connection…".into());
                s.validating = Some(targets);
            } else {
                c.notice(s, "Settings saved", "This connection is not in use, so it could not be checked. NetworkManager applies the settings the next time it connects.", None);
            }
        });
    }

    fn close_props_in(s: &mut State) {
        if let Some(window) = s.advanced.take() {
            let _ = window.hide();
        }
        if let Some(ip) = s.ip.take() {
            let _ = ip.window.hide();
        }
        if let Some(p) = s.props.take() {
            let _ = p.window.hide();
        }
    }

    fn open_ip(&self, v6: bool) {
        let mut s = self.state.borrow_mut();
        let Some(p) = s.props.as_ref() else { return };
        if s.ip.is_some() || !ip::enabled(&p.working, v6) {
            return;
        }
        let before = ip::form(&p.working, v6);
        let window = dialog!(IpProperties);
        window.set_v6(v6);
        let auto = if v6 { matches!(before.method.as_str(), "auto" | "dhcp") } else { before.method == "auto" };
        window.set_mode(if auto { 0 } else if before.method == "manual" { 1 } else { -1 });
        window.set_other(format!("NetworkManager configures {} with the “{}” method. Choose an option to replace it.", if v6 { "IPv6" } else { "IPv4" }, before.method).into());
        window.set_dns_mode(if before.dns_auto { 0 } else { 1 });
        window.set_address(quad(&before.address, v6));
        window.set_mask(quad(&before.mask, v6));
        window.set_gateway(quad(&before.gateway, v6));
        window.set_dns1(quad(before.dns.first().map_or("", String::as_str), v6));
        window.set_dns2(quad(before.dns.get(1).map_or("", String::as_str), v6));
        window.set_validate(p.validate);
        on!(self, window, on_ok, |c| c.ip_ok());
        on!(self, window, on_cancel, |c| c.close_ip());
        on!(self, window, on_advanced, |c| c.open_advanced());
        on_close!(self, window, |c| c.close_ip());
        let _ = window.show();
        raise(window.window());
        s.ip = Some(Ip {
            window,
            v6,
            extra_dns: before.dns.iter().skip(2).cloned().collect(),
            search: before.search.clone(),
            metric: before.metric,
            before,
        });
        self.block(&s);
    }

    /// The dialog's values as a Form. Sections left alone compare equal to `before`.
    fn ip_form(ip: &Ip) -> Form {
        let (w, before) = (&ip.window, &ip.before);
        let mut after = before.clone();
        match w.get_mode() {
            1 => {
                after.method = "manual".into();
                after.address = w.get_address_text().into();
                after.mask = w.get_mask_text().into();
                after.gateway = w.get_gateway_text().into();
            }
            0 if !matches!(before.method.as_str(), "auto" | "dhcp") => {
                after.method = "auto".into();
                (after.address, after.mask, after.gateway) = Default::default();
            }
            _ => {}
        }
        after.dns_auto = w.get_dns_mode() == 0 && after.method != "manual";
        after.dns = if after.dns_auto {
            Vec::new()
        } else {
            let typed = [w.get_dns1_text().to_string(), w.get_dns2_text().to_string()];
            typed.into_iter().filter(|s| !s.is_empty()).chain(ip.extra_dns.iter().cloned()).collect()
        };
        after.search = ip.search.clone();
        after.metric = ip.metric;
        after
    }

    fn ip_ok(&self) {
        let mut s = self.state.borrow_mut();
        let Some(dialog) = s.ip.as_ref().filter(|_| s.advanced.is_none()) else { return };
        let after = Self::ip_form(dialog);
        if let Err(message) = ip::check(&dialog.before, &after, dialog.v6) {
            return dialog.window.set_error(message.into());
        }
        let dialog = s.ip.take().unwrap();
        let _ = dialog.window.hide();
        if let Some(p) = s.props.as_mut() {
            ip::apply(&mut p.working, dialog.v6, &dialog.before, &after);
            p.validate = dialog.window.get_validate();
        }
        self.block(&s);
    }

    fn close_ip(&self) {
        let mut s = self.state.borrow_mut();
        if let Some(window) = s.advanced.take() {
            let _ = window.hide();
        }
        if let Some(ip) = s.ip.take() {
            let _ = ip.window.hide();
        }
        self.block(&s);
    }

    fn open_advanced(&self) {
        let mut s = self.state.borrow_mut();
        let Some(ip) = s.ip.as_ref() else { return };
        if s.advanced.is_some() {
            return;
        }
        let window = dialog!(IpAdvanced);
        window.set_dns_enabled(ip.window.get_dns_mode() == 1 || ip.window.get_mode() == 1);
        window.set_extra_dns(ip.extra_dns.join(", ").into());
        window.set_search(ip.search.join(", ").into());
        window.set_metric_auto(ip.metric < 0);
        window.set_metric(if ip.metric < 0 { String::new() } else { ip.metric.to_string() }.into());
        on!(self, window, on_ok, |c| c.advanced_ok());
        on!(self, window, on_cancel, |c| c.close_advanced());
        on_close!(self, window, |c| c.close_advanced());
        let _ = window.show();
        raise(window.window());
        s.advanced = Some(window);
        self.block(&s);
    }

    fn advanced_ok(&self) {
        let mut s = self.state.borrow_mut();
        let (Some(window), Some(ip)) = (s.advanced.as_ref(), s.ip.as_ref()) else { return };
        let extra = ip::list(&window.get_extra_dns());
        let search = ip::list(&window.get_search());
        let metric = if window.get_metric_auto() { Ok(-1) } else { window.get_metric().trim().parse::<u32>().map(i64::from) };
        let error = if let Some(bad) = extra.iter().find(|server| !ip::valid_server(server, ip.v6)) {
            format!("The DNS server address “{bad}” is not valid.")
        } else if let Some(bad) = search.iter().find(|name| !ip::valid_domain(name)) {
            format!("“{bad}” is not a valid DNS suffix.")
        } else if metric.is_err() {
            "Enter an interface metric from 0 to 4294967295, or choose Automatic metric.".into()
        } else {
            String::new()
        };
        if !error.is_empty() {
            return window.set_error(error.into());
        }
        let ip = s.ip.as_mut().unwrap();
        (ip.extra_dns, ip.search, ip.metric) = (extra, search, metric.unwrap());
        if let Some(window) = s.advanced.take() {
            let _ = window.hide();
        }
        self.block(&s);
    }

    fn close_advanced(&self) {
        let mut s = self.state.borrow_mut();
        if let Some(window) = s.advanced.take() {
            let _ = window.hide();
        }
        self.block(&s);
    }

    fn move_saved(&self, s: &mut State, index: usize, step: i32) {
        if !matches!(step, -1 | 1) { return; }
        let target = index as i64 + step as i64;
        if index >= s.saved.len() || target < 0 || target as usize >= s.saved.len() {
            return;
        }
        let mut order = s.saved.clone();
        order.swap(index, target as usize);
        if order.iter().any(|id| !s.snap.matches(id)) || order.len() != s.snap.profiles.values()
            .filter(|p| model::text(&p.settings, "connection", "type") == "802-11-wireless").count() {
            return self.ui.set_feedback("Saved networks changed. Choose the network again.".into());
        }
        let at = index.min(target as usize);
        let current: Vec<_> = order.iter().map(|id| priority(&s.snap.profiles[&id.path].settings)).collect();
        // NM breaks ties by last use. Give the moved pair an explicit order relative
        // to each other and their neighbours, retaining existing ties elsewhere.
        let gaps: Vec<_> = current.windows(2).enumerate().map(|(i, pair)| {
            i32::from((at.saturating_sub(1)..=at + 1).contains(&i) || pair[0] > pair[1])
        }).collect();
        let Some(wanted) = ip::ranked(&current, &gaps, at) else {
            return self.ui.set_feedback("The networks cannot be reordered within NetworkManager’s priority range.".into());
        };
        let writes: Vec<_> = order.iter().zip(wanted).zip(current).filter_map(|((id, new), old)| (new != old).then_some((id, new))).collect();
        for (done, (id, wanted)) in writes.iter().enumerate() {
            let mut settings = s.snap.profiles[&id.path].settings.clone();
            let name = model::text(&settings, "connection", "id");
            settings.entry("connection".into()).or_default().insert("autoconnect-priority".into(), wanted.to_variant());
            if let Err(message) = self.nm.update(id, &settings) {
                return self.ui.set_feedback(format!("Saved {done} of {} priority changes. Could not update “{name}”. {message}", writes.len()).into());
            }
        }
        self.ui.set_feedback("".into());
        // Keep the moved network selected in its new place.
        s.saved = order;
        self.ui.set_current_saved(target as i32);
    }

    fn set_saved_auto(&self, s: &mut State, index: usize, on: bool) {
        let Some(id) = s.saved.get(index).filter(|id| s.snap.matches(id)) else {
            return self.ui.set_feedback("The network changed. Choose it again.".into());
        };
        let mut settings = s.snap.profiles[&id.path].settings.clone();
        settings.entry("connection".into()).or_default().insert("autoconnect".into(), on.to_variant());
        self.report(self.nm.update(id, &settings));
    }

    fn ask_forget(&self, s: &mut State, index: usize) {
        let Some(id) = s.saved.get(index).filter(|id| s.snap.matches(id)).cloned() else {
            return self.ui.set_feedback("The network changed. Choose it again.".into());
        };
        let name = model::text(&s.snap.profiles[&id.path].settings, "connection", "id");
        self.notice(
            s,
            &format!("Remove “{name}”?"),
            "This computer will no longer connect to the network by itself, and its saved password is deleted.",
            Some(Ask::Forget(id)),
        );
    }

    fn open_add(&self) {
        let mut s = self.state.borrow_mut();
        if s.add.is_some() { return; }
        if s.hidden.is_some() {
            return self.ui.set_feedback("A hidden network is still connecting.".into());
        }
        let window = dialog!(WifiAdd);
        on!(self, window, on_ok, |c| c.add_ok());
        on!(self, window, on_cancel, |c| c.close_add());
        on_close!(self, window, |c| c.close_add());
        let _ = window.show();
        raise(window.window());
        s.add = Some(window);
        self.block(&s);
    }

    fn close_add(&self) {
        let mut s = self.state.borrow_mut();
        if let Some(window) = s.add.take() {
            let _ = window.hide();
        }
        self.block(&s);
    }

    /// Saves a hidden network and connects to it, as the chooser's hidden-network prompt does.
    fn add_ok(&self) {
        self.with(|c, s| {
            let Some(window) = s.add.as_ref() else { return };
            let (name, secret) = (window.get_name().to_string(), window.get_key().to_string());
            let key = ["open", "wpa-psk", "sae"][window.get_security().clamp(0, 2) as usize];
            let device = s.snap.devices.iter().find(|d| d.wifi && d.managed).map(|d| d.path.clone());
            let error = if name.is_empty() || name.len() > 32 {
                "Enter a network name of 1 to 32 bytes."
            } else if key == "wpa-psk" && !model::psk_valid(&secret) {
                "The security key must have 8 to 63 characters, or 64 hexadecimal digits."
            } else if key == "sae" && secret.is_empty() {
                "Enter the security key."
            } else if device.is_none() {
                "No Wi-Fi adapter is available."
            } else if !s.snap.wireless || !s.snap.hardware {
                "Wi-Fi is turned off. Turn it on in Wi-Fi & Network first."
            } else {
                ""
            };
            if !error.is_empty() {
                return window.set_error(error.into());
            }
            let Some(mut settings) = model::wifi_profile(name.as_bytes(), key, false) else {
                return window.set_error("Could not create a personal Wi-Fi profile.".into());
            };
            settings.entry("802-11-wireless".into()).or_default().insert("hidden".into(), true.to_variant());
            settings.entry("connection".into()).or_default().insert("autoconnect".into(), window.get_auto().to_variant());
            if key != "open" {
                settings.entry("802-11-wireless-security".into()).or_default().insert("psk".into(), secret.to_variant());
            }
            let target = Target { device: device.unwrap(), ap: None };
            match c.nm.add_and_activate(&settings, &target) {
                Err(message) => window.set_error(message.into()),
                Ok(active) => {
                    c.ui.set_feedback(format!("Connecting to “{name}”…").into());
                    s.hidden = Some((name, target.device, active));
                    if let Some(window) = s.add.take() {
                        let _ = window.hide();
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake;
    use crate::model::SEC_PSK;
    use crate::nm::{DEVICE, NAME, PROFILE, ROOT};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, WindowAdapter, WindowEvent};
    use slint::Model;
    use std::collections::HashMap;

    /// A fresh software window for every component, so that dialogs are windows of their own.
    struct Headless;
    impl slint::platform::Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }
    }

    fn press(window: &slint::Window, key: impl Into<slint::SharedString>) {
        let text = key.into();
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }

    /// Renders a window into DOROSHELL_NETWORK_PNG_DIR (the temporary directory by default).
    fn save(window: &slint::Window, (width, height): (u32, u32), name: &str) {
        window.set_size(slint::PhysicalSize::new(width, height));
        let shot = window.take_snapshot().unwrap();
        let dir = std::env::var_os("DOROSHELL_NETWORK_PNG_DIR").map(Into::into).unwrap_or_else(std::env::temp_dir);
        image::RgbaImage::from_raw(shot.width(), shot.height(), shot.as_bytes().to_vec()).unwrap().save(dir.join(name)).unwrap();
    }

    fn pairs(model: ModelRc<Pair>) -> Vec<(String, String)> {
        model.iter().map(|p| (p.key.to_string(), p.value.to_string())).collect()
    }

    /// Refreshes until the connectivity check reports back, as the event loop would.
    fn wait_for_notice(center: &Center) {
        for _ in 0..200 {
            if center.state.borrow().notice.is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            center.refresh();
        }
    }

    /// Serves a connected fake on the bus named by DBUS_SYSTEM_BUS_ADDRESS until killed, for trying
    /// `doroshell-network --center` by hand: `cargo test -p doroshell-network serve_fake_center -- --ignored`.
    #[test]
    #[ignore]
    fn serve_fake_center() {
        let (_bus, state) = fake::serve(&std::env::var("DBUS_SYSTEM_BUS_ADDRESS").expect("a private bus address"));
        {
            let mut f = state.lock().unwrap();
            let wlan = f.add_wifi("wlan0", 0x40 | 0x20 | 0x8);
            let ap = f.add_ap(&wlan, "DECO KEK", 78, SEC_PSK);
            f.add_ap(&wlan, "Phone hotspot", 60, SEC_PSK);
            f.add_ethernet("enp14s0", false);
            let mut deco = model::wifi_profile(b"DECO KEK", "wpa-psk", false).unwrap();
            let servers = [[208, 67, 220, 220], [208, 67, 222, 222]].map(u32::from_ne_bytes).to_vec();
            deco.insert(
                "ipv4".into(),
                HashMap::from([("dns".to_string(), servers.to_variant()), ("ignore-auto-dns".to_string(), true.to_variant())]),
            );
            let deco = f.add_profile(&wlan, deco);
            f.add_profile(&wlan, model::wifi_profile(b"Phone hotspot", "wpa-psk", false).unwrap());
            f.add_profile(&wlan, model::wifi_profile(b"Library", "open", false).unwrap());
            f.activate(&deco, &wlan, &ap);
        }
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn forget_confirmation_does_not_survive_daemon_replacement() {
        let bus = fake::Bus::start();
        let serve = || {
            let (server, state) = fake::serve(&bus.address);
            let mut f = state.lock().unwrap();
            let device = f.add_wifi("wifi", 0);
            let path = f.add_profile(&device, model::wifi_profile(b"same displayed name", "open", false).unwrap());
            drop(f);
            (server, state, path)
        };
        let (server, _, first) = serve();
        slint::platform::set_platform(Box::new(Headless)).unwrap();
        let center = Center::new(Nm::new(fake::connect(&bus.address)), || {});
        center.show(None);
        let ui = center.window();
        ui.invoke_saved_remove(0);
        let notice = center.state.borrow().notice.as_ref().unwrap().0.clone_strong();
        server.close_sync(gio::Cancellable::NONE).unwrap();
        let (_new, state, path) = serve();
        assert_eq!(first, path);
        notice.invoke_ok();
        assert!(center.state.borrow().notice.is_none());
        assert!(state.lock().unwrap().calls.is_empty());
        assert!(state.lock().unwrap().profiles.contains_key(&path));
        state.lock().unwrap().remove_profile(&path);
        ui.invoke_saved_remove(0);
        assert!(ui.get_feedback().contains("changed"));
    }

    /// The Center and its dialogs against a fake NetworkManager on a private bus.
    #[test]
    fn center_on_private_bus() {
        let bus = fake::Bus::start();
        let (_server, state) = fake::serve(&bus.address);
        let fake = || state.lock().unwrap();
        let (wlan, ap, eth, home, cafe, office) = {
            let mut f = fake();
            let wlan = f.add_wifi("wlan0", 0x40 | 0x20 | 0x8);
            let ap = f.add_ap(&wlan, "Home", 70, SEC_PSK);
            f.add_ap(&wlan, "Cafe", 40, 0);
            let eth = f.add_ethernet("eth0", true);
            let mut home = model::wifi_profile(b"Home", "wpa-psk", false).unwrap();
            home.get_mut("802-11-wireless-security").unwrap().insert("psk".into(), "home-password".to_variant());
            // As NetworkManager keeps it: DNS-over-TLS names beside the plain servers.
            home.insert(
                "ipv4".into(),
                HashMap::from([
                    ("method".to_string(), "auto".to_variant()),
                    ("dns".to_string(), vec![16843009u32].to_variant()),
                    ("dns-data".to_string(), vec!["1.1.1.1#cloudflare-dns.com".to_string()].to_variant()),
                ]),
            );
            let home = f.add_profile(&wlan, home);
            let cafe = f.add_profile(&wlan, model::wifi_profile(b"Cafe", "open", false).unwrap());
            let office = f.add_profile(&wlan, model::wifi_profile(b"Office", "sae", false).unwrap());
            f.activate(&home, &wlan, &ap);
            (wlan, ap, eth, home, cafe, office)
        };

        slint::platform::set_platform(Box::new(Headless)).unwrap();
        let chooser = Rc::new(Cell::new(0));
        let center = Center::new(Nm::new(fake::connect(&bus.address)), {
            let chooser = chooser.clone();
            move || chooser.set(chooser.get() + 1)
        });
        let ui = center.window();
        center.show(None);
        let state_of = || center.state.borrow();
        let calls = || fake().calls.clone();

        // The overview: this computer, the network in use, and the Internet behind it.
        assert!(!ui.get_host().is_empty());
        assert_eq!((ui.get_network().as_str(), ui.get_network_kind().as_str()), ("Home", "Wi-Fi network"));
        assert!(!ui.get_local_broken() && !ui.get_internet_broken());
        let active = ui.get_actives().row_data(0).unwrap();
        assert_eq!((active.name.as_str(), active.access.as_str(), active.link.as_str()), ("Home", "Internet", "Wi-Fi (Home)"));
        save(ui.window(), (920, 620), "center-home.png");
        ui.invoke_open_chooser();
        assert_eq!(chooser.get(), 1, "Connect to a network opens the chooser");
        fake().set(ROOT, NAME, "Connectivity", 3u32.to_variant());
        center.refresh();
        assert!(ui.get_internet_broken(), "limited connectivity crosses out the line to the Internet");

        // Adapters: name, state and driver, then disabling and enabling each kind.
        ui.set_page("adapters".into());
        let row = |i: usize| ui.get_adapters().row_data(i).unwrap();
        assert_eq!((row(0).name.as_str(), row(0).state.as_str(), row(0).detail.as_str()), ("Wi-Fi", "Home", "mt7921e (wlan0)"));
        assert_eq!((row(1).name.as_str(), row(1).state.as_str(), row(1).has_profile), ("Ethernet", "Not connected", false));
        save(ui.window(), (920, 620), "center-adapters.png");
        ui.invoke_adapter_toggle(1);
        assert_eq!(fake().get(&eth, DEVICE, "Autoconnect").get::<bool>(), Some(false));
        assert!(row(1).disabled && row(1).state == "Disabled");
        ui.invoke_adapter_toggle(1);
        assert_eq!(fake().get(&eth, DEVICE, "Autoconnect").get::<bool>(), Some(true));
        fake().activate("/", &eth, "/");
        center.refresh();
        fake().fail = Some("Disconnect denied".into());
        ui.invoke_adapter_toggle(1);
        assert!(fake().get(&eth, DEVICE, "Autoconnect").get::<bool>().unwrap());
        assert!(row(1).state != "Disabled");
        let before = calls().len();
        ui.invoke_adapter_toggle(1);
        assert_eq!(calls()[before..], [format!("Disconnect {eth}")]);
        assert!(fake().get(&eth, DEVICE, "ActiveConnection").str() == Some("/") && row(1).disabled);
        ui.invoke_adapter_toggle(0);
        assert_eq!(fake().get(ROOT, NAME, "WirelessEnabled").get::<bool>(), Some(true));
        assert_eq!(fake().get(&wlan, DEVICE, "Autoconnect").get::<bool>(), Some(false));
        assert_eq!(row(0).state, "Disabled");
        ui.invoke_adapter_toggle(0);
        assert_eq!(fake().get(ROOT, NAME, "WirelessEnabled").get::<bool>(), Some(true));
        fake().fail = Some("Not authorized to control networking.".into());
        ui.invoke_adapter_toggle(1);
        assert_eq!(ui.get_feedback(), "Not authorized to control networking.");
        ui.invoke_navigated();
        assert_eq!(ui.get_feedback(), "");

        fake().activate(&home, &wlan, &ap);
        center.refresh();
        // Status: what the adapter is connected to and the addresses it holds.
        ui.invoke_adapter_status(0);
        let status = state_of().status.as_ref().unwrap().0.clone_strong();
        assert_eq!(status.get_caption(), "Wi-Fi Status");
        let connection = pairs(status.get_connection());
        assert!(connection.contains(&("SSID:".into(), "Home".into())), "{connection:?}");
        assert!(connection.contains(&("Speed:".into(), "866.7 Mbps".into())) && connection.contains(&("Signal Quality:".into(), "70%".into())));
        let details = pairs(status.get_details());
        assert!(details.contains(&("IPv4 Subnet Mask:".into(), "255.255.255.0".into())), "{details:?}");
        assert!(details.contains(&("IPv4 Default Gateway:".into(), "192.168.1.1".into())));
        assert!(ui.get_blocked(), "the Center waits for its dialog");
        save(status.window(), (400, 560), "status.png");
        press(status.window(), Key::Escape);
        assert!(state_of().status.is_none() && !ui.get_blocked());

        // Properties: the adapter, its profile and the two protocols.
        ui.invoke_adapter_properties(0);
        let props = state_of().props.as_ref().unwrap().window.clone_strong();
        assert_eq!((props.get_caption().as_str(), props.get_device().as_str()), ("Wi-Fi Properties", "mt7921e (wlan0)"));
        assert!(props.get_profile().contains("“Home”"));
        assert!(props.get_items().iter().all(|item| item.on));
        save(props.window(), (420, 520), "adapter-properties.png");

        // OK with nothing changed sends nothing.
        let before = calls().len();
        props.invoke_item_properties(0);
        let ip4 = state_of().ip.as_ref().unwrap().window.clone_strong();
        assert!(props.get_blocked());
        assert_eq!((ip4.get_mode(), ip4.get_dns_mode()), (0, 1), "the saved servers show as set by hand");
        assert_eq!(ip4.get_dns1_text(), "1.1.1.1");
        press(ip4.window(), Key::Return);
        assert!(state_of().ip.is_none());
        press(props.window(), Key::Return);
        assert!(state_of().props.is_none() && calls().len() == before, "{:?}", &calls()[before..]);

        // A static address: checked in the dialog, written into the profile, then reconnected.
        ui.invoke_adapter_properties(0);
        let props = state_of().props.as_ref().unwrap().window.clone_strong();
        props.invoke_item_properties(0);
        let ip4 = state_of().ip.as_ref().unwrap().window.clone_strong();
        ip4.set_mode(1);
        ip4.set_address(quad("192.168.1.50", false));
        ip4.set_mask(quad("255.0.255.0", false));
        ip4.set_gateway(quad("192.168.1.1", false));
        ip4.set_dns2(quad("9.9.9.9", false));
        ip4.invoke_ok();
        assert!(ip4.get_error().contains("contiguous"), "{}", ip4.get_error());
        ip4.set_mask(quad("255.255.255.0", false));
        ip4.set_validate(true);
        save(ip4.window(), (440, 600), "ipv4.png");
        ip4.invoke_advanced();
        let advanced = state_of().advanced.as_ref().unwrap().clone_strong();
        assert!(advanced.get_dns_enabled() && advanced.get_metric_auto());
        advanced.set_extra_dns("8.8.8.8, 8.8.4".into());
        advanced.set_search("home.arpa".into());
        advanced.set_metric_auto(false);
        advanced.set_metric("50".into());
        advanced.invoke_ok();
        assert!(advanced.get_error().contains("8.8.4"));
        advanced.set_extra_dns("8.8.8.8".into());
        save(advanced.window(), (420, 470), "ipv4-advanced.png");
        advanced.invoke_ok();
        assert!(state_of().advanced.is_none());
        ip4.invoke_ok();
        assert!(state_of().ip.is_none());

        // IPv6 the same way, with its prefix length and a link-local gateway.
        props.invoke_item_properties(1);
        let ip6 = state_of().ip.as_ref().unwrap().window.clone_strong();
        assert!(ip6.get_v6() && ip6.get_mode() == 0);
        ip6.set_mode(1);
        ip6.set_dns_mode(1); // as picking the static radio does
        ip6.set_address(quad("2001:db8::5", true));
        ip6.set_mask(quad("200", true));
        ip6.set_gateway(quad("fe80::1", true));
        ip6.invoke_ok();
        assert!(ip6.get_error().contains("1 to 128"));
        ip6.set_mask(quad("64", true));
        save(ip6.window(), (500, 520), "ipv6.png");
        ip6.invoke_ok();
        assert!(state_of().ip.is_none());

        let before = calls().len();
        props.invoke_ok();
        assert!(state_of().props.is_none());
        assert_eq!(calls()[before..], [format!("Update2 {home}"), format!("ActivateConnection {ROOT}")], "write, then reconnect");
        let saved = fake().profiles[&home].clone();
        let ip4 = ip::form(&saved, false);
        assert_eq!((ip4.method.as_str(), ip4.address.as_str(), ip4.mask.as_str(), ip4.gateway.as_str()), ("manual", "192.168.1.50", "255.255.255.0", "192.168.1.1"));
        assert_eq!(saved["ipv4"]["dns-data"].get::<Vec<String>>().unwrap(), ["1.1.1.1#cloudflare-dns.com", "9.9.9.9", "8.8.8.8"]);
        assert_eq!((ip4.search, ip4.metric), (vec!["home.arpa".to_string()], 50));
        let ip6 = ip::form(&saved, true);
        assert_eq!((ip6.method.as_str(), ip6.address.as_str(), ip6.mask.as_str(), ip6.gateway.as_str()), ("manual", "2001:db8::5", "64", "fe80::1"));

        // Validate settings upon exit: once reconnected, NetworkManager's check reports back.
        assert!(state_of().validating.is_some());
        // Ethernet/global connectivity can be good while this particular radio is limited.
        fake().set(ROOT, NAME, "Connectivity", 4u32.to_variant());
        fake().set(&wlan, DEVICE, "Ip4Connectivity", 3u32.to_variant());
        fake().set(&wlan, DEVICE, "Ip6Connectivity", 1u32.to_variant());
        wait_for_notice(&center);
        let notice = state_of().notice.as_ref().unwrap().0.clone_strong();
        assert_eq!(notice.get_heading(), "No Internet access");
        assert!(calls().contains(&format!("CheckConnectivity {ROOT}")));
        save(notice.window(), (400, 170), "validate.png");
        press(notice.window(), Key::Return);
        assert!(state_of().notice.is_none());

        // Reversing both toggles preserves both static protocol drafts, including DNS and gateway.
        ui.invoke_adapter_properties(0);
        let props = state_of().props.as_ref().unwrap().window.clone_strong();
        let initial = state_of().props.as_ref().unwrap().working.clone();
        for index in [0, 1] { props.invoke_toggle_item(index, false); props.invoke_toggle_item(index, true); }
        assert_eq!(state_of().props.as_ref().unwrap().working, initial);
        let before = calls().len();
        props.invoke_ok();
        assert!(!calls()[before..].iter().any(|s| s.starts_with("Update2")));

        // Unticking IPv6 turns it off; a refused write stays in the dialog with NetworkManager's words.
        ui.invoke_adapter_properties(0);
        let props = state_of().props.as_ref().unwrap().window.clone_strong();
        props.invoke_toggle_item(1, false);
        assert!(!props.get_items().row_data(1).unwrap().on);
        fake().fail = Some("Not authorized to modify connections.".into());
        props.invoke_ok();
        assert_eq!(props.get_error(), "Not authorized to modify connections.");
        props.invoke_ok();
        assert_eq!(ip::form(&fake().profiles[&home], true).method, "disabled");
        // A profile changed elsewhere meanwhile is not overwritten.
        ui.invoke_adapter_properties(0);
        let props = state_of().props.as_ref().unwrap().window.clone_strong();
        props.invoke_toggle_item(1, true);
        {
            let mut f = fake();
            let version = f.get(&home, PROFILE, "VersionId").get::<u64>().unwrap();
            f.set(&home, PROFILE, "VersionId", (version + 1).to_variant());
        }
        props.invoke_ok();
        assert!(props.get_error().contains("changed"), "{}", props.get_error());
        press(props.window(), Key::Escape);
        assert!(state_of().props.is_none());

        // Saved networks, in the order NetworkManager tries them.
        ui.set_page("wireless".into());
        center.refresh();
        let names = || ui.get_saved().iter().map(|row| row.name.to_string()).collect::<Vec<_>>();
        assert_eq!(names(), ["Cafe", "Home", "Office"]);
        {
            let mut f = fake();
            f.fail_at = Some(format!("Update2 {home}"));
            f.fail = Some("Permission denied".into());
        }
        ui.invoke_saved_move(2, -1);
        assert!(ui.get_feedback().contains("Saved 1 of 2") && ui.get_feedback().contains("Permission denied"), "{}", ui.get_feedback());
        let before = calls().len();
        ui.invoke_saved_move(2, -1);
        assert_eq!(names(), ["Cafe", "Office", "Home"]);
        assert_eq!(ui.get_current_saved(), 1, "the moved network stays selected");
        assert_eq!(calls().len() - before, 1, "retry writes only the remaining change");
        let before = calls().len();
        ui.invoke_saved_move(1, -1);
        assert_eq!(names(), ["Office", "Cafe", "Home"]);
        assert_eq!(calls().len() - before, 1, "one priority change moves Office to the top");
        let priority_of = |path: &str| priority(&fake().profiles[path]);
        assert!(priority_of(&office) > priority_of(&cafe) && priority_of(&cafe) > priority_of(&home));
        ui.invoke_saved_auto(0, false);
        assert!(!autoconnect(&fake().profiles[&office]) && !ui.get_saved().row_data(0).unwrap().auto);
        assert!(ui.get_saved().row_data(0).unwrap().detail.contains("Connects manually"));
        save(ui.window(), (920, 620), "center-wireless.png");

        // Remove asks first; Cancel keeps the network.
        ui.invoke_saved_remove(1);
        let notice = state_of().notice.as_ref().unwrap().0.clone_strong();
        assert!(notice.get_ask() && notice.get_heading() == "Remove “Cafe”?");
        press(notice.window(), Key::Escape);
        assert!(fake().profiles.contains_key(&cafe));
        ui.invoke_saved_remove(1);
        let notice = state_of().notice.as_ref().unwrap().0.clone_strong();
        notice.invoke_ok();
        assert!(!fake().profiles.contains_key(&cafe));
        assert_eq!(names(), ["Office", "Home"]);

        // Properties of a saved network, also as the chooser opens them.
        ui.invoke_saved_properties(0);
        let props = state_of().props.as_ref().unwrap().window.clone_strong();
        assert!(props.get_profile().contains("“Office”"));
        props.invoke_cancel();
        let home_id = state_of().snap.profile_id(&home).unwrap();
        center.show(Some(home_id));
        let props = state_of().props.as_ref().unwrap().window.clone_strong();
        assert!(props.get_profile().contains("“Home”"));
        assert_eq!(ui.get_current_saved(), 1);
        props.invoke_cancel();

        // A hidden network: checked, then added and connected like the chooser's prompt.
        ui.invoke_add_network();
        let add = state_of().add.as_ref().unwrap().clone_strong();
        add.set_name("Attic".into());
        add.set_key("short".into());
        add.invoke_ok();
        assert!(add.get_error().contains("8 to 63"));
        add.set_key("attic-password".into());
        save(add.window(), (470, 400), "add-hidden.png");
        add.invoke_ok();
        assert!(state_of().add.is_none());
        let attic = fake().profiles.values().find(|p| model::text(p, "connection", "id") == "Attic").cloned().unwrap();
        assert_eq!(attic["802-11-wireless"]["hidden"].get::<bool>(), Some(true));
        assert_eq!(model::text(&attic, "802-11-wireless-security", "psk"), "attic-password");
        assert!(calls().last().unwrap().starts_with("AddAndActivateConnection"));
        assert!(ui.get_feedback().contains("Attic"));
        center.refresh();
        assert!(ui.get_feedback().contains("Connected to “Attic”"));
        assert!(state_of().hidden.is_none());
        ui.invoke_add_network();
        let missing = state_of().add.as_ref().unwrap().clone_strong();
        missing.set_name("Absent hotspot".into());
        missing.set_security(0);
        missing.invoke_ok();
        let active = state_of().hidden.as_ref().unwrap().2.clone();
        fake().objects.remove(&active);
        center.refresh();
        assert!(ui.get_feedback().contains("Could not connect to “Absent hotspot”"));
        ui.invoke_add_network();
        let add = state_of().add.as_ref().unwrap().clone_strong();
        press(add.window(), Key::Escape);
        assert!(state_of().add.is_none() && !ui.get_blocked());

        // Troubleshoot problems runs the same check.
        fake().set(ROOT, NAME, "Connectivity", 4u32.to_variant());
        ui.set_page("home".into());
        ui.invoke_troubleshoot();
        wait_for_notice(&center);
        assert_eq!(state_of().notice.as_ref().unwrap().0.get_heading(), "Internet access is working");
        let notice = state_of().notice.as_ref().unwrap().0.clone_strong();
        notice.invoke_ok();

        fake().activate(&home, &wlan, &ap);
        center.refresh();
        ui.invoke_adapter_properties(0);
        let props = state_of().props.as_ref().unwrap().window.clone_strong();
        props.invoke_item_properties(0);
        let ip = state_of().ip.as_ref().unwrap().window.clone_strong();
        ip.set_validate(true);
        ip.invoke_ok();
        props.invoke_toggle_item(0, false);
        fake().fail_at = Some(format!("ActivateConnection {ROOT}"));
        fake().fail = Some("Authorization denied".into());
        let before = calls().len();
        props.invoke_ok();
        assert_eq!(state_of().notice.as_ref().unwrap().0.get_heading(), "Settings saved, reconnect failed");
        assert!(!calls()[before..].iter().any(|c| c.starts_with("CheckConnectivity")));
    }
}
