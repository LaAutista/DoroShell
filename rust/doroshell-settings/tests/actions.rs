// SPDX-License-Identifier: GPL-2.0-or-later
//! Port of native/settings/test.cpp: drive the hub headless and check which program gets which arguments.
//! Under a sibling's name this binary is the fake sibling: it records its arguments and exits.
use doroshell_settings::{wire, Entry, Hub};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{EventLoopProxy, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, EventLoopError, Model};
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send>;

struct Queue(Sender<Job>);
impl EventLoopProxy for Queue {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }
    fn invoke_from_event_loop(&self, event: Job) -> Result<(), EventLoopError> {
        self.0.send(event).map_err(|_| EventLoopError::EventLoopTerminated)
    }
}

struct Headless(Rc<MinimalSoftwareWindow>, Sender<Job>);
impl slint::platform::Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        Some(Box::new(Queue(self.1.clone())))
    }
}

/// Run what helper threads sent to the UI thread until `done`, for five seconds at most.
fn wait(jobs: &Receiver<Job>, what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        while let Ok(job) = jobs.try_recv() {
            job();
        }
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("{what}");
}

fn entry(ui: &Hub, label: &str) -> Entry {
    ui.get_pages().iter().flat_map(|page| page.iter().collect::<Vec<_>>()).find(|entry| entry.label == label).unwrap_or_else(|| panic!("Missing control: {label}"))
}

