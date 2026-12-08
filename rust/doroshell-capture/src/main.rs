// SPDX-License-Identifier: GPL-2.0-or-later
//! DoroShell screenshot tool: freeze the desktop, select, annotate, redact, then copy, save or hand the
//! image to ScreenGrab. Port of native/capture/main.cpp and the widgets of overlay.cpp.

use doroshell_capture::editor::{Editor, Key, Modifiers, Outcome};
use doroshell_capture::import::import_screenshot;
use doroshell_capture::render::{encode_png, font_families, Color, Font, Image, Mark, Rect, Tool};
use doroshell_capture::x11;
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

slint::include_modules!();

/// True while the overlay window is being created: only that window bypasses the window manager.
static BYPASS: AtomicBool = AtomicBool::new(false);

/// Options of "New capture…".
#[derive(Clone, Copy, Default)]
struct Request {
    monitor: bool,
    pointer: bool,
    delay: u64,
}

/// How one overlay ended.
enum Finish {
    /// Copy, Enter or a window pick: this image goes to --output or the clipboard.
    Image(Image),
    /// Saved or opened in ScreenGrab from the overlay; nothing left to do.
    Delivered,
    Cancel,
    Next(Request),
}

fn picture(image: &Image) -> slint::Image {
    slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&image.data, image.width, image.height))
}

fn rgba(color: slint::Color) -> Color {
    [color.red(), color.green(), color.blue(), color.alpha()]
}

fn parse_color(text: &str) -> Option<slint::Color> {
    let hex = text.trim().trim_start_matches('#');
    let value = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6)?;
    Some(slint::Color::from_rgb_u8((value >> 16) as u8, (value >> 8) as u8, value as u8))
}

fn key_of(text: &str, control: bool) -> Option<Key> {
    use slint::platform::Key as K;
    let c = text.chars().next()?;
    let named = [(K::LeftArrow, Key::Left), (K::RightArrow, Key::Right), (K::UpArrow, Key::Up), (K::DownArrow, Key::Down)];
    let named = named.into_iter().chain([(K::F2, Key::F2), (K::Delete, Key::Delete), (K::Return, Key::Enter), (K::Escape, Key::Escape)]);
    if let Some((_, key)) = named.into_iter().find(|(k, _)| char::from(*k) == c) {
        return Some(key);
    }
    // Control+letter may arrive as the control character.
    let c = if control && (c as u32) < 32 { char::from(c as u8 + 96) } else { c };
    c.is_alphabetic().then(|| Key::Char(c.to_ascii_lowercase()))
}

/// Write next to the target and rename, so a failed save never leaves half a file under the chosen name.
fn save_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?.to_string_lossy();
    let temporary = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let write = || {
        let mut file = std::fs::File::options().write(true).create_new(true).open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    };
    write().inspect_err(|_| drop(std::fs::remove_file(&temporary)))
}

fn default_save_path() -> String {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let folder = Some(home.join("Pictures")).filter(|p| p.is_dir()).unwrap_or(home);
    // shortcut: the name carries UTC, not local time; std has no time zones. Upgrade if users mind.
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_secs() as i64);
    let (days, clock) = (seconds.div_euclid(86400), seconds.rem_euclid(86400));
    // Days since 1970 to a civil date (Howard Hinnant's algorithm).
    let z = days + 719468;
    let (era, day_of_era) = (z.div_euclid(146097), z.rem_euclid(146097));
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let (day, month) = (day_of_year - (153 * month_index + 2) / 5 + 1, if month_index < 10 { month_index + 3 } else { month_index - 9 });
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let name = format!("Screenshot-{year:04}{month:02}{day:02}-{:02}{:02}{:02}.png", clock / 3600, clock / 60 % 60, clock % 60);
    folder.join(name).display().to_string()
}

