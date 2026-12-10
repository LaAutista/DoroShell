// SPDX-License-Identifier: GPL-2.0-or-later
//! DoroClipboard: session-only clipboard history for X11. One instance per display; `--show` opens its window,
//! `--stop` ends it, `--capture` is the bounded child that reads the clipboard once.
use doroshell_clipboard::entry::{self, Entry};
use doroshell_clipboard::selection::{Owner, X};
use slint::winit_030::winit::platform::x11::{WindowAttributesExtX11, WindowType};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Child, Command, ExitCode, Stdio};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

slint::include_modules!();

enum Message {
    X(x11rb::protocol::Event),
    Captured(u64, Vec<u8>),
    Expired(u64),
    Command(String),
}

fn wake(ui: &slint::Weak<History>) {
    let _ = ui.upgrade_in_event_loop(|ui| ui.invoke_pump());
}

fn thumbnail(picture: &entry::Picture) -> Option<slint::Image> {
    let full = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(picture.width, picture.height, &picture.rgba)?;
    let scale = (64.0 / picture.width.max(picture.height) as f32).min(1.0);
    let size = |side: u32| ((side as f32 * scale) as u32).max(1);
    let small = image::imageops::thumbnail(&full, size(picture.width), size(picture.height));
    Some(slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(small.as_raw(), small.width(), small.height())))
}

/// Fill the list with the entries matching the search field, keeping the selected copy selected.
fn list(ui: &History, entries: &[Rc<Entry>], shown: &mut Vec<Rc<Entry>>) {
    let selected = shown.get(ui.get_current() as usize).cloned();
    let query = ui.get_query();
    *shown = entries.iter().filter(|e| e.matches(&query)).cloned().collect();
    let copies: Vec<Copy> = shown
        .iter()
        .map(|e| {
            let thumbnail = e.image.as_ref().and_then(thumbnail);
            Copy { label: e.label().into(), pictured: thumbnail.is_some(), thumbnail: thumbnail.unwrap_or_default() }
        })
        .collect();
    ui.set_copies(ModelRc::from(Rc::new(VecModel::from(copies))));
    ui.set_current(selected.and_then(|s| shown.iter().position(|e| e.same(&s))).unwrap_or(0) as i32);
    ui.invoke_reveal();
}

/// LXQt's own clipboard service keeps selections alive after their source exits; leave that job to it when it runs.
fn retaining() -> bool {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from);
    // Without a reachable bus GIO would try to start one.
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() && !runtime.is_some_and(|dir| dir.join("bus").exists()) {
        return false;
    }
    use gio::glib::prelude::*;
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else { return false };
    let name = ("org.lxqt.lxqt-clip",).to_variant();
    bus.call_sync(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner", Some(&name), None, gio::DBusCallFlags::NONE, 300, gio::Cancellable::NONE)
        .ok()
        .and_then(|reply| reply.get::<(bool,)>())
        .is_some_and(|(owned,)| owned)
}

struct App {
    ui: slint::Weak<History>,
    x: Arc<X>,
    sender: Sender<Message>,
    owner: Owner,
    entries: Vec<Rc<Entry>>,
    shown: Vec<Rc<Entry>>,
    worker: Option<(u64, Child)>,
    started: u64,
    /// The kept part of a copy that is still with its source, published if that source goes away.
    fallback: Option<Rc<Entry>>,
}

impl App {
    fn refresh(&mut self) {
        if let Some(ui) = self.ui.upgrade() {
            list(&ui, &self.entries, &mut self.shown);
        }
    }

    fn selected(&self) -> Option<Rc<Entry>> {
        self.shown.get(self.ui.upgrade()?.get_current() as usize).cloned()
    }

    fn paused(&self) -> bool {
        self.ui.upgrade().is_some_and(|ui| ui.get_paused())
    }

