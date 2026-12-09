// SPDX-License-Identifier: GPL-2.0-or-later
//! DoroShell Wi-Fi & Network chooser, and with `--center` the Network and Sharing Center. A second
//! start presents the window it asks for in the process that is already running.
mod center;
mod chooser;
#[cfg(test)]
mod fake;
mod ip;
mod model;
mod nm;

use gio::glib::{self, prelude::*};
use slint::winit_030::WinitWindowAccessor;
use slint::ComponentHandle;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

slint::include_modules!();

const SERVICE: &str = "org.doroshell.NetworkChooser";
const OBJECT: &str = "/NetworkChooser";

fn home(path: &str) -> std::path::PathBuf {
    std::path::Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(path)
}

/// `key` of `[section]` in an INI file, as QSettings wrote it.
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            inside = name == section;
        } else if let Some((name, value)) = line.split_once('=').filter(|_| inside) {
            if name.trim() == key {
                return Some(value.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

/// Base, window, ink, edge, selection and accent colours of a DoroShell theme.
fn palette(name: &str) -> [u32; 6] {
    match name {
        "polar" => [0xf4fbff, 0xdceef9, 0x14324a, 0x7aa7c5, 0xa8d5f4, 0x28618d],
        "heretic" => [0x181818, 0x221a1a, 0xf2f2f2, 0x8b0000, 0xb91c1c, 0xef4444],
        "spring" => [0xfffdf0, 0xe6edd0, 0x243b23, 0x849b64, 0xc0d89c, 0x466e37],
        _ => [0xfff5fb, 0xf4dce9, 0x351329, 0xb9799e, 0xedafd2, 0x934369],
    }
}

fn style(theme: Theme) {
    let text = std::fs::read_to_string(home(".config/doroshell/theme.conf")).unwrap_or_default();
    let [base, window, ink, edge, selection, accent] =
        palette(&ini_value(&text, "Theme", "name").unwrap_or_default()).map(|rgb| slint::Color::from_argb_encoded(0xff00_0000 | rgb));
    theme.set_base(base);
    theme.set_window(window);
    theme.set_ink(ink);
    theme.set_edge(edge);
    theme.set_selection(selection);
    theme.set_accent(accent);
}

/// A themed icon from the LXQt icon theme, empty when the theme has none.
fn themed_icon(name: &str) -> slint::Image {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(Into::into).unwrap_or_else(|| home(".config"));
    let text = std::fs::read_to_string(config.join("lxqt/lxqt.conf")).unwrap_or_default();
    let theme = ini_value(&text, "General", "icon_theme").unwrap_or_else(|| "hicolor".into());
    let path = freedesktop_icons::lookup(name).with_size(32).with_theme(&theme).find();
    path.and_then(|path| slint::Image::load_from_path(&path).ok()).unwrap_or_default()
}

fn bus_call(bus: &gio::DBusConnection, name: &str, path: &str, interface: &str, method: &str, body: Option<glib::Variant>) -> Result<glib::Variant, glib::Error> {
    bus.call_sync(Some(name), path, interface, method, body.as_ref(), None, gio::DBusCallFlags::NONE, 5000, gio::Cancellable::NONE)
}

/// Claims the single-instance name. `Some(code)`: the running instance was asked to show the
/// window, through `method` ("Present" for the chooser, "Center").
fn single_instance(bus: &gio::DBusConnection, method: &str) -> Option<ExitCode> {
    const DO_NOT_QUEUE: u32 = 4;
    let reply = bus_call(bus, "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName", Some((SERVICE, DO_NOT_QUEUE).to_variant()));
    // 1: now the owner, 4: already the owner.
    if matches!(reply.ok()?.child_value(0).get::<u32>(), Some(1 | 4)) {
        return None;
    }
    Some(match bus_call(bus, SERVICE, OBJECT, SERVICE, method, None) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Unable to open the running network chooser: {}", error.message());
            ExitCode::FAILURE
        }
    })
}

fn present(ui: &Network) {
    let _ = ui.show();
    ui.window().with_winit_window(|window| {
        window.set_minimized(false);
        window.focus_window();
    });
}

fn main() -> ExitCode {
    let method = if std::env::args().skip(1).any(|arg| arg == "--center") { "Center" } else { "Present" };
    // Software rendering: no GL context to create, and no dependence on a GPU or compositor.
    let backend = slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into());
    // Dialogs get the dialog window type, so the window manager draws them as dialogs.
    let backend = backend.with_winit_window_attributes_hook(|attributes| {
        use slint::winit_030::winit::platform::x11::{WindowAttributesExtX11, WindowType};
        match center::DIALOG.with(std::cell::Cell::get) {
            true => attributes.with_x11_window_type(vec![WindowType::Dialog]),
            false => attributes,
        }
    });
    if let Err(error) = backend.select() {
        eprintln!("doroshell-network: {error}");
        return ExitCode::FAILURE;
    }
    let session = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok();
    if let Some(code) = session.as_ref().and_then(|bus| single_instance(bus, method)) {
        return code;
    }
    let system = match gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(error) => {
            let failure = Failure::new().unwrap();
            style(failure.global::<Theme>());
            failure.set_message(error.message().into());
            failure.on_dismiss(|| drop(slint::quit_event_loop()));
            let _ = failure.run();
            return ExitCode::FAILURE;
        }
    };

    let ui = Network::new().unwrap();
    style(ui.global::<Theme>());
    ui.set_window_icon(themed_icon("network-workgroup"));
    ui.set_wire_icon(themed_icon("video-display"));
    let network = nm::Nm::new(system.clone());
    let center = center::Center::new(nm::Nm::new(system), {
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                present(&ui);
            }
        }
    });
    // One queued refresh at a time, however many signals arrive.
    let (queued, weak, center_window) = (Arc::new(AtomicBool::new(false)), ui.as_weak(), center.window().as_weak());
    network.watch(move || {
        if !queued.swap(true, Ordering::SeqCst) {
            let (queued, center_window) = (queued.clone(), center_window.clone());
            let _ = weak.upgrade_in_event_loop(move |ui| {
                queued.store(false, Ordering::SeqCst);
                ui.invoke_refresh();
                if let Some(center) = center_window.upgrade() {
                    center.invoke_refresh();
                }
            });
        }
    });
    let _chooser = chooser::Chooser::new(&ui, network, {
        let center = center.clone();
        move |profile| center.show(profile)
    });

    if let Some(bus) = &session {
        bus.set_exit_on_close(false);
        let (weak, center_window) = (ui.as_weak(), center.window().as_weak());
        bus.add_filter(move |bus, message, incoming| {
            let member = message.member();
            let ours = incoming
                && message.message_type() == gio::DBusMessageType::MethodCall
                && message.path().as_deref() == Some(OBJECT)
                && matches!(member.as_deref(), Some("Present" | "Center"));
            if !ours {
                return Some(message.clone());
            }
            let _ = bus.send_message(&message.new_method_reply(), gio::DBusSendMessageFlags::NONE);
            if member.as_deref() == Some("Center") {
                let _ = center_window.upgrade_in_event_loop(|center| center.invoke_show_center());
            } else {
                let _ = weak.upgrade_in_event_loop(|ui| present(&ui));
            }
            None
        });
    }
    if method == "Center" {
        center.show(None);
    } else {
        present(&ui);
    }
    // Runs until the last window closes.
    match slint::run_event_loop() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("doroshell-network: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{SEC_PSK, SEC_SAE};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, WindowAdapter, WindowEvent};
    use slint::Model;
    use std::rc::Rc;

    #[test]
    fn theme_file() {
        assert_eq!(ini_value("[Other]\nname=x\n[Theme]\nname = polar\n", "Theme", "name").as_deref(), Some("polar"));
        assert_eq!(ini_value("name=polar\n", "Theme", "name"), None);
        assert_eq!(palette("polar")[2], 0x14324a);
        assert_eq!(palette("unknown"), palette("windows"));
    }

    fn demo(state: &mut fake::Fake) -> (String, String) {
        let wlan = state.add_wifi("wlan0", 0x40 | 0x20 | 0x8);
        state.add_ap(&wlan, "Phone hotspot", 85, SEC_PSK);
        state.add_ap(&wlan, "Cafe", 40, 0);
        state.add_ap(&wlan, "Home", 62, SEC_PSK | SEC_SAE);
        let eth = state.add_ethernet("eth0", true);
        (wlan, eth)
    }

    /// Serves the fake on the bus named by DBUS_SYSTEM_BUS_ADDRESS until killed, for trying the
    /// real binary by hand: `cargo test -p doroshell-network serve_fake -- --ignored`.
    #[test]
    #[ignore]
    fn serve_fake_networkmanager() {
        let (_bus, state) = fake::serve(&std::env::var("DBUS_SYSTEM_BUS_ADDRESS").expect("a private bus address"));
        demo(&mut state.lock().unwrap());
        loop {
            std::thread::park();
        }
    }

    struct Headless(Rc<MinimalSoftwareWindow>);
    impl slint::platform::Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    fn press(ui: &Network, text: impl Into<slint::SharedString>) {
        let text = text.into();
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    }

    fn save(window: &MinimalSoftwareWindow, name: &str) {
        let (width, height) = (455usize, 450usize);
        let mut buffer = vec![slint::Rgb8Pixel::default(); width * height];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width);
        });
        let bytes: Vec<u8> = buffer.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        let dir = std::env::var_os("DOROSHELL_NETWORK_PNG_DIR").map(Into::into).unwrap_or_else(std::env::temp_dir);
        image::RgbImage::from_raw(width as u32, height as u32, bytes).unwrap().save(dir.join(name)).unwrap();
    }

    /// The chooser against a fake NetworkManager on a private bus. One test: a process can
    /// install only one Slint platform. Covers the cases of native/network/chooser_test.cpp.
    #[test]
    fn chooser_on_private_bus() {
        let bus = fake::Bus::start();
        let (server, state) = fake::serve(&bus.address);
        let (wlan, _eth) = demo(&mut state.lock().unwrap());
        let fake = || state.lock().unwrap();
        let psk = |f: &fake::Fake, path: &str| model::text(&f.profiles[path], "802-11-wireless-security", "psk");

        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let ui = Network::new().unwrap();
        let centers = Rc::new(std::cell::RefCell::new(Vec::new()));
        let chooser = chooser::Chooser::new(&ui, nm::Nm::new(fake::connect(&bus.address)), {
            let centers = centers.clone();
            move |profile| centers.borrow_mut().push(profile)
        });
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(455, 450));
        let wifi = |index: usize| ui.get_wifi().row_data(index).unwrap();
        let menu = || ui.get_menu().iter().map(|entry| entry.text.to_string()).collect::<Vec<_>>();

        // Listing: strongest first, lock on secured networks, Ethernet with its cable state.
        assert_eq!(ui.get_wifi().row_count(), 3);
        assert!(wifi(0).text.starts_with("Phone hotspot") && wifi(0).text.ends_with("Secured"), "{}", wifi(0).text);
        assert_eq!(wifi(0).label, "Phone hotspot, Secured, Signal 85%");
        assert_eq!(wifi(2).text, "Cafe    Open");
        let wire = ui.get_wires().row_data(0).unwrap();
        assert_eq!((wire.name.as_str(), wire.state.as_str(), wire.action.as_str(), wire.enabled), ("Ethernet", "Disconnected", "Connect", true));
        assert!(!ui.get_join_enabled() && ui.get_radio_on() && ui.get_scan_enabled());
        assert_eq!(ui.get_extras().row_data(0).unwrap(), "Create hotspot…");
        save(&window, "list.png");

        // Joining a secured network asks for its password; the button waits for a valid one.
        press(&ui, Key::DownArrow);
        assert_eq!(ui.get_current_wifi(), 0);
        assert!(ui.get_join_enabled() && ui.get_join_text() == "Connect" && !ui.get_change_visible());
        ui.invoke_join();
        assert_eq!(ui.get_dialog(), "password");
        assert_eq!((ui.get_dialog_heading().as_str(), ui.get_dialog_ok().as_str()), ("Phone hotspot", "Connect"));
        assert!(!ui.get_dialog_ok_enabled() && !ui.get_dialog_show());
        for c in "short".chars() {
            press(&ui, c); // the password field has the keyboard focus
        }
        assert_eq!(ui.get_dialog_secret(), "short");
        assert!(!ui.get_dialog_ok_enabled());
        ui.set_dialog_secret("fixture-password".into());
        ui.invoke_dialog_edited();
        assert!(ui.get_dialog_ok_enabled());
        save(&window, "password.png");
        press(&ui, Key::Return);
        assert_eq!((ui.get_dialog().as_str(), ui.get_dialog_secret().as_str(), ui.get_feedback().as_str()), ("", "", ""));
        let original = {
            let f = fake();
            assert_eq!(f.actives().len(), 1);
            let path = f.profiles.keys().next().unwrap().clone();
            assert_eq!(model::text(&f.profiles[&path], "connection", "id"), "Phone hotspot");
            assert_eq!(psk(&f, &path), "fixture-password");
            path
        };
        assert!(wifi(0).text.contains("Connected") && ui.get_join_text() == "Disconnect" && ui.get_change_visible());

        // The row's menu offers the saved profile's actions.
        ui.invoke_menu_wifi(0, 20.0, 150.0);
        assert!(ui.get_menu_open());
        assert_eq!(menu(), ["Disconnect", "Change password…", "Forget saved network…"]);
        save(&window, "menu.png");

        // A profile replaced while the Forget question is open is not deleted.
        ui.set_menu_open(false);
        ui.invoke_menu_pick(2);
        assert_eq!(ui.get_dialog(), "forget");
        assert!(ui.get_dialog_text().ends_with("This connection is currently active."), "{}", ui.get_dialog_text());
        let replacement = {
            let mut f = fake();
            f.remove_profile(&original);
            f.add_profile(&wlan, model::wifi_profile(b"Phone hotspot", "wpa-psk", false).unwrap())
        };
        ui.invoke_dialog_accept();
        assert!(ui.get_feedback().contains("network changed"));
        assert_eq!(fake().profiles.keys().collect::<Vec<_>>(), [&replacement]);

        // Change password rewrites the saved profile and reconnects with it.
        ui.invoke_menu_wifi(0, 20.0, 150.0);
        ui.invoke_menu_pick(1);
        assert_eq!((ui.get_dialog().as_str(), ui.get_dialog_ok().as_str()), ("password", "Save and connect"));
        ui.set_dialog_secret("second-password".into());
        ui.invoke_dialog_accept();
        assert_eq!(psk(&fake(), &replacement), "second-password");
        assert!(fake().calls.iter().any(|call| call.starts_with("Update2")) && fake().calls.last().unwrap().starts_with("ActivateConnection"));

        // Forget, confirmed with nothing changed, deletes it.
        ui.invoke_menu_wifi(0, 20.0, 150.0);
        ui.invoke_menu_pick(2);
        save(&window, "forget.png");
        press(&ui, Key::Return); // Cancel is the default button
        assert_eq!((ui.get_dialog().as_str(), fake().profiles.len()), ("", 1));
        ui.invoke_menu_wifi(0, 20.0, 150.0);
        ui.invoke_menu_pick(2);
        save(&window, "forget2.png");
        press(&ui, Key::Tab);
        press(&ui, Key::Return);
        assert!(fake().profiles.is_empty());

        // Disconnect, and NetworkManager's own error text when a call fails.
        ui.set_current_wifi(0);
        ui.invoke_select_wifi();
        assert_eq!(ui.get_join_text(), "Disconnect");
        fake().fail = Some("Not authorized to control networking.".into());
        ui.invoke_join();
        assert_eq!(ui.get_feedback(), "Not authorized to control networking.");
        ui.invoke_join();
        assert!(fake().actives().is_empty() && ui.get_feedback().is_empty());

        // An open network joins from the keyboard without a prompt.
        press(&ui, Key::DownArrow);
        press(&ui, Key::DownArrow);
        assert_eq!(ui.get_current_wifi(), 2);
        press(&ui, Key::Return);
        assert_eq!(ui.get_dialog(), "");
        assert!(wifi(0).text.starts_with("Cafe    Connected"), "{}", wifi(0).text);
        assert_eq!(ui.get_current_wifi(), 0, "the selection follows its network");

        // Ethernet: the row button connects and then offers Disconnect.
        ui.invoke_wire_action(0);
        let wire = ui.get_wires().row_data(0).unwrap();
        assert_eq!((wire.state.as_str(), wire.action.as_str()), ("Connected · Wired connection", "Disconnect"));
        ui.invoke_menu_wire(0, 20.0, 40.0);
        assert_eq!(menu(), ["Disconnect"]);
        ui.set_menu_open(false);

        // Rescan and the Wi-Fi switch.
        ui.invoke_rescan();
        assert_eq!(fake().calls.last().unwrap(), &format!("RequestScan {wlan}"));
        ui.invoke_toggle_radio(false);
        assert_eq!((ui.get_wifi().row_count(), ui.get_wifi_placeholder().as_str()), (0, "Wi-Fi is off."));
        assert!(!ui.get_scan_enabled() && !ui.get_radio_on());
        ui.invoke_toggle_radio(true);
        assert_eq!(ui.get_wifi().row_count(), 3);

        // Hotspot: a generated password, then a profile in access-point mode with a Disconnect link.
        ui.invoke_extra(0);
        assert_eq!(ui.get_dialog(), "hotspot");
        assert!(ui.get_dialog_secret().len() == 16 && ui.get_dialog_ok_enabled());
        ui.set_dialog_secret("short".into());
        ui.invoke_dialog_edited();
        assert!(!ui.get_dialog_ok_enabled());
        ui.set_dialog_secret("hotspot-password".into());
        save(&window, "hotspot.png");
        ui.invoke_dialog_accept();
        assert!(fake().profiles.values().any(|p| model::text(p, "802-11-wireless", "mode") == "ap"));
        assert_eq!(ui.get_extras().row_data(1).unwrap(), "Disconnect My hotspot");
        ui.invoke_extra(1);
        assert_eq!(fake().actives().len(), 1, "only Ethernet stays connected");

        // Hidden network: name, security and password make a hidden profile.
        ui.invoke_hidden();
        assert_eq!(ui.get_dialog(), "hidden");
        ui.set_dialog_name("Attic".into());
        ui.set_dialog_secret("attic-password".into());
        ui.invoke_dialog_edited();
        assert!(ui.get_dialog_ok_enabled());
        save(&window, "hidden.png");
        ui.invoke_dialog_accept();
        assert!(fake().profiles.values().any(|p| model::text(p, "connection", "id") == "Attic" && p["802-11-wireless"]["hidden"].get() == Some(true)));

        // Advanced settings opens the Network and Sharing Center, not nm-connection-editor.
        ui.invoke_advanced();
        assert_eq!(*centers.borrow(), [None]);
        // A saved profile the password prompt cannot rewrite opens its properties there instead.
        let enterprise = {
            let mut settings = model::wifi_profile(b"Home", "wpa-psk", false).unwrap();
            settings.insert("802-1x".into(), Default::default());
            fake().add_profile(&wlan, settings)
        };
        chooser.refresh();
        let home = (0..ui.get_wifi().row_count()).find(|i| wifi(*i).text.starts_with("Home")).unwrap();
        ui.invoke_menu_wifi(home as i32, 20.0, 150.0);
        assert_eq!(menu()[1], "Change password…");
        ui.invoke_menu_pick(1);
        assert_eq!(centers.borrow().last().unwrap().as_ref().map(|id| id.path.as_str()), Some(enterprise.as_str()));
        assert!(ui.get_feedback().contains("Network and Sharing Center"));

        // Escape closes a prompt without acting; NetworkManager going away empties the lists.
        ui.invoke_hidden();
        press(&ui, Key::Escape);
        assert_eq!(ui.get_dialog(), "");
        server.close_sync(gio::Cancellable::NONE).unwrap();
        chooser.refresh();
        assert_eq!(ui.get_wifi_placeholder(), "NetworkManager is not running.");
    }
}
