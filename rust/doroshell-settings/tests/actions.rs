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

const PALETTES: &str = concat!(
    r##"{"windows":{"base":"#fff5fb","window":"#f4dce9","ink":"#351329","muted":"#715064","accent":"#934369","selection":"#edafd2","side":"#773353","edge":"#b9799e"},"##,
    r##""polar":{"base":"#f4fbff","window":"#dceef9","ink":"#14324a","muted":"#46647a","accent":"#28618d","selection":"#a8d5f4","side":"#244f73","edge":"#7aa7c5"},"##,
    r##""heretic":{"base":"#181818","window":"#221a1a","ink":"#f2f2f2","muted":"#b4b4b4","accent":"#ef4444","selection":"#b91c1c","side":"#260000","edge":"#8b0000"},"##,
    r##""spring":{"base":"#fffdf0","window":"#e6edd0","ink":"#243b23","muted":"#53694d","accent":"#466e37","selection":"#c0d89c","side":"#3c5a30","edge":"#849b64"}}"##
);

fn entry(ui: &Hub, label: &str) -> Entry {
    ui.get_pages().iter().flat_map(|page| page.iter().collect::<Vec<_>>()).find(|entry| entry.label == label).unwrap_or_else(|| panic!("Missing control: {label}"))
}

fn main() {
    let name = std::env::args().next().and_then(|path| Some(Path::new(&path).file_name()?.to_str()?.to_string())).unwrap_or_default();
    if name.starts_with("doroshell-") || ["lxqt-config-input", "pcmanfm-qt", "choose-defaults"].contains(&name.as_str()) {
        let Some(log) = std::env::var_os("DOROSHELL_FIXTURE_LOG") else { std::process::exit(2) };
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(Path::new(&log).join(&name)).expect("open fixture log");
        std::io::Write::write_all(&mut file, (args.join("|") + "\n").as_bytes()).expect("write fixture");
        if name == "doroshell-display" && args == ["scale", "175"] {
            std::process::exit(3); // a scale step that fails after the theme step succeeded
        }
        println!("{}", match args.join(" ").as_str() {
            "--status" => r#"{"preset":"heretic","managed":true}"#,
            "--palettes" => PALETTES,
            _ => "Fixture finished",
        });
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
    for name in ["doroshell-start", "doroshell-theme", "doroshell-display", "doroshell-cursor", "doroshell-portable", "doroshell-input-overrides", "doroshell-config-input", "pcmanfm-qt", "choose-defaults"] {
        std::os::unix::fs::symlink(&this, bin.join(name)).expect("fixture binary");
    }
    std::fs::write(
        applications.join("lxqt-config-file-associations.desktop"),
        format!("[Desktop Entry]\nType=Application\nName=Choose defaults\nExec=\"{}\" --defaults\n", bin.join("choose-defaults").display()),
    )
    .unwrap();
    let logged = |name: &str| std::fs::read_to_string(temp.join(name)).unwrap_or_default();
    let clear = |name: &str| std::fs::remove_file(temp.join(name)).expect("fixture ran");

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let (sender, jobs) = channel();
    slint::platform::set_platform(Box::new(Headless(window.clone(), sender))).unwrap();
    let ui = Hub::new().unwrap();
    wire(&ui, &bin);
    ui.show().unwrap();
    window.set_size(slint::PhysicalSize::new(1120, 760));
    let click = |label: &str| {
        let entry = entry(&ui, label);
        assert!(entry.enabled, "{label} is enabled");
        ui.invoke_activate(entry.id);
    };

    // Opening asks doroshell-theme for the palettes, then for what is in effect, and draws the window in it.
    wait(&jobs, "theme status selected actual preset", || !ui.get_busy() && ui.get_current_preset() == 2);
    assert_eq!(logged("doroshell-theme"), "--palettes\n--status\n");
    clear("doroshell-theme");
    assert_eq!(ui.get_theme_status(), "Current DoroShell theme: Heretic Doro");
    assert_eq!((ui.get_preset(), ui.get_dark_apps(), ui.get_swatches().row_count()), (2, true, 4));
    assert_eq!(ui.global::<doroshell_settings::Theme>().get_selection(), slint::Color::from_rgb_u8(0xb9, 0x1c, 0x1c));

    click("Edit folder links…");
    wait(&jobs, "start preferences action", || logged("doroshell-start") == "--settings\n");
    click("Portable Start preferences…");
    wait(&jobs, "portable settings action", || logged("doroshell-portable") == "\n");
    click("Advanced display controls…");
    wait(&jobs, "advanced preferences action", || logged("pcmanfm-qt") == "--profile|lxqt|--desktop-pref=advanced\n");
    click("Mouse and Touchpad settings…");
    wait(&jobs, "native input action", || logged("doroshell-config-input") == "\n");
    assert!(!entry(&ui, "Wi-Fi & Network…").enabled, "missing native component disabled");
    click("Choose default applications…");
    wait(&jobs, "GIO default application selector action", || logged("choose-defaults") == "--defaults\n");
    assert_eq!(ui.get_error(), "", "no launch failure reported");

    // Categories, back and forward.
    ui.invoke_select(3);
    ui.invoke_select(7);
    assert!(ui.get_can_back() && !ui.get_can_forward());
    ui.invoke_back();
    assert_eq!(ui.get_page(), 3);
    ui.invoke_forward();
    assert_eq!(ui.get_page(), 7);
    // Search lists matching categories and links; a category result opens its page.
    ui.set_search("network".into());
    ui.invoke_searched("network".into());
    assert_eq!(ui.get_page(), -1);
    let found: Vec<(i32, String)> = ui.get_results().iter().map(|entry| (entry.id, entry.label.to_string())).collect();
    assert!(found.iter().any(|(id, label)| *id == -6 && label == "Network and Internet") && found.iter().any(|(_, label)| label == "Wi-Fi & Network…"), "{found:?}");
    ui.invoke_activate(-6);
    assert_eq!((ui.get_page(), ui.get_search().as_str()), (5, ""));
    // Back returns to the search with its query and results.
    ui.invoke_back();
    assert_eq!((ui.get_page(), ui.get_search().as_str(), ui.get_results().row_count()), (-1, "network", found.len()));

    // Apply runs only what changed, then rereads what is in effect; closing waits for it.
    ui.invoke_select(1);
    ui.set_preset(1);
    ui.invoke_apply();
    assert!(ui.get_busy());
    ui.window().dispatch_event(WindowEvent::CloseRequested);
    ui.invoke_close_hub();
    assert!(ui.window().is_visible(), "operation runs to completion before closing");
    wait(&jobs, "theme apply", || !ui.get_busy() && logged("doroshell-theme") == "--apply|polar\n--status\n");
    clear("doroshell-theme");
    ui.set_dark_apps(false);
    ui.invoke_apply();
    wait(&jobs, "application appearance", || !ui.get_busy() && logged("doroshell-theme") == "--apps|light\n--status\n");
    clear("doroshell-theme");
    ui.invoke_theme("--restore".into());
    wait(&jobs, "theme restore", || !ui.get_busy() && logged("doroshell-theme") == "--restore\n--status\n");
    clear("doroshell-theme");
    // A failed Apply keeps what was chosen, so it can be tried again.
    ui.set_preset(3);
    ui.set_scale(175);
    ui.invoke_apply();
    wait(&jobs, "failed apply", || !ui.get_busy() && logged("doroshell-theme") == "--apply|spring\n--status\n");
    assert!(ui.get_error().contains("Operation failed (3)"));
    assert_eq!((ui.get_preset(), ui.get_scale(), ui.get_current_scale()), (3, 175, 100));
    ui.set_error("".into());
    clear("doroshell-theme");
    clear("doroshell-display");
    ui.set_scale(100);

    ui.invoke_select(6);
    ui.set_source(1);
    ui.set_pink(true);
    for (operation, expected) in [("--plan", "--plan|--asset|gif|--pink-pointer\n"), ("--apply", "--apply|--asset|gif|--pink-pointer\n"), ("--rollback", "--rollback\n")] {
        ui.invoke_cursor(operation.into());
        wait(&jobs, "cursor settings action", || !ui.get_busy() && logged("doroshell-cursor") == expected);
        clear("doroshell-cursor");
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

    // Heretic draws the window dark red and black.
    let (width, height) = (1120usize, 760usize);
    let mut buffer = vec![slint::Rgb8Pixel::default(); width * height];
    window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, width);
    });
    let pixel = |x: usize, y: usize| buffer[y * width + x];
    let (side, page) = (pixel(150, 600), pixel(1100, 690));
    assert!(side.r > side.g + 15 && side.r < 160, "category pane is dark red: {side:?}");
    assert!(page.r < 60 && page.g < 60 && page.b < 60, "page is dark: {page:?}");

    // OK applies the theme and the scale together, then closes.
    ui.set_preset(3);
    ui.set_scale(150);
    ui.invoke_ok();
    wait(&jobs, "OK applies and closes", || !ui.get_busy() && !ui.window().is_visible());
    assert_eq!((logged("doroshell-theme"), logged("doroshell-display")), ("--apply|spring\n".into(), "scale|150\n".into()));
    let _ = std::fs::remove_dir_all(&temp);
    println!("actions: ok");
}
