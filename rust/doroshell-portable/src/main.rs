// SPDX-License-Identifier: GPL-2.0-or-later
//! Portable Start preferences: export, preview, import and restore, from the command line or a small dialog.
mod json;
mod portable;
mod store;

use json::{decode, Json, Res};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use store::{Changes, Store};

slint::include_modules!();

const NOTICE: &str = "The export contains the primary Start button action, recent-program preferences \
                      and standard folder order and visibility. Version 2 includes separators. Your \
                      pins, history, custom paths, portrait and machine settings stay local.";

fn current() -> Res<Store> {
    let config = match std::env::var("XDG_CONFIG_HOME") {
        Ok(config) if !config.is_empty() => config,
        _ => format!("{}/.config", std::env::var("HOME").unwrap_or_default()),
    };
    if !config.starts_with('/') {
        return Err("XDG_CONFIG_HOME must be absolute.".into());
    }
    Store::new(&config)
}

fn imported(name: &str) -> Res<Json> {
    let input = store::read(&store::absolute(name)?, portable::LIMIT)?;
    let value = decode(&input.bytes.ok_or("Import file does not exist.")?, portable::LIMIT)?;
    portable::validate_portable(&value)?;
    Ok(value)
}

fn cli(args: &[&str]) -> Res<i32> {
    let store = current()?;
    match args {
        ["--export", file] => store.export_file(file, false)?,
        ["--restore"] => store.restore()?,
        [mode @ ("--plan" | "--import"), file] => {
            let value = imported(file)?;
            let changes = store.plan(&value)?;
            println!("{}", portable::summary(&value)?);
            if changes.is_empty() {
                println!("Preferences already match.");
            } else if *mode == "--import" {
                store.apply(&changes)?;
                println!("Preferences saved. Reopen Start.");
            }
        }
        _ => {
            eprintln!("Use --export NEW_FILE, --plan FILE, --import FILE, --restore, or open the dialog without arguments.");
            return Ok(2);
        }
    }
    Ok(0)
}

/// Ask the desktop's file chooser (xdg-desktop-portal) for a file. `Ok(None)` = cancelled.
fn choose(save: bool) -> Res<Option<String>> {
    use gio::glib::{self, prelude::*};
    use gio::prelude::*;
    let text = |error: glib::Error| error.message().to_string();
    let context = glib::MainContext::new();
    // The answer signal is delivered to the context that is this thread's default while subscribing.
    context
        .with_thread_default(|| {
            let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(text)?;
            let token = format!("doroshell{}", std::process::id());
            let sender = bus.unique_name().unwrap_or_default().trim_start_matches(':').replace('.', "_");
            let request = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
            let waiting = glib::MainLoop::new(Some(&context), false);
            let answer = Rc::new(RefCell::new(None));
            let (stop, slot) = (waiting.clone(), answer.clone());
            let _subscription = bus.subscribe_to_signal(
                Some("org.freedesktop.portal.Desktop"),
                Some("org.freedesktop.portal.Request"),
                Some("Response"),
                Some(&request),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    *slot.borrow_mut() = Some(signal.parameters.clone());
                    stop.quit();
                },
            );
            let options = glib::VariantDict::new(None);
            options.insert("handle_token", token.as_str());
            options.insert("filters", vec![("JSON".to_string(), vec![(0u32, "*.json".to_string())])]);
            if save {
                options.insert("current_name", "DoroShell-preferences.json");
            }
            let (method, title) = if save { ("SaveFile", "Export portable preferences") } else { ("OpenFile", "Preview portable preferences") };
            // shortcut: no parent window id, so the chooser is not modal to this dialog; pass "x11:<xid>" if that matters.
            let arguments = glib::Variant::tuple_from_iter(["".to_variant(), title.to_variant(), options.end()]);
            bus.call_sync(
                Some("org.freedesktop.portal.Desktop"),
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.FileChooser",
                method,
                Some(&arguments),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .map_err(text)?;
            waiting.run();
            let (code, results) = answer.take().and_then(|v| v.get::<(u32, glib::VariantDict)>()).ok_or("unexpected answer")?;
            match code {
                0 => {}
                1 => return Ok(None),
                _ => return Err("the file chooser ended unexpectedly".into()),
            }
            let uris = results.lookup::<Vec<String>>("uris").ok().flatten().unwrap_or_default();
            let path = uris.first().and_then(|uri| gio::File::for_uri(uri).path()).and_then(|path| path.to_str().map(String::from));
            Ok(Some(path.ok_or("the chosen file is not a local path")?))
        })
        .map_err(|error| error.to_string())?
}

enum Pending {
    Apply(Changes),
    Restore,
}