/// Connect an overlay window to an editor. `finish` receives how the overlay ended; the event loop is
/// asked to quit at the same moment.
fn wire(ui: &Overlay, shot: x11::Shot, finish: Rc<RefCell<Option<Finish>>>) -> Rc<RefCell<Editor>> {
    let editor = Rc::new(RefCell::new(Editor::new(shot.image, shot.windows)));
    let monitors = Rc::new(shot.monitors);
    // The Text or Number mark whose label dialog is open, and whether it is a new mark.
    let pending: Rc<RefCell<Option<(Mark, bool)>>> = Rc::default();
    ui.set_tools(slint::ModelRc::from(Rc::new(slint::VecModel::from(Tool::ALL.map(|t| slint::SharedString::from(t.name())).to_vec()))));
    ui.set_monitor_x(shot.monitor.x as f32);
    ui.set_monitor_y(shot.monitor.y as f32);
    ui.set_monitor_w(shot.monitor.w as f32);
    ui.set_save_path(default_save_path().into());

    let end = {
        let finish = finish.clone();
        move |how: Finish| {
            *finish.borrow_mut() = Some(how);
            let _ = slint::quit_event_loop();
        }
    };
    // Show what the editor holds: picture, undimmed region, magnifier, tool and border setting.
    let refresh = {
        let (weak, editor) = (ui.as_weak(), editor.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let mut editor = editor.borrow_mut();
            if editor.stale() {
                ui.set_frame(picture(editor.annotated()));
            }
            let area = editor.highlight();
            ui.set_box_visible(!area.is_empty());
            ui.set_box_x(area.x as f32);
            ui.set_box_y(area.y as f32);
            ui.set_box_w(area.w as f32);
            ui.set_box_h(area.h as f32);
            let bar = Rect::new(ui.get_bar_x() as i64, ui.get_bar_y() as i64, ui.get_bar_w().ceil() as i64, ui.get_bar_h().ceil() as i64);
            let lens = editor.lens_view(&monitors, bar);
            ui.set_lens_visible(lens.is_some());
            if let Some((target, patch)) = lens {
                ui.set_lens_x(target.x as f32);
                ui.set_lens_y(target.y as f32);
                ui.set_lens(picture(&patch));
            }
            ui.set_tool(Tool::ALL.iter().position(|t| *t == editor.tool).unwrap_or(0) as i32);
            ui.set_borders(editor.borders);
        }
    };
    // Act on what the editor asks for after a press or a key.
    let follow = {
        let (weak, editor, pending, end) = (ui.as_weak(), editor.clone(), pending.clone(), end.clone());
        move |outcome: Outcome| {
            let Some(ui) = weak.upgrade() else { return };
            let new = matches!(outcome, Outcome::NewLabel(_));
            match outcome {
                Outcome::Handled => {}
                Outcome::Accept => end(Finish::Image(editor.borrow_mut().result())),
                Outcome::Reject => end(Finish::Cancel),
                Outcome::NewLabel(mark) | Outcome::EditLabel(mark) => {
                    let font = mark.font.clone().unwrap_or_else(|| editor.borrow().style.font.clone());
                    if mark.tool == Tool::Text {
                        // The font in use leads the list even when it is a generic name such as sans-serif.
                        let installed = font_families().into_iter().filter(|name| *name != font.family);
                        let families: Vec<slint::SharedString> = std::iter::once(font.family.clone()).chain(installed).map(Into::into).collect();
                        ui.set_families(slint::ModelRc::from(Rc::new(slint::VecModel::from(families))));
                    }
                    ui.set_label_is_text(mark.tool == Tool::Text);
                    ui.set_label_text(mark.text.as_str().into());
                    ui.set_label_color(slint::Color::from_argb_u8(mark.color[3], mark.color[0], mark.color[1], mark.color[2]));
                    ui.set_label_family(font.family.as_str().into());
                    ui.set_label_size(font.points.round() as i32);
                    ui.set_label_bold(font.bold);
                    ui.set_label_italic(font.italic);
                    *pending.borrow_mut() = Some((mark, new));
                    ui.set_panel("label".into());
                }
            }
        }
    };

    ui.on_pointer({
        let (weak, editor, refresh, follow) = (ui.as_weak(), editor.clone(), refresh.clone(), follow.clone());
        move |kind, x, y, shift| {
            let Some(ui) = weak.upgrade() else { return };
            let at = (x.floor() as i64, y.floor() as i64);
            let outcome = {
                let mut editor = editor.borrow_mut();
                match kind.as_str() {
                    "down" => {
                        ui.set_status("".into());
                        editor.color = rgba(ui.get_ink());
                        editor.width = ui.get_stroke() as i64;
                        editor.press(at)
                    }
                    "up" => {
                        editor.release(at, shift);
                        Outcome::Handled
                    }
                    _ => {
                        editor.motion(at, shift);
                        Outcome::Handled
                    }
                }
            };
            follow(outcome);
            refresh();
        }
    });
    ui.on_key({
        let (weak, editor, refresh, follow) = (ui.as_weak(), editor.clone(), refresh.clone(), follow.clone());
        move |text, control, shift, alt| {
            let Some(ui) = weak.upgrade() else { return false };
            let Some(key) = key_of(&text, control).filter(|_| !ui.get_busy()) else { return false };
            if !ui.get_panel().is_empty() {
                // Escape leaves the dialog, not the capture; other keys belong to its fields.
                if key == Key::Escape {
                    ui.set_panel("".into());
                    ui.invoke_grab_keys();
                }
                return key == Key::Escape;
            }
            let outcome = editor.borrow_mut().key(key, Modifiers { shift, control, alt });
            follow(outcome);
            refresh();
            true
        }
    });
    ui.on_key_up({
        let (editor, refresh) = (editor.clone(), refresh.clone());
        move |text| {
            if text.starts_with(char::from(slint::platform::Key::Shift)) || text.starts_with(char::from(slint::platform::Key::ShiftR)) {
                editor.borrow_mut().shift_released();
                refresh();
            }
        }
    });
    ui.on_tool_chosen({
        let (editor, refresh) = (editor.clone(), refresh.clone());
        move |index| {
            editor.borrow_mut().choose_tool(Tool::ALL[index as usize]);
            refresh();
        }
    });
    ui.on_borders_toggled({
        let (weak, editor, refresh) = (ui.as_weak(), editor.clone(), refresh.clone());
        move || {
            editor.borrow_mut().borders = weak.upgrade().is_some_and(|ui| ui.get_borders());
            refresh();
        }
    });
    ui.on_undo({
        let (editor, refresh) = (editor.clone(), refresh.clone());
        move || {
            editor.borrow_mut().undo();
            refresh();
        }
    });
    ui.on_redo({
        let (editor, refresh) = (editor.clone(), refresh.clone());
        move || {
            editor.borrow_mut().redo();
            refresh();
        }
    });
    ui.on_copy({
        let follow = follow.clone();
        move || follow(Outcome::Accept)
    });
    ui.on_cancel({
        let follow = follow.clone();
        move || follow(Outcome::Reject)
    });
    ui.window().on_close_requested({
        let follow = follow.clone();
        move || {
            follow(Outcome::Reject);
            slint::CloseRequestResponse::HideWindow
        }
    });
    ui.on_label_ok({
        let (weak, editor, refresh, pending) = (ui.as_weak(), editor.clone(), refresh.clone(), pending.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_panel("".into());
            ui.invoke_grab_keys();
            let Some((mut mark, new)) = pending.borrow_mut().take() else { return };
            // An empty label keeps what was there, as cancelling does.
            if ui.get_label_text().is_empty() {
                return;
            }
            mark.text = ui.get_label_text().into();
            mark.color = rgba(ui.get_label_color());
            if mark.tool == Tool::Text {
                mark.font = Some(Font { family: ui.get_label_family().into(), points: ui.get_label_size() as f32, bold: ui.get_label_bold(), italic: ui.get_label_italic() });
            }
            if new {
                editor.borrow_mut().add_label(mark);
            } else {
                editor.borrow_mut().replace_label(mark);
            }
            refresh();
        }
    });
    ui.on_color_typed({
        let weak = ui.as_weak();
        move |text, for_label| {
            let (Some(ui), Some(color)) = (weak.upgrade(), parse_color(&text)) else { return };
            if for_label {
                ui.set_label_color(color);
            } else {
                ui.set_ink(color);
                ui.set_panel("".into());
                ui.invoke_grab_keys();
            }
        }
    });
    ui.on_save({
        let (weak, editor, end) = (ui.as_weak(), editor.clone(), end.clone());
        let confirmed = RefCell::new(String::new());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let typed = ui.get_save_path().to_string();
            let path = match typed.strip_prefix("~/") {
                Some(rest) => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(rest),
                None => PathBuf::from(&typed),
            };
            if typed.is_empty() {
                return;
            }
            // The Qt file dialog asked before replacing a file; a second Save is that confirmation here.
            if path.exists() && *confirmed.borrow() != typed {
                *confirmed.borrow_mut() = typed;
                ui.set_status("This file already exists. Choose Save again to replace it.".into());
                return;
            }
            let saved = encode_png(&editor.borrow_mut().result()).map_err(std::io::Error::other).and_then(|png| save_atomically(&path, &png));
            match saved {
                Ok(()) => end(Finish::Delivered),
                Err(_) => ui.set_status("Could not save this image.".into()),
            }
        }
    });
    ui.on_screengrab({
        let (weak, editor) = (ui.as_weak(), editor.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let Ok(png) = encode_png(&editor.borrow_mut().result()) else { return };
            let program = std::env::current_exe().unwrap_or_default().with_file_name("doroshell-screengrab-import");
            ui.set_busy(true);
            ui.set_status("Opening screenshot in ScreenGrab…".into());
            let weak = ui.as_weak();
            // ScreenGrab may take seconds to start; the overlay keeps painting meanwhile.
            std::thread::spawn(move || {
                let opened = import_screenshot(&png, &program, Duration::from_secs(8));
                let _ = weak.upgrade_in_event_loop(move |ui| ui.invoke_import_done(opened));
            });
        }
    });
    ui.on_import_done({
        let (weak, end) = (ui.as_weak(), end.clone());
        move |opened| {
            let Some(ui) = weak.upgrade() else { return };
            ui.set_busy(false);
            if opened {
                end(Finish::Delivered);
            } else {
                ui.set_status("ScreenGrab could not open this image. Your screenshot is still here.".into());
            }
        }
    });
    ui.on_recapture({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            end(Finish::Next(Request { monitor: ui.get_new_scope() == 1, pointer: ui.get_new_pointer(), delay: ui.get_new_delay() as u64 }));
        }
    });
    refresh();
    editor
}