fn main() {
    let name = std::env::args().next().and_then(|path| Some(Path::new(&path).file_name()?.to_str()?.to_string())).unwrap_or_default();
    if name.starts_with("doroshell-") || ["lxqt-config-input", "pcmanfm-qt", "choose-defaults"].contains(&name.as_str()) {
        let Some(log) = std::env::var_os("DOROSHELL_FIXTURE_LOG") else { std::process::exit(2) };
        let args: Vec<String> = std::env::args().skip(1).collect();
        std::fs::write(Path::new(&log).join(&name), args.join("|") + "\n").expect("write fixture");
        println!("{}", if args == ["--status"] { r#"{"preset":"heretic","managed":true}"# } else { "Fixture finished" });
        return;
    }

    let temp = std::env::temp_dir().join(format!("doroshell-settings-actions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    let (bin, applications) = (temp.join("bin"), temp.join("share/applications"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&applications).unwrap();
    for (key, value) in [
        ("DOROSHELL_FIXTURE_LOG", temp.clone()),
        ("HOME", temp.clone()),
        ("XDG_DATA_HOME", temp.join("share")),
        ("XDG_DATA_DIRS", temp.join("empty")),
        ("XDG_CONFIG_HOME", temp.join("config")),
    ] {
        std::env::set_var(key, value);
    }
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/absent", temp.display()));
    let this = std::env::current_exe().unwrap();
    for name in ["doroshell-start", "doroshell-theme", "doroshell-cursor", "doroshell-portable", "doroshell-input-overrides", "doroshell-config-input", "pcmanfm-qt", "choose-defaults"] {
        std::os::unix::fs::symlink(&this, bin.join(name)).expect("fixture binary");
    }
    std::fs::write(
        applications.join("lxqt-config-file-associations.desktop"),
        format!("[Desktop Entry]\nType=Application\nName=Choose defaults\nExec=\"{}\" --defaults\n", bin.join("choose-defaults").display()),
    )
    .unwrap();
    let logged = |name: &str| std::fs::read_to_string(temp.join(name)).unwrap_or_default();

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let (sender, jobs) = channel();
    slint::platform::set_platform(Box::new(Headless(window.clone(), sender))).unwrap();
    let ui = Hub::new().unwrap();
    wire(&ui, &bin);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(570, 380));
    let click = |label: &str| {
        let entry = entry(&ui, label);
        assert!(entry.enabled, "{label} is enabled");
        ui.invoke_activate(entry.id);
    };

    click("Edit folder links…");
    wait(&jobs, "start preferences action", || logged("doroshell-start") == "--settings\n");
    click("Portable Start preferences…");
    wait(&jobs, "portable settings action", || logged("doroshell-portable") == "\n");
    ui.invoke_select(1);
    click("Advanced display controls…");
    wait(&jobs, "advanced preferences action", || logged("pcmanfm-qt") == "--profile|lxqt|--desktop-pref=advanced\n");
    ui.invoke_select(2);
    click("Mouse and Touchpad settings…");
    wait(&jobs, "native input action", || logged("doroshell-config-input") == "\n");
    ui.invoke_select(3);
    assert!(!entry(&ui, "Wi-Fi & Network…").enabled, "missing native component disabled");
    click("Choose default applications…");
    wait(&jobs, "GIO default application selector action", || logged("choose-defaults") == "--defaults\n");
    assert_eq!(ui.get_error(), "", "no launch failure reported");

    // Opening the Appearance tab asks doroshell-theme which preset is active.
    ui.invoke_select(4);
    wait(&jobs, "theme status selected actual preset", || !ui.get_busy() && ui.get_preset() == 2);
    assert_eq!(logged("doroshell-theme"), "--status\n");
    assert_eq!(ui.get_theme_status(), "Current DoroShell theme: Heretic Doro");
    ui.set_preset(1);
    for (operation, expected) in [("--plan", "--plan|polar\n"), ("--apply", "--apply|polar\n"), ("--restore", "--restore\n")] {
        ui.invoke_theme(operation.into());
        assert!(ui.get_busy());
        ui.window().dispatch_event(WindowEvent::CloseRequested);
        ui.invoke_close_hub();
        assert!(ui.window().is_visible(), "operation runs to completion before closing");
        wait(&jobs, "theme action", || !ui.get_busy() && logged("doroshell-theme") == expected && ui.get_theme_status() == "Fixture finished");
    }

    ui.invoke_select(5);
    ui.set_source(1);
    ui.set_pink(true);
    for (operation, expected) in [("--plan", "--plan|--asset|gif|--pink-pointer\n"), ("--apply", "--apply|--asset|gif|--pink-pointer\n"), ("--rollback", "--rollback\n")] {
        ui.invoke_cursor(operation.into());
        wait(&jobs, "cursor settings action", || !ui.get_busy() && logged("doroshell-cursor") == expected);
    }
    // The custom source refuses to run without a file, and the chooser fills the field.
    ui.set_source(2);
    ui.invoke_cursor("--apply".into());
    assert_eq!(ui.get_cursor_status(), "Choose an animation file first.");
    std::fs::write(temp.join("spin.gif"), "x").unwrap();
    ui.invoke_browse();
    assert!(ui.get_choosing());
    let row = ui.get_chooser_items().iter().position(|item| item.name == "spin.gif").expect("chooser lists the animation");
    ui.invoke_pick(row as i32);
    assert!(!ui.get_choosing());
    ui.invoke_cursor("--plan".into());
    let expected = format!("--plan|--image|{}|--pink-pointer\n", temp.join("spin.gif").display());
    wait(&jobs, "custom cursor action", || !ui.get_busy() && logged("doroshell-cursor") == expected);

    // The window draws in Doro pink with a light page.
    let (width, height) = (570usize, 380usize);
    let mut buffer = vec![slint::Rgb8Pixel::default(); width * height];
    window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, width);
    });
    let pixel = |x: usize, y: usize| buffer[y * width + x];
    assert!(pixel(3, 200).r > pixel(3, 200).g + 40, "frame is Doro pink");
    assert!(pixel(40, 320).r > 230 && pixel(40, 320).b > 200, "page is light");

    ui.window().dispatch_event(WindowEvent::CloseRequested);
    assert!(!ui.window().is_visible(), "finished hub closes");
    let _ = std::fs::remove_dir_all(&temp);
    println!("actions: ok");
}