/// Connect the dialog to the store. `choose_file(save)` must later invoke the window's `chosen` callback.
fn wire(ui: &Portable, store: Rc<Store>, choose_file: impl Fn(bool) + 'static) {
    ui.set_notice(NOTICE.into());
    let pending = Rc::new(RefCell::new(None::<Pending>));
    let show = |ui: &Portable, heading: &str, body: &str, accept: &str| {
        ui.set_heading(heading.into());
        ui.set_body(body.into());
        ui.set_accept_label(accept.into());
        ui.invoke_focus_default();
    };
    let failed = move |ui: &Portable, result: Res<()>| {
        if let Err(error) = result {
            show(ui, "Portable preferences could not complete", &error, "");
        }
    };
    let choose_file = Rc::new(choose_file);
    for save in [true, false] {
        let (weak, choose_file) = (ui.as_weak(), choose_file.clone());
        let start = move || {
            weak.unwrap().set_busy(true);
            choose_file(save);
        };
        if save { ui.on_export(start) } else { ui.on_import(start) }
    }
    let (weak, files, slot) = (ui.as_weak(), store.clone(), pending.clone());
    ui.on_chosen(move |save, path, error| {
        let ui = weak.unwrap();
        ui.set_busy(false);
        let result = (|| {
            if !error.is_empty() {
                return Err(format!(
                    "The desktop file chooser is not available ({error}).\n\nFrom a terminal: doroshell-portable --export NEW_FILE, --plan FILE, --import FILE or --restore."
                ));
            }
            if path.is_empty() {
                return Ok(());
            }
            if save {
                // The file chooser already asked before replacing an existing file.
                return files.export_file(&path, true);
            }
            let value = imported(&path)?;
            let changes = files.plan(&value)?;
            if changes.is_empty() {
                show(&ui, "Portable preferences", "These preferences already match.", "");
            } else {
                let preview = format!("{}\n\n{NOTICE}\n\nThis replaces the previous import rollback.", portable::summary(&value)?);
                *slot.borrow_mut() = Some(Pending::Apply(changes));
                show(&ui, "Apply this preview?", &preview, "Apply");
            }
            Ok(())
        })();
        failed(&ui, result);
    });
    let (weak, slot) = (ui.as_weak(), pending.clone());
    ui.on_restore(move || {
        *slot.borrow_mut() = Some(Pending::Restore);
        let question = "Restore the exact local preferences from before the last import? Later personal edits are preserved by refusing the restore.";
        show(&weak.unwrap(), "Restore last import?", question, "Yes");
    });
    let weak = ui.as_weak();
    ui.on_answer(move |accepted| {
        let ui = weak.unwrap();
        ui.set_heading("".into());
        let result = match pending.take() {
            Some(Pending::Apply(changes)) if accepted => {
                store.apply(&changes).map(|_| show(&ui, "Imported", "Portable preferences saved. Reopen Start.", ""))
            }
            Some(Pending::Restore) if accepted => {
                store.restore().map(|_| show(&ui, "Restored", "Previous preferences restored. Reopen Start.", ""))
            }
            _ => Ok(()),
        };
        failed(&ui, result);
    });
}

fn dialog() -> Result<i32, Box<dyn std::error::Error>> {
    let store = Rc::new(current()?);
    // Software rendering: no GL context to create, and it works without a GPU.
    slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).select()?;
    let ui = Portable::new()?;
    let weak = ui.as_weak();
    wire(&ui, store, move |save| {
        let weak = weak.clone();
        // The chooser blocks until the user answers; the dialog keeps repainting meanwhile.
        std::thread::spawn(move || {
            let (path, error) = match choose(save) {
                Ok(path) => (path.unwrap_or_default(), String::new()),
                Err(error) => (String::new(), error),
            };
            let _ = weak.upgrade_in_event_loop(move |ui| ui.invoke_chosen(save, path.into(), error.into()));
        });
    });
    ui.on_quit(|| {
        let _ = slint::quit_event_loop();
    });
    ui.run()?;
    Ok(0)
}

