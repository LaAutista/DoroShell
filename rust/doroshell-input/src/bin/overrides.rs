// SPDX-License-Identifier: GPL-2.0-or-later
//! doroshell-input-overrides: choose, per mouse or touchpad, what the session helper keeps switched off.
use doroshell_input::diagnostic::Configuration;
use doroshell_input::preferences::*;
use doroshell_input::xinput::XInput;
use gio::prelude::*;
use serde_json::json;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;

slint::include_modules!();

struct Page {
    store: Preferences,
    /// A fresh connection per action, so the page never holds the X server between clicks.
    backend: Box<dyn Fn() -> Result<Box<dyn Backend>>>,
    snapshot: Saved,
    inputs: Vec<Device>,
    configuration: Configuration,
}

fn selected<'a>(ui: &Overrides, page: &'a Page) -> Option<&'a Device> {
    usize::try_from(ui.get_current_device()).ok().and_then(|position| page.inputs.get(position))
}

fn select_device(ui: &Overrides, page: &Page) {
    let Some(d) = selected(ui, page) else {
        ui.set_option_enabled(false);
        ui.set_apply_enabled(false);
        ui.set_evidence_visible(false);
        return;
    };
    let cap = capability(d);
    let managed = page.snapshot.data["rules"][&d.key]["enabled"] == true;
    ui.set_option_enabled(cap.is_some());
    ui.set_apply_enabled(cap.is_some());
    ui.set_option_checked(managed);
    ui.set_option_text(if d.kind == "touchpad" { "Disable touchpad" } else { "Disable acceleration" }.into());
    let observed = match &cap {
        None => "not exposed",
        Some(cap) if d.get(&cap.property)["values"] != cap.values => "enabled / other profile",
        Some(_) if d.kind == "touchpad" => "touchpad disabled",
        Some(cap) if cap.property == LIBINPUT_PROP => "libinput flat profile (no acceleration)",
        Some(_) => "profile -1 (no velocity-dependent acceleration)",
    };
    ui.set_status(format!("User preference: {}. Observed property: {observed}. Driver properties: {}.", if managed { "disable" } else { "unmanaged" }, d.driver).into());
    ui.set_evidence_visible(d.kind == "mouse");
    if d.kind == "mouse" {
        ui.set_evidence(page.configuration.describe(d, cap.is_some()).into());
    }
}

fn inspect(ui: &Overrides, page: &mut Page) {
    let loaded = (|| -> Result<()> {
        page.snapshot = page.store.read()?;
        page.inputs = (page.backend)()?.devices()?;
        page.configuration = Configuration::read_system();
        Ok(())
    })();
    if let Err(error) = loaded {
        ui.set_apply_enabled(false);
        ui.set_option_enabled(false);
        ui.set_evidence_visible(false);
        ui.set_status(error.to_string().into());
        return;
    }
    let names: Vec<SharedString> = page.inputs.iter().map(|d| format!("{} — {}", d.name, d.kind).into()).collect();
    ui.set_devices(ModelRc::from(Rc::new(VecModel::from(names))));
    ui.set_current_device(if page.inputs.is_empty() { -1 } else { 0 });
    select_device(ui, page);
    if page.inputs.is_empty() {
        ui.set_status("No identified input devices available.".into());
    }
}

fn save(ui: &Overrides, page: &mut Page, stop: bool) {
    let saved = (|| -> Result<Option<Vec<String>>> {
        let mut edit = Edit::default();
        if stop {
            edit.stop = true;
            edit.revision = page.store.read()?.revision();
        } else {
            let Some(d) = selected(ui, page) else { return Ok(None) };
            let Some(cap) = capability(d) else { return Ok(None) };
            edit.key = d.key.clone();
            edit.rule = json!({"name": d.name, "enabled": ui.get_option_checked(), "action": cap.action});
            edit.revision = page.snapshot.revision();
        }
        let (messages, _) = page.store.run(&mut *(page.backend)()?, &edit)?;
        if Preferences::needed(&page.store.read()?.data) {
            page.store.start_watcher()?;
        }
        Ok(Some(messages))
    })();
    match saved {
        Ok(Some(messages)) => {
            inspect(ui, page);
            ui.set_status(messages.join("\n").into());
        }
        Ok(None) => {}
        Err(error) => ui.set_status(error.to_string().into()),
    }
}

/// The combined LXQt dialog, found and launched through GIO.
fn native_dialog() -> Option<gio::AppInfo> {
    gio::AppInfo::all().into_iter().find(|app| app.id().as_deref() == Some("lxqt-config-input.desktop"))
}

fn wire(ui: &Overrides, page: Page) {
    let page = Rc::new(RefCell::new(page));
    let (weak, state) = (ui.as_weak(), page.clone());
    ui.on_refresh(move || inspect(&weak.unwrap(), &mut state.borrow_mut()));
    let (weak, state) = (ui.as_weak(), page.clone());
    ui.on_apply(move || save(&weak.unwrap(), &mut state.borrow_mut(), false));
    let (weak, state) = (ui.as_weak(), page.clone());
    ui.on_restore(move || save(&weak.unwrap(), &mut state.borrow_mut(), true));
    let (weak, state) = (ui.as_weak(), page);
    ui.on_device_selected(move || select_device(&weak.unwrap(), &state.borrow()));
}

fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select()?;
    let ui = Overrides::new()?;
    let helper = std::env::current_exe()?.with_file_name("doroshell-input-preferences").display().to_string();
    let store = Preferences::new(&std::env::var("HOME").unwrap_or_default(), &helper).map_err(|e| e.to_string())?;
    let backend = Box::new(|| XInput::new().map(|x| Box::new(x) as Box<dyn Backend>));
    wire(&ui, Page { snapshot: Saved { raw: None, data: json!({}) }, store, backend, inputs: Vec::new(), configuration: Configuration::default() });
    let native = native_dialog();
    ui.set_native_available(native.is_some());
    let weak = ui.as_weak();
    ui.on_open_native(move || {
        if let Some(Err(error)) = native.as_ref().map(|app| app.launch(&[], gio::AppLaunchContext::NONE)) {
            weak.unwrap().set_status(error.to_string().into());
        }
    });
    ui.run()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use doroshell_input::fake::{mouse, Fake};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::WindowAdapter;
    use slint::Model;

    struct Headless(Rc<MinimalSoftwareWindow>);
    impl slint::platform::Platform for Headless {
        fn create_window_adapter(&self) -> std::result::Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    /// One test: a process can install only one Slint platform.
    #[test]
    fn refresh_save_restore_and_rendering() {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().display().to_string();
        let mut pad = mouse();
        pad.key = "b".repeat(64);
        pad.name = "Pad".into();
        pad.kind = "touchpad".into();
        pad.usable_mouse = false;
        let fake = Rc::new(RefCell::new(Fake::new(vec![mouse(), pad])));
        let devices = fake.clone();
        let ui = Overrides::new().unwrap();
        // /usr/bin/true stands in for the session helper the page starts after saving.
        let page = Page {
            store: Preferences::new(&home_path, "/usr/bin/true").unwrap(),
            backend: Box::new(move || Ok(Box::new(devices.clone()) as Box<dyn Backend>)),
            snapshot: Saved { raw: None, data: json!({}) },
            inputs: Vec::new(),
            configuration: Configuration::default(),
        };
        wire(&ui, page);
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(440, 520));
        assert_eq!(ui.get_status(), "Choose Refresh to inspect devices.");
        assert!(!ui.get_apply_enabled() && !ui.get_option_enabled());

        ui.invoke_refresh();
        let names: Vec<String> = ui.get_devices().iter().map(Into::into).collect();
        assert_eq!(names, ["Mouse — mouse", "Pad — touchpad"]);
        assert_eq!(ui.get_option_text(), "Disable acceleration");
        assert!(ui.get_apply_enabled() && !ui.get_option_checked() && ui.get_evidence_visible());
        assert!(ui.get_status().contains("User preference: unmanaged. Observed property: enabled / other profile. Driver properties: libinput."));
        assert!(ui.get_evidence().starts_with("Runtime acceleration-profile control: available."));

        ui.set_option_checked(true);
        ui.invoke_apply();
        assert_eq!(ui.get_status(), "Mouse: applied and read back.");
        assert_eq!(fake.borrow().list[0].get(LIBINPUT_PROP)["values"], json!([0, 1, 0]));
        assert!(ui.get_option_checked(), "the saved choice is shown after the reload");
        let saved = std::fs::read_to_string(home.path().join(".config/doroshell/input-preferences.json")).unwrap();
        assert!(saved.contains(r#""rules":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{"action":"acceleration","enabled":true,"name":"Mouse"}}"#), "{saved}");
        assert!(home.path().join(".config/autostart/doroshell-input.desktop").exists());

        // Render what the user would see and keep it for inspection.
        ui.invoke_refresh();
        let (width, height) = (440usize, 520usize);
        let mut buffer = vec![slint::Rgb8Pixel::default(); width * height];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width);
        });
        assert!(buffer[height / 2 * width + 3].r > 240, "page is light Doro pink");
        let bytes: Vec<u8> = buffer.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        let out = std::env::var("DOROSHELL_INPUT_PNG").unwrap_or_else(|_| home.path().join("overrides.png").display().to_string());
        image::RgbImage::from_raw(width as u32, height as u32, bytes).unwrap().save(&out).unwrap();

        // The touchpad may be disabled only while an identified mouse stays usable; then everything is restored.
        ui.set_current_device(1);
        ui.invoke_device_selected();
        assert_eq!(ui.get_option_text(), "Disable touchpad");
        assert!(!ui.get_evidence_visible());
        ui.set_option_checked(true);
        ui.invoke_apply();
        assert_eq!(fake.borrow().list[1].get(ENABLED_PROP)["values"], json!([0]));
        ui.invoke_restore();
        assert_eq!(ui.get_status(), "Mouse: prior property restored.\nPad: prior property restored.");
        assert_eq!(fake.borrow().list[0].get(LIBINPUT_PROP)["values"], json!([0, 0, 1]));
        assert_eq!(fake.borrow().list[1].get(ENABLED_PROP)["values"], json!([1]));
        assert!(!home.path().join(".config/autostart/doroshell-input.desktop").exists());
    }
}