/// Let the event loop run for `time`: windows just hidden really leave the screen and the windows
/// below repaint (there is no compositor to keep their pixels).
fn pump(time: Duration) {
    slint::Timer::single_shot(time, || {
        let _ = slint::quit_event_loop();
    });
    let _ = slint::run_event_loop_until_quit();
}

/// A small window with one button. `tick` runs every 30 ms and returns the text to show, or None to
/// close. True if the button closed it.
fn notice(button: &str, tick: impl Fn() -> Option<String> + 'static) -> Result<bool, slint::PlatformError> {
    let ui = Notice::new()?;
    ui.set_button(button.into());
    ui.set_message(tick().unwrap_or_default().into());
    let pressed = Rc::new(Cell::new(false));
    let flag = pressed.clone();
    ui.on_pressed(move || {
        flag.set(true);
        let _ = slint::quit_event_loop();
    });
    let flag = pressed.clone();
    ui.window().on_close_requested(move || {
        flag.set(true);
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::HideWindow
    });
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(30), move || match (tick(), weak.upgrade()) {
        (Some(text), Some(ui)) => ui.set_message(text.into()),
        _ => drop(slint::quit_event_loop()),
    });
    ui.show()?;
    slint::run_event_loop_until_quit()?;
    ui.hide()?;
    Ok(pressed.get())
}