    fn cancel(&mut self) {
        if let Some((_, mut child)) = self.worker.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn activate(&mut self) {
        let Some(entry) = self.selected() else { return };
        self.cancel();
        self.owner.publish(&self.x, entry.clone(), true);
        entry::add(&mut self.entries, entry);
        self.refresh();
        if let Some(ui) = self.ui.upgrade() {
            let _ = ui.hide();
        }
    }

    /// Another program copied something: read it in a child that is limited in memory and time.
    fn changed(&mut self) {
        self.cancel();
        self.fallback = None;
        if self.paused() {
            return;
        }
        // /proc/self/exe still names this program after an upgrade replaced the file.
        let Ok(mut child) = Command::new("/proc/self/exe").arg("--capture").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return };
        let Some(output) = child.stdout.take() else { return };
        self.started += 1;
        let id = self.started;
        let (sender, ui) = (self.sender.clone(), self.ui.clone());
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = output.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes);
            let _ = sender.send(Message::Captured(id, bytes));
            wake(&ui);
        });
        let (sender, ui) = (self.sender.clone(), self.ui.clone());
        slint::Timer::single_shot(Duration::from_millis(1500), move || {
            let _ = sender.send(Message::Expired(id));
            wake(&ui);
        });
        self.worker = Some((id, child));
    }

    fn captured(&mut self, id: u64, bytes: &[u8]) {
        if self.worker.as_ref().map(|(current, _)| *current) != Some(id) {
            return;
        }
        let finished = self.worker.take().and_then(|(_, mut child)| child.wait().ok());
        if !finished.is_some_and(|status| status.success()) || self.paused() {
            return;
        }
        let Some(entry) = entry::decode(bytes).map(Rc::new) else { return };
        // Taking the selection over keeps a complete copy pasteable after its source exits.
        if !retaining() {
            if entry.complete {
                self.owner.publish(&self.x, entry.clone(), false);
            } else {
                // Most programs offer private formats too: leave the copy with them while they run.
                self.fallback = Some(entry.clone());
            }
        }
        entry::add(&mut self.entries, entry);
        self.refresh();
    }

    fn open(&mut self) {
        self.refresh();
        if let Some(ui) = self.ui.upgrade() {
            let _ = ui.show();
            ui.window().with_winit_window(|window| window.focus_window());
            ui.invoke_focus_search();
        }
    }

    fn pump(&mut self, messages: &Receiver<Message>) {
        let (captures, others): (Vec<Message>, Vec<Message>) = messages.try_iter().partition(|m| matches!(m, Message::Captured(..)));
        // Captures last: a newer copy waiting in the same batch must cancel the older capture, not be overwritten by it.
        for message in others.into_iter().chain(captures) {
            match message {
                Message::X(event) => {
                    self.owner.handle(&self.x, &event);
                    if self.x.changed(&event) {
                        self.changed();
                    } else if self.x.lost(&event) {
                        // The source closed: what was kept of its copy stays pasteable.
                        if let Some(entry) = self.fallback.take() {
                            self.owner.publish(&self.x, entry, false);
                        }
                    }
                }
                Message::Captured(id, bytes) => self.captured(id, &bytes),
                Message::Expired(id) if self.worker.as_ref().is_some_and(|(current, _)| *current == id) => self.cancel(),
                Message::Command(command) if command == "show\n" => self.open(),
                Message::Command(command) if command == "stop\n" => drop(slint::quit_event_loop()),
                _ => {}
            }
        }
    }
}

/// Read the clipboard once and print it for the parent. Memory is capped because the owner controls the sizes.
fn capture(x: &X) -> Option<()> {
    let pages: u64 = std::fs::read_to_string("/proc/self/statm").ok()?.split(' ').next()?.parse().ok()?;
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok().filter(|&size| size > 0)?;
    let bytes = pages * page + 128 * 1024 * 1024;
    if unsafe { libc::setrlimit(libc::RLIMIT_AS, &libc::rlimit { rlim_cur: bytes, rlim_max: bytes }) } != 0 {
        return None;
    }
    let data = entry::snapshot(&x.target_names(), |name| x.fetch(name, entry::MAX_ENTRY)).map_or(b"null".to_vec(), |e| entry::encode(&e));
    let mut out = std::io::stdout();
    out.write_all(&data).ok()?;
    out.flush().ok()
}

fn manager_conflicts() -> Vec<String> {
    const MANAGERS: [&str; 6] = ["copyq", "qlipper", "klipper", "clipit", "parcellite", "xfce4-clipman"];
    let uid = unsafe { libc::getuid() };
    let mut found = Vec::new();
    for process in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let numeric = process.file_name().to_str().is_some_and(|name| name.parse::<u32>().is_ok());
        if !numeric || process.metadata().map_or(true, |m| m.uid() != uid) {
            continue;
        }
        let name = std::fs::read_to_string(process.path().join("comm")).unwrap_or_default().trim().to_string();
        if MANAGERS.contains(&name.as_str()) && !found.contains(&name) {
            found.push(name);
        }
    }
    found
}