fn main() {
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = if args.is_empty() { dialog() } else { cli(&args).map_err(Into::into) };
    std::process::exit(result.unwrap_or_else(|error| {
        eprintln!("{error}");
        1
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, WindowAdapter, WindowEvent};

    struct Headless(Rc<MinimalSoftwareWindow>);
    impl slint::platform::Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    fn press(ui: &Portable, text: impl Into<slint::SharedString>) {
        let text = text.into();
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    }

    fn save(window: &MinimalSoftwareWindow, name: &str) -> Vec<slint::Rgb8Pixel> {
        let (width, height) = (465usize, 320usize);
        let mut buffer = vec![slint::Rgb8Pixel::default(); width * height];
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width);
        });
        let bytes: Vec<u8> = buffer.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        let directory = std::env::var("DOROSHELL_PORTABLE_PNG").unwrap_or_else(|_| std::env::temp_dir().display().to_string());
        image::RgbImage::from_raw(width as u32, height as u32, bytes).unwrap().save(format!("{directory}/doroshell-portable-{name}.png")).unwrap();
        buffer
    }

    /// One test: a process can install only one Slint platform.
    #[test]
    fn dialog_export_preview_cancel_apply_restore() {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap().display().to_string();
        let button = format!("{root}/config/lxqt-comfort/session-button.json");
        let file = format!("{root}/prefs.json");
        let ui = Portable::new().unwrap();
        // Stands in for the desktop file chooser: answers at once with the prepared reply.
        let reply = Rc::new(RefCell::new((String::new(), String::new())));
        let (weak, next) = (ui.as_weak(), reply.clone());
        wire(&ui, Rc::new(Store::new(&format!("{root}/config")).unwrap()), move |save| {
            let ui = weak.unwrap();
            assert!(ui.get_busy(), "actions wait while the chooser is open");
            let (path, error) = next.borrow().clone();
            ui.invoke_chosen(save, path.into(), error.into());
        });
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(465, 320));
        let exists = |path: &str| std::path::Path::new(path).exists();

        let main = save(&window, "main");
        assert!(main[160 * 465 + 2].r > main[160 * 465 + 2].g, "frame is Doro pink");
        assert!(main[100 * 465 + 230].r > 230 && main[100 * 465 + 230].b > 200, "panel is light");

        // A cancelled chooser does nothing; a chosen file is exported.
        ui.invoke_export();
        assert!(!ui.get_busy() && ui.get_heading().is_empty() && !exists(&file));
        reply.borrow_mut().0 = file.clone();
        ui.invoke_export();
        assert!(ui.get_heading().is_empty() && exists(&file));

        // An unchanged import says so; a changed one is previewed and Cancel (the default, on Return) writes nothing.
        ui.invoke_import();
        assert_eq!(ui.get_heading(), "Apply this preview?", "the button file does not exist yet");
        press(&ui, Key::Escape);
        assert!(ui.get_heading().is_empty() && !exists(&button));
        ui.invoke_import();
        assert!(ui.get_body().starts_with("Primary button: shutdown\n") && ui.get_body().ends_with("This replaces the previous import rollback."));
        save(&window, "preview");
        press(&ui, Key::Return);
        assert!(ui.get_heading().is_empty() && !exists(&button), "Return answers Cancel");
        ui.invoke_import();
        ui.invoke_answer(true);
        assert!(ui.get_heading() == "Imported" && ui.get_accept_label().is_empty() && exists(&button));
        press(&ui, Key::Return);
        assert!(ui.get_heading().is_empty());
        ui.invoke_import();
        assert_eq!(ui.get_body(), "These preferences already match.");
        ui.invoke_answer(false);

        // Restore asks first; Cancel keeps the import, Yes removes it, a second restore reports the error.
        ui.invoke_restore();
        assert!(ui.get_heading() == "Restore last import?" && ui.get_accept_label() == "Yes");
        ui.invoke_answer(false);
        assert!(exists(&button));
        ui.invoke_restore();
        ui.invoke_answer(true);
        assert!(ui.get_heading() == "Restored" && !exists(&button));
        ui.invoke_answer(false);
        ui.invoke_restore();
        ui.invoke_answer(true);
        assert_eq!(ui.get_heading(), "Portable preferences could not complete");
        assert_eq!(ui.get_body(), "No portable import to restore.");
        ui.invoke_answer(false);

        // A refused file and a missing chooser are reported, not applied.
        std::fs::write(&file, b"{\"format\":1,\"format\":2}").unwrap();
        ui.invoke_import();
        assert!(ui.get_heading() == "Portable preferences could not complete" && ui.get_body().contains("duplicate"));
        ui.invoke_answer(false);
        *reply.borrow_mut() = (String::new(), "no portal".into());
        ui.invoke_export();
        assert!(ui.get_body().contains("no portal") && ui.get_body().contains("--export NEW_FILE"));
        save(&window, "error");

        // One mouse click is enough, also on a button that does not have the focus yet.
        for (x, y, heading) in [(390.0, 284.0, ""), (232.0, 244.0, "Restore last import?"), (275.0, 284.0, "Portable preferences could not complete")] {
            let position = slint::LogicalPosition::new(x, y);
            let button = slint::platform::PointerEventButton::Left;
            ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
            ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
            assert_eq!(ui.get_heading(), heading);
        }
    }
}