fn usage() -> &'static str {
    "Usage: doroshell-screenshot [options]\n\nOptions:\n  -h, --help       Displays help on commandline options.\n  --output <file>  Write a new PNG.\n  --notify         Report when the desktop has been frozen.\n"
}

fn run() -> Result<u8, Box<dyn std::error::Error>> {
    if std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "x11".into()) != "x11" {
        eprintln!("DoroShell capture requires X11.");
        return Ok(1);
    }
    let (mut output, mut notify) = (None, false);
    let mut arguments = std::env::args_os().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.to_string_lossy().as_ref() {
            "-h" | "--help" => {
                print!("{}", usage());
                return Ok(0);
            }
            "--notify" => notify = true,
            "--output" => match arguments.next() {
                Some(file) => output = Some(PathBuf::from(file)),
                None => {
                    eprintln!("Missing value after '--output'.");
                    return Ok(1);
                }
            },
            text if text.starts_with("--output=") => output = Some(PathBuf::from(&text["--output=".len()..])),
            text => {
                eprintln!("Unknown option '{text}'.\n{}", usage());
                return Ok(1);
            }
        }
    }
    // Root-window geometry, pointer positions, monitor rectangles and output PNGs share native pixels.
    std::env::set_var("SLINT_SCALE_FACTOR", "1");
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let lock = std::fs::File::options().create(true).truncate(false).write(true).open(runtime.join("doroshell-capture-overlay.lock"))?;
    if lock.try_lock().is_err() {
        if notify {
            println!("BUSY");
        }
        return Ok(0);
    }
    // Software rendering: nothing to set up on the GPU while the user waits for the frozen frame.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attributes| {
            use slint::winit_030::winit::platform::x11::WindowAttributesExtX11;
            // A managed window stays below panels under Xfwm4; an unmanaged one covers the whole frame.
            attributes.with_override_redirect(BYPASS.load(Ordering::Relaxed))
        })
        .select()?;

    let mut request = Request::default();
    let mut first = true;
    let result = loop {
        if !first {
            pump(Duration::from_millis(150));
            if request.delay > 0 {
                let start = Instant::now();
                let cancelled = notice("Cancel", move || {
                    let left = request.delay.saturating_sub(start.elapsed().as_secs());
                    (left > 0).then(|| format!("Starting capture in {left} s…"))
                })?;
                if cancelled {
                    return Ok(0);
                }
                pump(Duration::from_millis(150));
            }
        }
        let mut shot = match x11::capture(request.monitor) {
            Ok(shot) => shot,
            Err(error) => {
                eprintln!("doroshell-screenshot: {error}");
                return Ok(1);
            }
        };
        if request.pointer && x11::paint_pointer(&mut shot).is_err() {
            notice("OK", || Some("Could not capture the X11 pointer.".into()))?;
            return Ok(1);
        }
        if first && notify {
            println!("FROZEN");
            std::io::stdout().flush()?;
        }
        first = false;
        BYPASS.store(true, Ordering::Relaxed);
        let ui = Overlay::new()?;
        let bounds = shot.bounds;
        let finish = Rc::new(RefCell::new(None));
        let _editor = wire(&ui, shot, finish.clone());
        ui.window().set_position(slint::PhysicalPosition::new(bounds.x as i32, bounds.y as i32));
        ui.window().set_size(slint::PhysicalSize::new(bounds.w as u32, bounds.h as u32));
        let previous = x11::keyboard_owner();
        ui.show()?;
        BYPASS.store(false, Ordering::Relaxed);
        // Nobody else hands the keyboard to an unmanaged window; ask until the window is on screen.
        let focus = Rc::new(slint::Timer::default());
        let (stop, weak, tries) = (Rc::downgrade(&focus), ui.as_weak(), Cell::new(0));
        focus.start(slint::TimerMode::Repeated, Duration::from_millis(15), move || {
            use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            use slint::winit_030::WinitWindowAccessor;
            let window = weak.upgrade().and_then(|ui| {
                ui.window().with_winit_window(|window| match window.window_handle().map(|handle| handle.as_raw()) {
                    Ok(RawWindowHandle::Xlib(handle)) => handle.window as u32,
                    Ok(RawWindowHandle::Xcb(handle)) => handle.window.get(),
                    _ => 0,
                })
            });
            tries.set(tries.get() + 1);
            if window.is_some_and(|window| x11::give_keyboard(window).unwrap_or(false)) || tries.get() > 200 {
                stop.upgrade().inspect(|timer| timer.stop());
            }
        });
        slint::run_event_loop_until_quit()?;
        ui.hide()?;
        if let Ok(previous) = previous {
            let _ = x11::give_keyboard(previous);
        }
        pump(Duration::from_millis(30));
        let finish = finish.borrow_mut().take();
        match finish {
            Some(Finish::Next(next)) => request = next,
            Some(Finish::Image(image)) => break image,
            Some(Finish::Delivered) | Some(Finish::Cancel) | None => return Ok(0),
        }
    };
    let png = encode_png(&result)?;
    if let Some(path) = output {
        use std::os::unix::fs::OpenOptionsExt;
        // Never replace a file: the caller asked for a new one.
        let mut file = match std::fs::File::options().write(true).create_new(true).mode(0o600).open(&path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("Save screenshot: {error}");
                return Ok(1);
            }
        };
        if file.write_all(&png).and_then(|()| file.flush()).is_err() {
            let _ = std::fs::remove_file(&path);
            return Ok(1);
        }
        return Ok(0);
    }
    // Stay behind as the clipboard owner; the lock goes so the next Print can start meanwhile.
    Ok(if x11::serve_clipboard(&png, usize::MAX, move || drop(lock))? { 0 } else { 1 })
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(code) => code.into(),
        Err(error) => {
            eprintln!("doroshell-screenshot: {error}");
            1.into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{PointerEventButton, WindowAdapter, WindowEvent};
    use slint::LogicalPosition;

    struct Headless(Rc<MinimalSoftwareWindow>);
    impl slint::platform::Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    #[test]
    fn helpers() {
        assert_eq!(parse_color("#10206a").map(rgba), Some([0x10, 0x20, 0x6a, 255]));
        assert!(parse_color("pink").is_none() && parse_color("#12345").is_none());
        assert_eq!(key_of("\u{3}", true), Some(Key::Char('c')));
        assert_eq!(key_of("Z", true), Some(Key::Char('z')));
        assert_eq!(key_of("\n", false), Some(Key::Enter));
        let name = default_save_path();
        assert!(name.ends_with(".png") && name.contains("Screenshot-20"), "{name}");
        let folder = std::env::temp_dir().join(format!("doroshell-capture-save-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        save_atomically(&folder.join("a.png"), b"one").unwrap();
        save_atomically(&folder.join("a.png"), b"two").unwrap();
        assert_eq!(std::fs::read(folder.join("a.png")).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "no temporary file is left");
        assert!(save_atomically(&folder.join("missing/a.png"), b"x").is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// One test: a process can install only one Slint platform.
    #[test]
    fn overlay_window_selects_marks_and_finishes() {
        let (width, height) = (800u32, 600u32);
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let ui = Overlay::new().unwrap();
        let mut image = Image::new(width, height, [255, 255, 255, 255]);
        image.fill_rect(Rect::new(0, 300, 800, 300), [40, 90, 200, 255]);
        let area = Rect::new(0, 0, width as i64, height as i64);
        let shot = x11::Shot { image, bounds: area, monitors: vec![area], windows: Vec::new(), monitor: area };
        let finish = Rc::new(RefCell::new(None));
        let editor = wire(&ui, shot, finish.clone());
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(width, height));
        let draw = || {
            let mut buffer = vec![slint::Rgb8Pixel::default(); (width * height) as usize];
            window.draw_if_needed(|renderer| {
                renderer.render(&mut buffer, width as usize);
            });
            buffer
        };
        draw();
        let drag = |from: (f32, f32), to: (f32, f32)| {
            let at = |p: (f32, f32)| LogicalPosition::new(p.0, p.1);
            ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(from) });
            ui.window().dispatch_event(WindowEvent::PointerPressed { position: at(from), button: PointerEventButton::Left });
            ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(to) });
            ui.window().dispatch_event(WindowEvent::PointerReleased { position: at(to), button: PointerEventButton::Left });
        };
        let press = |text: &str| {
            ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.into() });
            ui.window().dispatch_event(WindowEvent::KeyReleased { text: text.into() });
        };

        // The toolbar sits at the top centre of the monitor and swallows clicks.
        assert!(ui.get_bar_w() > 200.0 && ui.get_bar_y() == 8.0, "toolbar {}x{} at {},{}", ui.get_bar_w(), ui.get_bar_h(), ui.get_bar_x(), ui.get_bar_y());
        assert!((ui.get_bar_x() + ui.get_bar_w() / 2.0 - 400.0).abs() <= 1.0);
        drag((ui.get_bar_x() + 3.0, 10.0), (500.0, 500.0));
        assert!(editor.borrow().selection.is_empty(), "a drag from the toolbar selects nothing");

        // Select a region, then redact inside it and draw a rectangle.
        drag((125.0, 200.0), (299.0, 355.0));
        assert_eq!(editor.borrow().selection, Rect::span((125, 200), (299, 355)));
        assert!(ui.get_box_visible() && ui.get_box_w() == 175.0);
        ui.set_tool(Tool::ALL.iter().position(|t| *t == Tool::Redact).unwrap() as i32);
        ui.invoke_tool_chosen(ui.get_tool());
        drag((150.0, 220.0), (200.0, 260.0));
        press("r"); // an unused key changes nothing
        ui.invoke_tool_chosen(Tool::ALL.iter().position(|t| *t == Tool::Rectangle).unwrap() as i32);
        ui.set_ink(slint::Color::from_rgb_u8(0, 255, 0));
        drag((220.0, 300.0), (280.0, 340.0));
        assert_eq!(editor.borrow().marks.len(), 2);
        let screen = draw();
        let pixel = |x: usize, y: usize| screen[y * width as usize + x];
        assert_eq!((pixel(175, 240).r, pixel(175, 240).g, pixel(175, 240).b), (0, 0, 0), "the redaction is on screen");
        assert_eq!((pixel(220, 320).r, pixel(220, 320).g, pixel(220, 320).b), (0, 255, 0), "the rectangle uses the chosen ink");
        assert!(pixel(700, 500).b < 200 && pixel(130, 310).b == 200, "outside the selection is dimmed, inside is not");
        let bytes: Vec<u8> = screen.iter().flat_map(|p| [p.r, p.g, p.b, 255]).collect();
        if let Ok(path) = std::env::var("DOROSHELL_CAPTURE_PNG") {
            std::fs::write(path, encode_png(&Image { width, height, data: bytes }).unwrap()).unwrap();
        }

        // Control+Z takes the rectangle away again; Escape with a dialog open only closes the dialog.
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: slint::platform::Key::Control.into() });
        press("z");
        ui.window().dispatch_event(WindowEvent::KeyReleased { text: slint::platform::Key::Control.into() });
        assert_eq!(editor.borrow().marks.len(), 1);
        ui.set_panel("save".into());
        press(&String::from(char::from(slint::platform::Key::Escape)));
        assert!(ui.get_panel().is_empty() && finish.borrow().is_none());

        // Save writes the annotated crop.
        let file = std::env::temp_dir().join(format!("doroshell-capture-ui-{}.png", std::process::id()));
        ui.set_save_path(file.display().to_string().into());
        ui.invoke_save();
        assert!(matches!(finish.borrow_mut().take(), Some(Finish::Delivered)));
        let mut reader = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&file).unwrap())).read_info().unwrap();
        let mut rgb = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut rgb).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!((info.width, info.height), (175, 156));
        let saved = |x: usize, y: usize| &rgb[(y * 175 + x) * 3..][..3];
        assert_eq!(saved(50, 40), [0, 0, 0], "redaction in the saved crop");
        assert_eq!(saved(2, 2), [255, 255, 255]);
        assert_eq!(saved(2, 110), [40, 90, 200], "no dimming and no outline in the saved crop");
        assert_eq!(saved(95, 120), [40, 90, 200], "the undone rectangle is gone");

        // Enter finishes with the same crop for the clipboard or --output.
        press("\n");
        let Some(Finish::Image(result)) = finish.borrow_mut().take() else { panic!("Enter accepts") };
        assert_eq!((result.width, result.height), (175, 156));
        press(&String::from(char::from(slint::platform::Key::Escape)));
        assert!(matches!(finish.borrow_mut().take(), Some(Finish::Cancel)));
    }
}