/// Accept `show`/`stop` from later invocations.
fn serve(listener: UnixListener, sender: Sender<Message>, ui: slint::Weak<History>) {
    for stream in listener.incoming().flatten() {
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        let mut command = Vec::new();
        let _ = stream.take(32).read_to_end(&mut command);
        let _ = sender.send(Message::Command(String::from_utf8_lossy(&command).into_owned()));
        wake(&ui);
    }
}

fn run(x: X, listener: UnixListener, show: bool) -> Result<(), Box<dyn std::error::Error>> {
    // Software rendering: no GL context to create, and it works without a GPU.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attributes| attributes.with_x11_window_type(vec![WindowType::Utility]))
        .select()?;
    let ui = History::new()?;
    let (sender, messages) = channel();
    let x = Arc::new(x);
    x.watch().ok_or("XFIXES is missing")?;
    let app = Rc::new(RefCell::new(App { ui: ui.as_weak(), x: x.clone(), sender: sender.clone(), owner: Owner::default(), entries: Vec::new(), shown: Vec::new(), worker: None, started: 0, fallback: None }));

    let state = app.clone();
    ui.on_pump(move || state.borrow_mut().pump(&messages));
    let state = app.clone();
    ui.on_search(move || state.borrow_mut().refresh());
    let state = app.clone();
    ui.on_activate(move || state.borrow_mut().activate());
    let state = app.clone();
    ui.on_remove(move || {
        let mut app = state.borrow_mut();
        if let Some(selected) = app.selected() {
            app.entries.retain(|e| !Rc::ptr_eq(e, &selected));
            app.fallback.take_if(|kept| Rc::ptr_eq(kept, &selected));
        }
        app.refresh();
    });
    let state = app.clone();
    ui.on_clear(move || {
        let mut app = state.borrow_mut();
        app.cancel();
        app.entries.clear();
        app.fallback = None;
        app.refresh();
    });
    let state = app.clone();
    ui.on_pause_toggled(move || state.borrow_mut().cancel());
    let weak = ui.as_weak();
    ui.on_dismiss(move || {
        if let Some(ui) = weak.upgrade() {
            let _ = ui.hide();
        }
    });
    ui.on_quit(|| drop(slint::quit_event_loop()));

    let (events, weak) = (sender.clone(), ui.as_weak());
    std::thread::spawn(move || loop {
        use x11rb::connection::Connection;
        // Losing the X server ends the program, as it ends every X client.
        let message = x.conn.wait_for_event().map_or(Message::Command("stop\n".into()), Message::X);
        let last = matches!(message, Message::Command(_));
        let _ = events.send(message);
        wake(&weak);
        if last {
            break;
        }
    });
    let weak = ui.as_weak();
    std::thread::spawn(move || serve(listener, sender, weak));

    if show {
        app.borrow_mut().open();
    }
    slint::run_event_loop_until_quit()?;
    app.borrow_mut().cancel();
    Ok(())
}

fn main() -> ExitCode {
    // Clipboard contents must not end up in a core file.
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &libc::rlimit { rlim_cur: 0, rlim_max: 0 }) } != 0 {
        return ExitCode::from(1);
    }
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let option = arguments.first().map_or("", String::as_str);
    if arguments.len() > 1 || !["", "--show", "--stop", "--capture"].contains(&option) {
        return ExitCode::from(2);
    }
    if option == "--capture" {
        unsafe { libc::alarm(2) };
    }
    let Some(x) = X::connect() else {
        eprintln!("DoroClipboard requires X11.");
        return ExitCode::from(1);
    };
    if option == "--capture" {
        return ExitCode::from(capture(&x).is_none() as u8);
    }

    use std::os::unix::ffi::OsStrExt;
    let display = std::env::var_os("DISPLAY").unwrap_or_default();
    let key = gio::glib::compute_checksum_for_data(gio::glib::ChecksumType::Sha256, display.as_bytes()).unwrap_or_default();
    let name = format!("doroshell-clipboard-{}-{}", unsafe { libc::getuid() }, &key[..16.min(key.len())]);
    // Same socket path as Qt's QLocalServer used, so either version can talk to the other during an upgrade.
    let socket = std::env::temp_dir().join(&name);
    if let Ok(mut client) = UnixStream::connect(&socket) {
        let command: &[u8] = match option {
            "--stop" => b"stop\n",
            "--show" => b"show\n",
            _ => b"ping\n",
        };
        return ExitCode::from(client.write_all(command).is_err() as u8);
    }
    if option == "--stop" {
        return ExitCode::SUCCESS;
    }
    let conflicts = manager_conflicts();
    if !conflicts.is_empty() {
        eprintln!("Another clipboard manager is running: {}", conflicts.join(", "));
        return ExitCode::from(2);
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let lock_path = runtime.join(format!("{name}.lock"));
    let Ok(lock) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path) else { return ExitCode::SUCCESS };
    // Two instances starting together: the one without the lock leaves.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return ExitCode::SUCCESS;
    }
    let _ = std::fs::remove_file(&socket);
    // Only this user may send commands.
    let mask = unsafe { libc::umask(0o077) };
    let listener = UnixListener::bind(&socket);
    unsafe { libc::umask(mask) };
    let Ok(listener) = listener else { return ExitCode::from(1) };

    let result = run(x, listener, option == "--show");
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(&lock_path);
    drop(lock);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("doroshell-clipboard: {error}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, WindowAdapter, WindowEvent};
    use slint::Model;

    struct Headless(Rc<MinimalSoftwareWindow>);
    impl slint::platform::Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }

    fn press(ui: &History, text: impl Into<slint::SharedString>) {
        let text = text.into();
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    }

    /// One test: a process can install only one Slint platform.
    #[test]
    fn keyboard_search_pick_and_rendering() {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
        let ui = History::new().unwrap();
        let text = |t: &str| Rc::new(Entry { formats: [("UTF8_STRING".to_string(), t.as_bytes().to_vec())].into(), text: t.into(), ..Entry::default() });
        let photo = entry::Picture { width: 120, height: 60, rgba: [200, 40, 120, 255].repeat(120 * 60) };
        let entries = vec![text("Newest copy"), Rc::new(Entry { image: Some(photo), ..Entry::default() }), text("second\n line"), text("Oldest copy")];
        let shown = Rc::new(RefCell::new(Vec::new()));
        list(&ui, &entries, &mut shown.borrow_mut());
        let (weak, all, state) = (ui.as_weak(), entries.clone(), shown.clone());
        ui.on_search(move || list(&weak.upgrade().unwrap(), &all, &mut state.borrow_mut()));
        let picked = Rc::new(RefCell::new(Vec::new()));
        let (weak, state, log) = (ui.as_weak(), shown.clone(), picked.clone());
        ui.on_activate(move || log.borrow_mut().push(state.borrow()[weak.upgrade().unwrap().get_current() as usize].label()));
        let dismissed = Rc::new(RefCell::new(0));
        let count = dismissed.clone();
        ui.on_dismiss(move || *count.borrow_mut() += 1);
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(440, 500));

        let labels = || ui.get_copies().iter().map(|c| c.label.to_string()).collect::<Vec<_>>();
        assert_eq!(labels(), ["Newest copy", "Image 120 × 60", "second line", "Oldest copy"]);
        assert!(ui.get_copies().row_data(1).unwrap().pictured);

        // Arrow keys move the selection and stop at the ends; Enter picks.
        for _ in 0..9 {
            press(&ui, Key::DownArrow);
        }
        assert_eq!(ui.get_current(), 3);
        press(&ui, Key::UpArrow);
        press(&ui, Key::Return);
        assert_eq!(*picked.borrow(), ["second line"]);

        // Typing searches without clicking the field; the selected copy stays selected while it still matches.
        for c in "COPY".chars() {
            press(&ui, c);
        }
        assert_eq!(labels(), ["Newest copy", "Oldest copy"]);
        assert_eq!(ui.get_current(), 0);
        press(&ui, Key::DownArrow);
        press(&ui, Key::Backspace);
        assert_eq!(ui.get_copies().row_data(ui.get_current() as usize).unwrap().label, "Oldest copy");
        for _ in 0..3 {
            press(&ui, Key::Backspace);
        }
        assert_eq!((labels().len(), ui.get_current()), (4, 3));
        press(&ui, Key::Escape);
        assert_eq!(*dismissed.borrow(), 1);

        // Render what the user would see and keep it for inspection.
        let (width, height) = (440usize, 500usize);
        let mut buffer = vec![slint::Rgb8Pixel::default(); width * height];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width);
        });
        let pixel = |x: usize, y: usize| buffer[y * width + x];
        assert!(pixel(3, 250).r > pixel(3, 250).g, "frame is Doro pink");
        assert!(pixel(300, 300).r > 230 && pixel(300, 300).b > 200, "list panel is light");
        let bytes: Vec<u8> = buffer.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        let out = std::env::var("DOROSHELL_CLIPBOARD_PNG").unwrap_or_else(|_| std::env::temp_dir().join("doroshell-clipboard.png").display().to_string());
        image::RgbImage::from_raw(width as u32, height as u32, bytes).unwrap().save(&out).unwrap();
    }
}
