// SPDX-License-Identifier: GPL-2.0-or-later
//! DoroShell Start menu. One resident process per display: later invocations ask it to toggle.
mod browse;
mod focus;
mod glass;
mod model;
mod prefs;
mod x11;

use gio::prelude::*;
use model::{Catalog, Preference};
use serde_json::{json, Value};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::platform::x11::{WindowAttributesExtX11, WindowType};

slint::include_modules!();

const CATEGORIES: [&str; 14] = ["All applications", "Pinned", "Recent", "AudioVideo", "Development", "Education", "Game", "Graphics", "Network", "Office", "Science", "Settings", "System", "Utility"];
/// Session actions: id (lxqt-<id>.desktop), label, icon, login1 query.
const SESSIONS: [(&str, &str, &str, &str); 6] = [
    ("shutdown", "Shut down", "system-shutdown", "CanPowerOff"),
    ("reboot", "Restart", "system-reboot", "CanReboot"),
    ("logout", "Log out", "system-log-out", ""),
    ("suspend", "Sleep", "system-suspend", "CanSuspend"),
    ("hibernate", "Hibernate", "system-suspend-hibernate", "CanHibernate"),
    ("lockscreen", "Lock screen", "system-lock-screen", ""),
];
/// The next window the toolkit creates is the menu (a utility window), not the preferences window.
static MENU_WINDOW: AtomicBool = AtomicBool::new(false);

/// What a menu row or a button of the right column does.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    None,
    Separator,
    Folder { label: String, path: String, depth: u8 },
    OpenPath(String),
    Games,
    /// System link: label and the desktop entry that serves it here, if any.
    App(String, Option<String>),
    Launch(String, bool),
    Documents,
    EditLinks,
    Options,
    Power,
    PowerArrow,
    Sub(String, Vec<Item>),
    Pins(Vec<String>),
    Properties(String),
    DesktopAction(String, String),
    Category(String),
    History { enabled: Option<bool>, clear: bool, limit: Option<i64>, days: Option<i64> },
    ShowDocuments(bool),
    Primary(String),
    Session(String),
    Confirmed(String),
    RefreshPower,
}

#[derive(Clone, Debug, PartialEq)]
struct Item {
    label: String,
    enabled: bool,
    checked: bool,
    act: Act,
}

fn item(label: impl Into<String>, act: Act) -> Item {
    Item { label: label.into(), enabled: true, checked: false, act }
}
fn check(label: impl Into<String>, checked: bool, act: Act) -> Item {
    Item { checked, ..item(label, act) }
}

struct Level {
    title: String,
    items: Vec<Item>,
}

fn installed(id: &str) -> bool {
    gio_unix::DesktopAppInfo::new(id).is_some()
}

/// Right-column links in display order: the user's folders, then the two fixed system groups.
/// Separators collapse: none at the top, none doubled, none before nothing.
fn place_controls(prefs: &Value, installed: &dyn Fn(&str) -> bool) -> Vec<Act> {
    let folders = prefs.get("folders").and_then(Value::as_array).cloned().unwrap_or_else(|| prefs::default_folders(false).as_array().cloned().unwrap_or_default());
    let hidden = model::string_list(prefs.get("hiddenSystemLinks"));
    let mut rows: Vec<Act> = Vec::new();
    let mut separate = false;
    let mut add = |separate: &mut bool, act: Act| {
        if std::mem::take(separate) && !rows.is_empty() {
            rows.push(Act::Separator);
        }
        rows.push(act);
    };
    for folder in &folders {
        if folder.get("type").is_some_and(|t| t == "separator") {
            separate = true;
        } else if folder.get("visible") == Some(&Value::Bool(true)) {
            let path = prefs::resolved(folder);
            if path.starts_with('/') {
                add(&mut separate, Act::Folder { label: folder["label"].as_str().unwrap_or("").into(), path, depth: 0 });
            }
        }
    }
    let shown = |label: &str| !hidden.iter().any(|h| h == label);
    separate = true;
    if shown("Games") {
        add(&mut separate, Act::Games);
    }
    if shown("Computer") {
        add(&mut separate, Act::OpenPath("/".into()));
    }
    separate = true;
    let groups: [(&str, &[&str]); 4] = [
        ("Control Panel", &["doroshell-settings.desktop", "lxqt-config.desktop"]),
        ("Network connections", &["doroshell-network.desktop", "nm-connection-editor.desktop"]),
        ("Printers", &["kcm_printer_manager.desktop", "system-config-printer.desktop"]),
        ("Default programs", &["lxqt-config-file-associations.desktop"]),
    ];
    for (label, ids) in groups {
        if shown(label) {
            add(&mut separate, Act::App(label.into(), ids.iter().find(|id| installed(id)).map(|id| id.to_string())));
        }
    }
    rows
}

fn link(act: &Act, y: f32) -> Link {
    let (label, kind, enabled) = match act {
        Act::Separator => ("", 1, false),
        Act::Folder { label, .. } => (label.as_str(), 0, true),
        Act::Games => ("Games", 2, true),
        Act::OpenPath(_) => ("Computer", 2, true),
        Act::App(label, id) => (label.as_str(), 2, id.is_some()),
        Act::Documents => ("Recent documents", 2, true),
        Act::EditLinks => ("Edit folder links…", 2, true),
        Act::Options => ("Menu options…", 2, true),
        _ => ("", 2, true),
    };
    Link { label: label.into(), kind, enabled, y }
}

fn icon(name: &str) -> slint::Image {
    model::themed_icon(name).and_then(|path| slint::Image::load_from_path(&path).ok()).unwrap_or_default()
}

/// Value of `key` in `[section]` of an INI file such as QSettings writes.
fn ini(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == format!("[{section}]");
        } else if let Some(value) = line.strip_prefix(key).filter(|_| inside).and_then(|rest| rest.trim_start().strip_prefix('=')) {
            return Some(value.trim().trim_matches('"').to_string());
        }
    }
    None
}

fn theme_name() -> String {
    std::fs::read_to_string(model::config_home().join("doroshell/theme.conf")).ok().and_then(|text| ini(&text, "Theme", "name")).unwrap_or_else(|| "windows".into())
}

/// Colours of a DoroShell theme preset: base window ink muted accent selection side edge.
fn preset(name: &str) -> Option<[slint::Color; 8]> {
    let row: [u32; 8] = match name {
        "windows" => [0xfff5fb, 0xf4dce9, 0x351329, 0x715064, 0x934369, 0xedafd2, 0x773353, 0xb9799e],
        "polar" => [0xf4fbff, 0xdceef9, 0x14324a, 0x46647a, 0x28618d, 0xa8d5f4, 0x244f73, 0x7aa7c5],
        "heretic" => [0x181818, 0x221a1a, 0xf2f2f2, 0xb4b4b4, 0xef4444, 0xb91c1c, 0x260000, 0x8b0000],
        "spring" => [0xfffdf0, 0xe6edd0, 0x243b23, 0x53694d, 0x466e37, 0xc0d89c, 0x3c5a30, 0x849b64],
        _ => return None,
    };
    Some(row.map(|rgb| slint::Color::from_argb_encoded(0xff00_0000 | rgb)))
}

fn mix(a: slint::Color, b: slint::Color, t: f32) -> slint::Color {
    let c = |x: u8, y: u8| (f32::from(x) * (1.0 - t) + f32::from(y) * t).round() as u8;
    slint::Color::from_rgb_u8(c(a.red(), b.red()), c(a.green(), b.green()), c(a.blue(), b.blue()))
}

/// The Aero glass colours of a preset: a frame shaded from its selection to its side colour,
/// a list well, glossy selected rows and a light search field.
fn aero(look: &Look, [base, _window, _ink, _muted, accent, selection, side, _edge]: [slint::Color; 8]) {
    let (white, black) = (slint::Color::from_rgb_u8(255, 255, 255), slint::Color::from_rgb_u8(0, 0, 0));
    let dark = u32::from(base.red()) + u32::from(base.green()) + u32::from(base.blue()) < 3 * 128;
    let glow = mix(accent, white, 0.5);
    look.set_frame_top(mix(selection, side, 0.5));
    look.set_frame_mid(mix(side, selection, 0.15));
    look.set_frame_bottom(mix(side, black, 0.2));
    look.set_frame_glow(glow.with_alpha(0.55));
    look.set_list_bg(if dark { mix(base, black, 0.5).with_alpha(0.86) } else { base.with_alpha(0.92) });
    look.set_panel_edge(glow.with_alpha(0.3));
    look.set_row_top(mix(accent, white, 0.35).with_alpha(if dark { 0.55 } else { 0.45 }));
    look.set_row_bottom(selection.with_alpha(if dark { 0.45 } else { 0.55 }));
    look.set_row_edge(glow.with_alpha(0.65));
    look.set_link_ink(mix(white, accent, 0.04));
    look.set_field_top(mix(white, accent, 0.03));
    look.set_field_bottom(mix(white, selection, 0.15));
    look.set_field_ink(mix(side, black, 0.35));
    look.set_field_edge(glow.with_alpha(0.6));
    look.set_power_top(mix(selection, side, 0.2));
    look.set_power_bottom(mix(side, selection, 0.25));
    look.set_portrait_top(mix(accent, white, 0.8));
    look.set_portrait_mid(mix(selection, accent, 0.2));
    look.set_portrait_bottom(mix(side, selection, 0.25));
}

/// A theme applied with doroshell-theme replaces the built-in Doro gradients with its palette.
fn apply_theme(ui: &Start) {
    let look = ui.global::<Look>();
    if !model::config_home().join("doroshell/start-theme.qss").is_file() {
        aero(&look, preset("windows").expect("built-in preset"));
        return;
    }
    let Some(colours @ [base, window, ink, muted, _accent, selection, side, edge]) = preset(&theme_name()) else {
        aero(&look, preset("windows").expect("built-in preset"));
        return;
    };
    look.set_themed(true);
    look.set_theme_window(window);
    look.set_theme_selection(selection);
    look.set_frame_edge(edge);
    look.set_panel(base.into());
    look.set_panel_edge(edge);
    look.set_side(side.into());
    look.set_side_hover(side.into());
    look.set_side_edge(edge);
    look.set_power(side.into());
    look.set_power_edge(edge);
    look.set_ink(ink);
    look.set_muted(muted);
    look.set_selection(selection);
    look.set_selection_edge(edge);
    look.set_hover(selection);
    look.set_field(base.into());
    look.set_field_edge(edge);
    look.set_menu(base);
    look.set_menu_edge(edge);
    look.set_menu_selected(selection);
    look.set_portrait(window.into());
    look.set_portrait_edge(edge);
    aero(&look, colours);
}

struct App {
    ui: Start,
    catalog: Arc<Catalog>,
    shared: Arc<Mutex<Arc<Catalog>>>,
    pins: Preference,
    browsing: bool,
    category: String,
    controls: Vec<Act>,
    primary: &'static str,
    power: HashMap<&'static str, bool>,
    power_generation: u64,
    menu: Vec<Level>,
    /// Stops the helper process of the menu that is being filled.
    loading: Arc<AtomicBool>,
    menu_generation: u64,
    confirm: Act,
    drag: Option<(x11::Drag, slint::Timer)>,
    glass: glass::Glass,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

/// Run `f` on the menu from the UI thread. A nested call (a toolkit callback fired from inside
/// another one) is skipped rather than allowed to alias the state.
/// The native window appears a moment after the first show: cut and focus it once it exists.
fn settle(tries: u32) {
    slint::Timer::single_shot(Duration::from_millis(25), move || {
        act(|app| {
            if !app.ui.window().is_visible() {
                return;
            }
            if app.place().3 {
                app.ui.window().with_winit_window(|w| w.focus_window());
            } else if tries > 1 {
                settle(tries - 1);
            }
        })
    });
}
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(f))
}
/// The same, for toolkit callbacks that have nothing to return.
fn act(f: impl FnOnce(&mut App)) {
    with(f);
}
/// Run `f` on the menu from any thread, later.
fn post(f: impl FnOnce(&mut App) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        with(f);
    });
}

impl App {
    fn new(catalog: Catalog) -> Result<(), slint::PlatformError> {
        MENU_WINDOW.store(true, Ordering::Relaxed);
        let ui = Start::new()?;
        let catalog = Arc::new(catalog);
        let pins = model::read_pins(&catalog);
        let app = App { ui, shared: Arc::new(Mutex::new(catalog.clone())), catalog, pins, browsing: false, category: CATEGORIES[0].into(), controls: Vec::new(), primary: "shutdown", power: HashMap::new(), power_generation: 0, menu: Vec::new(), loading: Arc::default(), menu_generation: 0, confirm: Act::None, drag: None, glass: glass::Glass::default() };
        let ui = &app.ui;
        ui.set_find_icon(icon("edit-find"));
        ui.set_forward_icon(icon("go-next"));
        ui.set_back_icon(icon("go-previous"));
        ui.on_search(|_| act(App::refresh));
        ui.on_launch(|id| act(|app| app.launch(&id, true)));
        ui.on_dismiss(|| act(App::hide));
        ui.on_escape(|| act(App::escape));
        ui.on_programs(|| {
            with(|app| if app.browsing || !app.ui.get_query().is_empty() { app.home() } else { app.browse(CATEGORIES[0]) });
        });
        ui.on_recent(|| act(|app| app.browse("Recent")));
        ui.on_pick_category(|x, y| act(|app| app.category_menu(x, y)));
        ui.on_context(|id, x, y| act(|app| app.context_menu(&id, x, y)));
        ui.on_control(|index, browse, x, y| act(|app| app.control(index as usize, browse, x, y)));
        ui.on_edit_portrait(|| act(|app| app.edit(true)));
        ui.on_menu_activated(|index| act(|app| app.menu_activated(index as usize)));
        ui.on_menu_back(|| act(App::menu_back));
        ui.on_menu_close(|| act(App::close_menu));
        ui.on_dialog_done(|index| act(|app| app.dialog_done(index)));
        ui.on_drag_started(|id| act(|app| app.drag_started(&id)));
        ui.on_reorder(|source, target, after| act(|app| app.reorder(&source, &target, after)));
        ui.on_screenshot(|| act(App::screenshot));
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        Ok(())
    }

    fn find(&self, id: &str) -> Option<&model::Entry> {
        self.catalog.iter().find(|e| e.id == id)
    }
    fn favorite_ids(&self) -> Vec<String> {
        model::string_list(Some(&self.pins.value))
    }

    /// Fill the application list for the current search text, view and category.
    fn refresh(&mut self) {
        let query = self.ui.get_query();
        let text = query.trim();
        let pinned = !self.browsing && text.is_empty();
        let history = model::read_recent();
        let items = if history.error.is_empty() { model::recent_items(&history.value, model::now()) } else { Vec::new() };
        let ids: Vec<String> = if !text.is_empty() {
            model::search_apps(&self.catalog, text)
        } else if pinned || self.category == "Pinned" {
            self.favorite_ids()
        } else if self.category == "Recent" {
            items.clone()
        } else {
            self.catalog.iter().filter(|e| self.category == CATEGORIES[0] || e.categories.contains(&self.category)).map(|e| e.id.clone()).collect()
        };
        let before = self.ui.get_apps().row_data(self.ui.get_current() as usize).map(|row| row.id);
        let limit = if text.is_empty() { usize::MAX } else { 100 };
        let rows: Vec<AppRow> = ids
            .iter()
            .filter_map(|id| self.find(id))
            .take(limit)
            .map(|e| AppRow { id: e.id.as_str().into(), name: e.name.as_str().into(), icon: e.icon.as_ref().and_then(|path| slint::Image::load_from_path(path).ok()).unwrap_or_default() })
            .collect();
        // A refresh keeps the selected application selected when it is still listed.
        let current = rows.iter().position(|row| Some(&row.id) == before.as_ref()).unwrap_or(0);
        let mut notice = if rows.is_empty() {
            if pinned { "No pinned applications. Open All Programs or search." } else { "No matching applications." }
        } else if !text.is_empty() && ids.len() > 100 {
            "Showing the first 100 matches. Refine your search."
        } else {
            ""
        };
        if pinned && !self.pins.error.is_empty() {
            notice = &self.pins.error;
        }
        self.ui.set_notice(notice.into());
        self.ui.set_apps(ModelRc::from(Rc::new(VecModel::from(rows))));
        self.ui.set_current(current as i32);
        self.ui.set_pinned(pinned);
        self.ui.set_browsing(self.browsing);
        self.ui.set_category(self.category.as_str().into());
        self.ui.set_show_recent(pinned && !items.is_empty());
        self.ui.set_can_reorder(text.is_empty() && (pinned || self.category == "Pinned") && self.pins.error.is_empty());
    }

    fn home(&mut self) {
        self.browsing = false;
        self.show(CATEGORIES[0]);
    }
    fn browse(&mut self, category: &str) {
        self.browsing = true;
        self.show(category);
    }
    fn show(&mut self, category: &str) {
        self.category = category.into();
        self.ui.set_query("".into());
        self.ui.set_zone(0);
        self.ui.set_lcurrent(2);
        self.refresh();
    }
    /// Escape in stages: clear the search, leave All Programs, close.
    fn escape(&mut self) {
        if !self.ui.get_query().is_empty() {
            self.ui.set_query("".into());
            self.ui.set_zone(0);
            self.refresh();
        } else if self.browsing {
            self.home();
        } else {
            self.hide();
        }
    }

    /// Re-read everything that is saved on disk and return to the pin list.
    fn prepare(&mut self) {
        self.pins = model::read_pins(&self.catalog);
        if !self.pins.exists && self.pins.error.is_empty() {
            let defaults = self.pins.value.clone();
            if let Err(error) = self.pins.save(&defaults, false) {
                self.pins.error = error;
            }
        }
        let recent = model::read_recent();
        if recent.error.is_empty() && model::int(recent.value.get("retention_days")).unwrap_or(0) != 0 {
            let _ = model::update_history("", None, false, None, None);
        }
        self.load_places();
        self.ui.set_rcurrent(0);
        self.close_menu();
        self.ui.set_dialog_open(false);
        self.home();
    }

    /// Build the right column, the portrait and the session button from the saved preferences.
    fn load_places(&mut self) {
        let prefs = model::read_preference("folders.json", json!({})).value;
        apply_theme(&self.ui);
        self.load_portrait(&prefs);
        self.controls = place_controls(&prefs, &installed);
        let mut y = 0.0;
        let links: Vec<Link> = self
            .controls
            .iter()
            .map(|act| {
                let row = link(act, y);
                y += if row.kind == 1 { 5.0 } else { 32.0 };
                Link { y: if row.kind == 1 { row.y + 1.0 } else { row.y }, ..row }
            })
            .collect();
        let mut tail = vec![Act::EditLinks, Act::Options];
        if prefs::documents_enabled() {
            tail.insert(0, Act::Documents);
        }
        self.ui.set_links(ModelRc::from(Rc::new(VecModel::from(links))));
        self.ui.set_tail(ModelRc::from(Rc::new(VecModel::from(tail.iter().map(|act| link(act, 0.0)).collect::<Vec<_>>()))));
        self.controls.extend(tail);
        self.controls.extend([Act::Power, Act::PowerArrow]);
        let saved = model::read_preference("session-button.json", json!({})).value;
        let session = SESSIONS.iter().find(|s| saved.get("action").and_then(Value::as_str) == Some(s.0)).unwrap_or(&SESSIONS[0]);
        self.primary = session.0;
        self.ui.set_power_text(format!("{}…", session.1).into());
        self.ui.set_power_icon(icon(session.2));
        self.ui.set_power_enabled(self.available(self.primary));
    }

    fn load_portrait(&mut self, prefs: &Value) {
        let data = model::data_home().join("lxqt-comfort");
        let custom = prefs.get("portrait").and_then(Value::as_str).filter(|p| !p.is_empty()).map(PathBuf::from);
        let framed = data.join("framed-start-icon.png");
        let found = [custom.clone(), Some(framed.clone()), Some(data.join("start-icon.png"))].into_iter().flatten().filter(|path| path.is_file()).find_map(|path| Some((slint::Image::load_from_path(&path).ok()?, path)));
        self.ui.set_clip_side(0);
        self.ui.set_portrait_framed(false);
        // Without a personal picture the menu shows the Doro Start graphic built into the program.
        let Some((image, path)) = found else { return self.ui.set_portrait(self.ui.get_default_portrait()) };
        if let (true, Some(crop)) = (Some(&path) == custom.as_ref(), prefs.get("portraitCrop").filter(|c| c.is_object())) {
            let part = |key: &str, default: f64| crop.get(key).and_then(Value::as_f64).unwrap_or(default);
            let (x, y, side) = prefs::crop_rect(f64::from(image.size().width), f64::from(image.size().height), part("x", 0.5), part("y", 0.5), part("zoom", 1.0));
            self.ui.set_clip_x(x as i32);
            self.ui.set_clip_y(y as i32);
            self.ui.set_clip_side(side as i32);
        }
        self.ui.set_portrait_framed(path == framed && Some(&path) != custom.as_ref());
        self.ui.set_portrait(image);
    }

    /// Size, place and cut the window for its current scale; the flag is false until the native window exists.
    fn place(&self) -> (slint::PhysicalSize, f32, Option<x11::Screen>, bool) {
        let window = self.ui.window();
        let screen = x11::screen();
        // Before its first show there is no native window yet and Slint reports scale 1.
        let scale = window.with_winit_window(|w| w.scale_factor() as f32).or(screen.as_ref().map(|s| s.scale)).unwrap_or(1.0);
        // Set, not read back: X applies a size later, so window.size() is stale until then.
        let size = screen.as_ref().map_or(window.size(), |s| slint::PhysicalSize::new(((508.0 * scale) as i32).min(s.work.2) as u32, ((634.0 * scale) as i32).min(s.work.3) as u32));
        if let Some(s) = &screen {
            window.set_size(size);
            window.set_position(slint::PhysicalPosition::new(s.work.0, s.work.1 + s.work.3 - size.height as i32));
        }
        let id = xid(&self.ui);
        if let Some(id) = id {
            x11::shape_menu(id, size.width as f32, size.height as f32, scale);
        }
        (size, scale, screen, id.is_some())
    }

    /// Show the window at the bottom-left of the free area of the monitor under the pointer.
    fn present(&mut self) {
        let window = self.ui.window();
        self.place();
        MENU_WINDOW.store(true, Ordering::Relaxed);
        if window.show().is_err() {
            return;
        }
        let (size, scale, screen, shaped) = self.place();
        if !shaped {
            settle(20);
        }
        window.with_winit_window(|w| w.focus_window());
        self.ui.invoke_focus_search();
        self.check_power();
        if let Some(screen) = screen {
            let frame = (screen.work.0 + (2.0 * scale) as i32 - screen.monitor.0, screen.work.1 + screen.work.3 - size.height as i32 + (58.0 * scale) as i32 - screen.monitor.1, size.width - (4.0 * scale) as u32, size.height - (60.0 * scale) as u32);
            self.glass.request(frame, (screen.monitor.2 as u32, screen.monitor.3 as u32), theme_name());
            self.show_glass();
        }
    }
    fn show_glass(&mut self) {
        let surface = self.glass.surface();
        self.ui.set_glass_on(surface.is_some());
        if let Some((image, panel, side)) = surface {
            self.ui.set_glass(image);
            self.ui.set_glass_panel(panel);
            self.ui.set_glass_side(side);
        }
    }

    fn hide(&mut self) {
        self.close_menu();
        self.ui.set_dialog_open(false);
        let _ = self.ui.hide();
    }
    fn toggle(&mut self) {
        if prefs::is_open() || self.drag.is_some() {
            return;
        }
        if self.ui.window().is_visible() {
            self.hide();
        } else {
            self.prepare();
            self.present();
        }
    }

    fn warn(&mut self, text: &str) {
        self.dialog("DoroShell Start", text, &["OK"], Act::None);
    }
    /// Message box inside the menu. `confirm` runs when the first of two buttons is chosen.
    fn dialog(&mut self, title: &str, text: &str, buttons: &[&str], confirm: Act) {
        self.close_menu();
        self.confirm = confirm;
        self.ui.set_dialog_title(title.into());
        self.ui.set_dialog_text(text.into());
        self.ui.set_dialog_buttons(ModelRc::from(Rc::new(VecModel::from(buttons.iter().map(|b| slint::SharedString::from(*b)).collect::<Vec<_>>()))));
        // Cancel is the default answer of a question.
        self.ui.set_dialog_current(buttons.len() as i32 - 1);
        self.ui.set_dialog_open(true);
    }
    fn dialog_done(&mut self, index: i32) {
        self.ui.set_dialog_open(false);
        let confirm = std::mem::replace(&mut self.confirm, Act::None);
        if index == 0 {
            self.run(confirm, 0.0, 0.0);
        }
    }

    fn launch(&mut self, id: &str, record: bool) {
        let Some(app) = gio_unix::DesktopAppInfo::new(id) else { return self.warn(&format!("Unavailable: {id}")) };
        if let Err(error) = app.launch(&[], gio::AppLaunchContext::NONE) {
            return self.warn(error.message());
        }
        if record {
            if let Err(error) = model::update_history(id, None, false, None, None) {
                return self.warn(&error);
            }
        }
        self.hide();
    }
    fn open_path(&mut self, path: &str) {
        let opened = gio::glib::filename_to_uri(path, None).and_then(|uri| gio::AppInfo::launch_default_for_uri(&uri, gio::AppLaunchContext::NONE));
        match opened {
            Ok(()) => self.hide(),
            Err(error) => self.warn(error.message()),
        }
    }

    fn available(&self, id: &str) -> bool {
        installed(&format!("lxqt-{id}.desktop")) && (id == "lockscreen" || id == "logout" || self.power.get(id) == Some(&true))
    }
    /// Ask logind which power actions this session may use; the answers arrive later.
    fn check_power(&mut self) {
        self.power_generation += 1;
        self.power.clear();
        self.ui.set_power_enabled(self.available(self.primary));
        let generation = self.power_generation;
        std::thread::spawn(move || {
            let bus = gio::bus_get_sync(gio::BusType::System, gio::Cancellable::NONE);
            let answers: Vec<(&str, bool)> = SESSIONS
                .iter()
                .filter(|s| !s.3.is_empty())
                .map(|s| {
                    let reply = bus.as_ref().ok().and_then(|bus| bus.call_sync(Some("org.freedesktop.login1"), "/org/freedesktop/login1", "org.freedesktop.login1.Manager", s.3, None, None, gio::DBusCallFlags::NO_AUTO_START, 1500, gio::Cancellable::NONE).ok());
                    let state = reply.and_then(|r| r.child_value(0).str().map(String::from)).unwrap_or_default();
                    (s.0, state == "yes" || state == "challenge")
                })
                .collect();
            post(move |app| {
                if generation == app.power_generation {
                    app.power.extend(answers);
                    app.ui.set_power_enabled(app.available(app.primary));
                }
            });
        });
    }

    fn open_menu(&mut self, title: &str, items: Vec<Item>, x: f32, y: f32) {
        self.close_menu();
        self.ui.set_menu_x(x);
        self.ui.set_menu_y(y);
        self.push_menu(title, items);
    }
    fn push_menu(&mut self, title: &str, items: Vec<Item>) {
        self.menu.push(Level { title: title.into(), items });
        self.show_menu(true);
    }
    fn show_menu(&mut self, select_first: bool) {
        let Some(level) = self.menu.last() else { return self.ui.set_menu_open(false) };
        let rows: Vec<MenuRow> = level.items.iter().map(|i| MenuRow { label: i.label.as_str().into(), enabled: i.enabled, checked: i.checked, submenu: matches!(i.act, Act::Sub(..) | Act::Folder { .. }), separator: i.act == Act::Separator }).collect();
        if select_first {
            self.ui.set_menu_current(rows.iter().position(|r| r.enabled && !r.separator).unwrap_or(0) as i32);
        }
        // Only nested levels show a title: it is the way back.
        self.ui.set_menu_title(if self.menu.len() > 1 { level.title.as_str().into() } else { "".into() });
        self.ui.set_menu_rows(ModelRc::from(Rc::new(VecModel::from(rows))));
        self.ui.set_menu_open(true);
    }
    fn stop_loading(&mut self) {
        self.loading.store(true, Ordering::Relaxed);
        self.menu_generation += 1;
    }
    fn menu_back(&mut self) {
        self.stop_loading();
        self.menu.pop();
        self.show_menu(true);
    }
    fn close_menu(&mut self) {
        self.stop_loading();
        self.menu.clear();
        self.ui.set_menu_open(false);
    }
    fn menu_activated(&mut self, index: usize) {
        let Some(chosen) = self.menu.last().and_then(|level| level.items.get(index)).filter(|i| i.enabled).cloned() else { return };
        match chosen.act {
            Act::Sub(title, items) => self.push_menu(&title, items),
            Act::Folder { label, path, depth } => self.folder_menu(&label, &path, depth),
            act => {
                self.close_menu();
                self.run(act, 0.0, 0.0);
            }
        }
    }

    /// Add the rows a helper process produced to the menu level that asked for them.
    fn fill_menu(&mut self, arguments: Vec<String>, rows: impl Fn(Vec<Value>) -> Vec<Item> + Send + 'static) {
        self.stop_loading();
        let generation = self.menu_generation;
        self.loading = browse::worker(arguments, move |answer| {
            post(move |app| {
                if generation != app.menu_generation || app.menu.is_empty() {
                    return;
                }
                let items = match answer {
                    Some(found) => rows(found),
                    None => vec![Item { enabled: false, ..item("Unavailable. Reopen to try again.", Act::None) }],
                };
                if let Some(level) = app.menu.last_mut() {
                    level.items.extend(items);
                }
                app.show_menu(false);
            });
        });
    }
    /// Contents of one folder, read when the level opens. Folders nest five levels deep.
    fn folder_menu(&mut self, label: &str, path: &str, depth: u8) {
        self.push_menu(label, vec![item("Open this folder", Act::OpenPath(path.into())), item("", Act::Separator)]);
        let folder = path.to_string();
        self.fill_menu(vec!["--list-folder".into(), folder.clone()], move |rows| {
            rows.iter()
                .map(|row| {
                    if row["limited"] == true {
                        return item("Open folder to see more…", Act::OpenPath(folder.clone()));
                    }
                    let name = row["name"].as_str().unwrap_or("");
                    let path = Path::new(&folder).join(name).to_string_lossy().into_owned();
                    let nested = row["directory"] == true && depth < 5;
                    item(name, if nested { Act::Folder { label: name.into(), path, depth: depth + 1 } } else { Act::OpenPath(path) })
                })
                .collect()
        });
    }
    fn documents_menu(&mut self, x: f32, y: f32) {
        self.open_menu("", Vec::new(), x, y);
        if !prefs::documents_enabled() {
            return;
        }
        self.fill_menu(vec!["--read-recent-documents".into()], |rows| {
            if !prefs::documents_enabled() {
                return Vec::new();
            }
            if rows.is_empty() {
                return vec![Item { enabled: false, ..item("No recent documents", Act::None) }];
            }
            rows.iter().map(|row| item(row["name"].as_str().unwrap_or(""), Act::OpenPath(row["path"].as_str().unwrap_or("").into()))).collect()
        });
    }
    fn category_menu(&mut self, x: f32, y: f32) {
        let items = CATEGORIES.iter().map(|name| check(*name, *name == self.category, Act::Category(name.to_string()))).collect();
        self.open_menu("", items, x, y);
    }
    fn context_menu(&mut self, id: &str, x: f32, y: f32) {
        if self.find(id).is_none() {
            return;
        }
        let ids = self.favorite_ids();
        let index = ids.iter().position(|pin| pin == id);
        let mut items = Vec::new();
        match index {
            Some(index) => {
                items.push(item("Unpin", Act::Pins(ids.iter().filter(|pin| *pin != id).cloned().collect())));
                for (label, to) in [("Move pin up", index.checked_sub(1)), ("Move pin down", Some(index + 1).filter(|to| *to < ids.len()))] {
                    let mut moved = ids.clone();
                    if let Some(to) = to {
                        moved.swap(index, to);
                    }
                    items.push(Item { enabled: to.is_some(), ..item(label, Act::Pins(moved)) });
                }
            }
            None => items.push(item("Pin application", Act::Pins(ids.iter().cloned().chain([id.to_string()]).collect()))),
        }
        items.push(item("Properties…", Act::Properties(id.into())));
        if let Some(app) = gio_unix::DesktopAppInfo::new(id) {
            items.extend(app.list_actions().iter().map(|action| item(app.action_name(action).as_str(), Act::DesktopAction(id.into(), action.to_string()))));
        }
        self.open_menu("", items, x, y);
    }
    fn options_menu(&mut self, x: f32, y: f32) {
        let o = model::read_recent().value;
        let history = |enabled, clear, limit, days| Act::History { enabled, clear, limit, days };
        let enabled = o["enabled"] == true;
        let limit = model::int(o.get("limit")).unwrap_or(20);
        let days = model::int(o.get("retention_days")).unwrap_or(0);
        let counts = [5, 10, 15, 20, 30, 50].map(|n| check(n.to_string(), n == limit, history(None, false, Some(n), None)));
        let ages = [0, 1, 7, 30, 90, 365].map(|d| check(if d == 0 { "No limit".to_string() } else { format!("{d} days") }, d == days, history(None, false, None, Some(d))));
        let sessions = SESSIONS.map(|s| check(s.1, s.0 == self.primary, Act::Primary(s.0.into())));
        let documents = prefs::documents_enabled();
        let items = vec![
            check("Remember recent programs", enabled, history(Some(!enabled), false, None, None)),
            check("Show recent documents from shared desktop history", documents, Act::ShowDocuments(!documents)),
            item("Recent program count", Act::Sub("Recent program count".into(), counts.into())),
            item("Recent program age", Act::Sub("Recent program age".into(), ages.into())),
            item("Clear recent programs", history(None, true, None, None)),
            item("Primary session action", Act::Sub("Primary session action".into(), sessions.into())),
            item("", Act::Separator),
            item("DoroShell Settings…", Act::Launch("doroshell-settings.desktop".into(), true)),
        ];
        self.open_menu("", items, x, y);
    }
    fn power_menu(&mut self, x: f32, y: f32) {
        let mut items: Vec<Item> = SESSIONS.iter().map(|s| Item { enabled: self.available(s.0), ..item(s.1, Act::Session(s.0.into())) }).collect();
        items.push(item("All session options…", Act::Launch("lxqt-leave.desktop".into(), false)));
        items.push(item("Refresh power availability", Act::RefreshPower));
        self.open_menu("", items, x, y);
    }

    /// A button of the right column: `browse` is the arrow beside a folder link.
    fn control(&mut self, index: usize, browse: bool, x: f32, y: f32) {
        let Some(act) = self.controls.get(index).cloned() else { return };
        match act {
            Act::Folder { label, path, depth } if browse => {
                self.close_menu();
                self.ui.set_menu_x(x);
                self.ui.set_menu_y(y);
                self.folder_menu(&label, &path, depth);
            }
            Act::Folder { path, .. } => self.open_path(&path),
            act => self.run(act, x, y),
        }
    }

    fn run(&mut self, act: Act, x: f32, y: f32) {
        match act {
            Act::None | Act::Separator | Act::Sub(..) | Act::Folder { .. } | Act::App(_, None) => {}
            Act::OpenPath(path) => self.open_path(&path),
            Act::Games => self.browse("Game"),
            Act::App(_, Some(id)) => self.launch(&id, true),
            Act::Launch(id, record) => self.launch(&id, record),
            Act::Documents => self.documents_menu(x, y),
            Act::EditLinks => self.edit(false),
            Act::Options => self.options_menu(x, y),
            Act::Power => self.run(Act::Session(self.primary.into()), x, y),
            Act::PowerArrow => self.power_menu(x, y),
            Act::Pins(ids) => self.save_pins(&ids),
            Act::Properties(id) => {
                if let Some(e) = self.find(&id) {
                    let text = [&e.name, &e.description, &e.id, &e.executable, &e.filename].map(String::as_str).join("\n");
                    self.dialog("Application properties", &text, &["OK"], Act::None);
                }
            }
            Act::DesktopAction(id, action) => {
                if let Some(app) = gio_unix::DesktopAppInfo::new(&id) {
                    app.launch_action(&action, gio::AppLaunchContext::NONE);
                }
                self.hide();
            }
            Act::Category(name) => {
                self.category = name;
                self.refresh();
            }
            Act::History { enabled, clear, limit, days } => match model::update_history("", enabled, clear, limit, days) {
                Ok(()) => self.refresh(),
                Err(error) => self.warn(&error),
            },
            Act::ShowDocuments(on) => {
                if let Err(error) = prefs::document_preference().save(&json!({"version": 1, "enabled": on}), true) {
                    return self.warn(&error);
                }
                self.load_places();
            }
            Act::Primary(id) => {
                let mut p = model::read_preference("session-button.json", json!({"version": 1, "action": "shutdown"}));
                let known = SESSIONS.iter().any(|s| p.value.get("action").and_then(Value::as_str) == Some(s.0));
                if model::int(p.value.get("version")) != Some(1) || !known {
                    return self.warn("Invalid session preference");
                }
                let mut next = p.value.clone();
                next["action"] = json!(id);
                match p.save(&next, true) {
                    Ok(()) => self.load_places(),
                    Err(error) => self.warn(&error),
                }
            }
            Act::Session(id) => {
                let label = SESSIONS.iter().find(|s| s.0 == id).map_or("", |s| s.1);
                if !self.available(&id) {
                } else if id == "lockscreen" {
                    self.run(Act::Confirmed(id), x, y);
                } else {
                    self.dialog(label, &format!("{label} this computer?"), &["Yes", "Cancel"], Act::Confirmed(id));
                }
            }
            Act::Confirmed(id) => {
                if self.available(&id) {
                    self.launch(&format!("lxqt-{id}.desktop"), false);
                }
            }
            Act::RefreshPower => self.check_power(),
        }
    }

    /// Hide the menu, edit the folder links or the portrait, and come back when that window closes.
    fn edit(&mut self, portrait: bool) {
        self.hide();
        MENU_WINDOW.store(false, Ordering::Relaxed);
        let reopen = || act(App::toggle);
        let opened = if portrait { prefs::edit_portrait(reopen) } else { prefs::edit_folder_preferences(reopen) };
        if let Err(error) = opened {
            eprintln!("doroshell-start: {error}");
        }
    }

    fn save_pins(&mut self, ids: &[String]) {
        match self.pins.save(&json!(ids), true) {
            Ok(()) => self.refresh(),
            Err(error) => self.warn(&error),
        }
    }
    /// A pin dropped on another pin moves before or after it.
    fn reorder(&mut self, source: &str, target: &str, after: bool) {
        let mut ids = self.favorite_ids();
        if source == target || !ids.iter().any(|id| id == source) || !ids.iter().any(|id| id == target) || !self.ui.get_can_reorder() {
            return;
        }
        ids.retain(|id| id != source);
        let at = ids.iter().position(|id| id == target).unwrap_or(0) + usize::from(after);
        ids.insert(at, source.to_string());
        self.save_pins(&ids);
    }
    /// The pointer left a row with the button held: offer the desktop file to other windows.
    fn drag_started(&mut self, id: &str) {
        let Some(file) = self.find(id).map(|e| PathBuf::from(&e.filename)).filter(|f| f.is_absolute() && f.is_file()) else { return };
        let Some(drag) = xid(&self.ui).and_then(|own| x11::Drag::start(own, &file)) else { return };
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), || {
            with(|app| {
                let Some(x11::DragState::Ended(dropped)) = app.drag.as_mut().map(|(drag, _)| drag.tick()) else { return };
                app.drag = None;
                app.ui.set_dragging(false);
                if dropped {
                    app.hide();
                }
            });
        });
        self.drag = Some((drag, timer));
        self.ui.set_dragging(true);
    }

    /// Print key: start the screenshot tool and get out of its picture once the screen is frozen.
    fn screenshot(&mut self) {
        let tool = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("doroshell-screenshot")));
        let child = tool.filter(|t| std::fs::metadata(t).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)).and_then(|t| std::process::Command::new(t).arg("--notify").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).spawn().ok());
        let Some(mut child) = child else { return self.warn("DoroShell Screenshot is unavailable.") };
        std::thread::spawn(move || {
            let mut line = String::new();
            if child.stdout.take().is_some_and(|out| BufReader::new(out).read_line(&mut line).is_ok()) && line == "FROZEN\n" {
                post(App::hide);
            }
            let _ = child.wait();
        });
    }
}

/// X11 window of the menu, when the toolkit runs on X11.
fn xid(ui: &Start) -> Option<u32> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    ui.window()
        .with_winit_window(|window| match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(handle) => Some(handle.window as u32),
            RawWindowHandle::Xcb(handle) => Some(handle.window.get()),
            _ => None,
        })
        .flatten()
}

/// Close on loss of focus, as a popup does; a drag keeps the menu up.
fn watch_focus() {
    with(|app| {
        app.ui.window().on_winit_window_event(|_, event| {
            if matches!(event, winit::event::WindowEvent::ScaleFactorChanged { .. }) {
                // The display scale changed while the menu is open: lay it out again for the new one.
                slint::Timer::single_shot(Duration::ZERO, || {
                    act(|app| {
                        if app.ui.window().is_visible() {
                            app.present();
                        }
                    })
                });
            }
            if matches!(event, winit::event::WindowEvent::Focused(false)) {
                // Mapping the window reports focus lost and gained in one go: decide a moment later.
                slint::Timer::single_shot(Duration::from_millis(60), || {
                    act(|app| {
                        if app.drag.is_none() && app.ui.window().with_winit_window(|w| !w.has_focus()) == Some(true) {
                            app.hide();
                        }
                    });
                });
            }
            EventResult::Propagate
        });
    });
}

/// Identity of the running program file: a resident from an older installation makes way for a new one.
fn running_version() -> Option<String> {
    let meta = std::fs::metadata("/proc/self/exe").ok()?;
    Some(format!("{}-{}-{}-{}", meta.dev(), meta.ino(), meta.mtime(), meta.mtime_nsec()))
}

/// The lock a resident holds for its lifetime. The text inside keeps the earlier Qt program from
/// treating the lock as abandoned.
fn try_lock(path: &Path) -> Option<std::fs::File> {
    let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o644).custom_flags(libc::O_NOFOLLOW).open(path).ok()?;
    // SAFETY: flock on a descriptor owned by this function.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return None;
    }
    // The previous holder may have deleted the file between our open and lock.
    if std::fs::metadata(path).ok()?.ino() != file.metadata().ok()?.ino() {
        return None;
    }
    let host = gio::glib::host_name();
    let name = std::env::current_exe().ok().and_then(|exe| Some(exe.file_name()?.to_string_lossy().into_owned())).unwrap_or_default();
    file.set_len(0).ok()?;
    write!(file, "{}\n{name}\n{host}\n", std::process::id()).ok()?;
    Some(file)
}

/// Answer one client of the resident: `PING <version>` or `TOGGLE <version>`.
fn serve(mut stream: UnixStream, version: &str) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut line = Vec::new();
    let _ = BufReader::new((&stream).take(129)).read_until(b'\n', &mut line);
    if line.len() > 128 || line.last() != Some(&b'\n') {
        return true;
    }
    let text = String::from_utf8_lossy(&line);
    let parts: Vec<&str> = text.trim().split(' ').collect();
    if parts.len() != 2 || !["PING", "TOGGLE"].contains(&parts[0]) {
        let _ = stream.write_all(b"ERROR\n");
    } else if parts[1] != version {
        let _ = stream.write_all(b"RELOAD\n");
        return false;
    } else {
        if parts[0] == "TOGGLE" {
            post(App::toggle);
        }
        let _ = stream.write_all(b"OK\n");
    }
    true
}

/// Reload the catalog whenever desktop entries are installed, changed or removed.
fn watch_catalog() {
    std::thread::spawn(|| {
        let context = gio::glib::MainContext::new();
        let _ = context.with_thread_default(|| {
            let monitor = gio::AppInfoMonitor::get();
            monitor.connect_changed(|_| {
                post(|app| {
                    app.catalog = Arc::new(model::load_catalog());
                    if let Ok(mut shared) = app.shared.lock() {
                        *shared = app.catalog.clone();
                    }
                    app.refresh();
                });
            });
            gio::glib::MainLoop::new(Some(&context), false).run();
        });
    });
}

fn select_backend() -> Result<(), slint::PlatformError> {
    // Software rendering: no GL context to create, so the menu appears sooner and works without a GPU.
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attributes| {
            let attributes = attributes.with_name("doroshell-start", "doroshell-start");
            if MENU_WINDOW.load(Ordering::Relaxed) {
                attributes.with_x11_window_type(vec![WindowType::Utility])
            } else {
                attributes
            }
        })
        .select()
}

fn helper(arguments: &[String]) -> ExitCode {
    // The helper must die with the menu that started it.
    // SAFETY: plain libc calls without pointers.
    let parent = unsafe { libc::getppid() };
    if parent == 1 || unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) } != 0 || unsafe { libc::getppid() } != parent {
        return ExitCode::from(1);
    }
    let rows = match arguments {
        [mode, path] if mode == "--list-folder" => browse::list_folder(Path::new(path)),
        [mode] if mode == "--read-recent-documents" && prefs::documents_enabled() => browse::read_documents(),
        _ => Err(String::new()),
    };
    let Ok(rows) = rows else { return ExitCode::from(1) };
    match std::io::stdout().write_all(Value::Array(rows).to_string().as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(1),
    }
}

const USAGE: &str = "Usage: doroshell-start [options]\n\nOptions:\n  -h, --help           Displays help on commandline options.\n  --background         Record recent foreground apps without opening Start\n  --screenshot <file>  Save the menu as an image and exit\n  --settings           Edit Start folder links and portrait\n  --portrait           Choose and frame a Start portrait\n";

fn run(arguments: &[String]) -> Result<u8, Box<dyn std::error::Error>> {
    let mut options: Vec<&str> = Vec::new();
    let mut shot: Option<String> = None;
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        match argument.as_str() {
            "-h" | "--help" | "--help-all" => {
                print!("{USAGE}");
                return Ok(0);
            }
            "--background" | "--settings" | "--portrait" => options.push(&argument[2..]),
            "--screenshot" => {
                options.push("screenshot");
                shot = rest.next().cloned();
                if shot.is_none() {
                    eprintln!("Missing value after '--screenshot'.");
                    return Ok(1);
                }
            }
            other => match other.strip_prefix("--screenshot=") {
                Some(file) => {
                    options.push("screenshot");
                    shot = Some(file.into());
                }
                None if other.starts_with('-') => {
                    eprintln!("Unknown option '{}'.", other.trim_start_matches('-'));
                    return Ok(1);
                }
                None => {}
            },
        }
    }
    options.dedup();
    if options.contains(&"settings") || options.contains(&"portrait") {
        if options.len() != 1 {
            return Ok(2);
        }
        select_backend()?;
        let quit = || drop(slint::quit_event_loop());
        if options[0] == "settings" { prefs::edit_folder_preferences(quit)? } else { prefs::edit_portrait(quit)? }
        slint::run_event_loop_until_quit()?;
        return Ok(0);
    }
    if let Some(file) = shot {
        select_backend()?;
        App::new(model::load_catalog())?;
        with(|app| {
            app.prepare();
            app.present();
        });
        let saved = Rc::new(std::cell::Cell::new(false));
        let result = saved.clone();
        slint::Timer::single_shot(Duration::from_millis(250), move || {
            let picture = with(|app| app.ui.window().take_snapshot().ok()).flatten();
            result.set(picture.is_some_and(|p| image::save_buffer(&file, p.as_bytes(), p.width(), p.height(), image::ColorType::Rgba8).is_ok()));
            let _ = slint::quit_event_loop();
        });
        slint::run_event_loop_until_quit()?;
        return Ok(u8::from(!saved.get()));
    }

    let background = options.contains(&"background");
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute()) else { return Ok(1) };
    let display = std::env::var("DISPLAY").unwrap_or_default();
    let hash = gio::glib::compute_checksum_for_bytes(gio::glib::ChecksumType::Sha256, &gio::glib::Bytes::from(display.as_bytes())).ok_or("no checksum")?;
    let endpoint = runtime.join(format!("doroshell-native-start-{}", &hash.as_str()[..16]));
    let lock_path = PathBuf::from(format!("{}.lock", endpoint.display()));
    // Winit never sees Xft.dpi change after it starts, so a resident from another scale makes way too.
    let Some(version) = running_version().map(|v| format!("{v}-{}", x11::ui_scale())) else { return Ok(1) };
    let mut lock = try_lock(&lock_path);
    if lock.is_none() {
        // Another process is resident: ask it to toggle, or to make way if it is an older build.
        let Some(mut socket) = (0..20).find_map(|_| UnixStream::connect(&endpoint).ok().or_else(|| {
            std::thread::sleep(Duration::from_millis(50));
            None
        })) else { return Ok(1) };
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        socket.write_all(format!("{} {version}\n", if background { "PING" } else { "TOGGLE" }).as_bytes())?;
        let mut response = String::new();
        let _ = socket.read_to_string(&mut response);
        if response == "OK\n" {
            return Ok(0);
        }
        let deadline = Instant::now() + Duration::from_millis(2500);
        while response == "RELOAD\n" && lock.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
            lock = try_lock(&lock_path);
        }
        if lock.is_none() {
            return Ok(1);
        }
    }
    let _ = std::fs::remove_file(&endpoint);
    let listener = UnixListener::bind(&endpoint)?;
    std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600))?;
    select_backend()?;
    App::new(model::load_catalog())?;
    watch_focus();
    watch_catalog();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if !serve(stream, &version) {
                // A newer program was installed: stop answering and let it take over.
                drop(listener);
                let _ = slint::invoke_from_event_loop(|| drop(slint::quit_event_loop()));
                return;
            }
        }
    });
    if let (Some(shared), Ok(exe)) = (with(|app| app.shared.clone()), std::env::current_exe()) {
        focus::start(shared, exe);
    }
    // DoroClipboard keeps a copy pasteable after its source closes. A second start finds the first and leaves.
    if let Some(service) = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("doroshell-clipboard"))) {
        std::thread::spawn(move || std::process::Command::new(service).stdin(std::process::Stdio::null()).status());
    }
    if !background {
        with(App::toggle);
    }
    slint::run_event_loop_until_quit()?;
    drop(lock);
    Ok(0)
}

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().is_some_and(|a| a == "--list-folder" || a == "--read-recent-documents") {
        return helper(&arguments);
    }
    match run(&arguments) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("doroshell-start: {error}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Key, WindowAdapter, WindowEvent};

    #[test]
    fn places_collapse_separators_and_keep_system_groups() {
        let folder = |label: &str, visible: bool| json!({"label": label, "path": format!("/{label}"), "visible": visible});
        let sep = json!({"type": "separator"});
        let prefs = json!({"folders": [sep, folder("a", true), sep, sep, folder("hidden", false), sep, folder("b", true), sep], "hiddenSystemLinks": ["Computer", "Printers"]});
        let rows = place_controls(&prefs, &|id| id == "lxqt-config.desktop");
        let labels: Vec<String> = rows.iter().map(|act| link(act, 0.0)).map(|l| if l.kind == 1 { "-".into() } else { format!("{}{}", l.label, if l.enabled { "" } else { "!" }) }).collect();
        assert_eq!(labels, ["a", "-", "b", "-", "Games", "-", "Control Panel", "Network connections!", "Default programs!"]);
        // Only separators: no rows and no line above the system links.
        let rows = place_controls(&json!({"folders": [sep, sep], "hiddenSystemLinks": ["Games", "Computer"]}), &|_| false);
        assert_eq!(link(&rows[0], 0.0).label, "Control Panel");
        // DoroShell's own Control Panel wins over LXQt's Configuration Center.
        let rows = place_controls(&json!({}), &|id| id.ends_with("-settings.desktop") || id == "lxqt-config.desktop");
        assert!(rows.iter().any(|act| matches!(act, Act::App(label, Some(id)) if label == "Control Panel" && id == "doroshell-settings.desktop")));
        assert_eq!(ini("[A]\nname=x\n[Theme]\nname = polar\n", "Theme", "name").as_deref(), Some("polar"));
    }

    /// Not a check but a helper for runs on a private display: a normal window of class
    /// DoroFixture that writes the path of a file dropped on it to $DOROSHELL_DROP_FILE.
    #[test]
    #[ignore]
    fn drop_target_window() {
        let hook = |attributes: winit::window::WindowAttributes| attributes.with_name("regression", "DoroFixture");
        slint::BackendSelector::new().backend_name("winit".into()).renderer_name("software".into()).with_winit_window_attributes_hook(hook).select().unwrap();
        let ui = Preferences::new().unwrap();
        ui.set_page(3);
        ui.set_message("Drop target".into());
        ui.window().on_winit_window_event(|_, event| {
            if let winit::event::WindowEvent::DroppedFile(path) = event {
                std::fs::write(std::env::var_os("DOROSHELL_DROP_FILE").unwrap(), path.to_string_lossy().as_bytes()).unwrap();
            }
            EventResult::Propagate
        });
        ui.run().unwrap();
    }

    struct Headless(Rc<MinimalSoftwareWindow>);
    impl slint::platform::Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }
    }
    fn press(ui: &Start, text: impl Into<slint::SharedString>) {
        let text = text.into();
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    }
    fn names(ui: &Start) -> Vec<String> {
        ui.get_apps().iter().map(|row| row.name.to_string()).collect()
    }
    fn menu(ui: &Start) -> Vec<String> {
        ui.get_menu_rows().iter().map(|row| row.label.to_string()).collect()
    }

    /// Catalog, saved files and the window against a throw-away home. It runs in a child process
    /// so the XDG variables are set before GLib reads them, and no test changes the environment.
    #[test]
    fn fixture_home() {
        let Some(home) = std::env::var_os("DOROSHELL_START_FIXTURE").map(PathBuf::from) else {
            let home = std::env::temp_dir().join(format!("doroshell-start-test-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(home.join("data/applications")).unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::fixture_home", "--nocapture", "--test-threads=1"])
                .env("DOROSHELL_START_FIXTURE", &home)
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", home.join("config"))
                .env("XDG_DATA_HOME", home.join("data"))
                .env("XDG_DATA_DIRS", home.join("system"))
                .env("XDG_CONFIG_DIRS", home.join("system"))
                .env_remove("DISPLAY")
                .env_remove("WAYLAND_DISPLAY")
                .status()
                .unwrap();
            std::fs::remove_dir_all(&home).unwrap();
            return assert!(child.success());
        };
        let apps_dir = home.join("data/applications");
        let launched = home.join("launched");
        let desktop = format!("[Desktop Entry]\nType=Application\nName=Café Editor\nExec=/usr/bin/touch {}\nStartupWMClass=FixtureWM\nKeywords=words;script;\n", launched.display());
        std::fs::write(apps_dir.join("fixture.desktop"), &desktop).unwrap();
        std::fs::write(apps_dir.join("hidden.desktop"), format!("{desktop}NoDisplay=true\n")).unwrap();
        let mut apps = model::load_catalog();
        assert_eq!(apps.len(), 1, "catalog visibility");
        assert_eq!(model::search_apps(&apps, "CAFE scr"), ["fixture.desktop"]);
        assert_eq!(model::identify_app(&apps, &[], &["fixturewm".into()]).as_deref(), Some("fixture.desktop"));
        assert_eq!(model::identify_app(&apps, &[apps_dir.join("fixture.desktop").to_string_lossy().into_owned()], &[]).as_deref(), Some("fixture.desktop"));

        // Pins: saved, and never written over a file that changed meanwhile.
        let mut pins = model::read_pins(&apps);
        pins.save(&json!(["fixture.desktop"]), true).unwrap();
        assert_eq!(model::read_pins(&apps).value, json!(["fixture.desktop"]));
        std::fs::write(model::config_path("favorites.json"), "[ \"owner.desktop\" ]").unwrap();
        assert!(pins.save(&json!(["lost"]), true).is_err(), "never overwrite changed pin file");
        assert_eq!(std::fs::read(model::config_path("favorites.json")).unwrap(), b"[ \"owner.desktop\" ]");

        // Recent programs.
        let record = |id: &str| model::update_history(id, None, false, None, None).unwrap();
        record("one.desktop");
        record("two.desktop");
        record("one.desktop");
        assert_eq!(model::recent_items(&model::read_recent().value, 0), ["one.desktop", "two.desktop"]);
        model::update_history("", None, false, Some(1), Some(1)).unwrap();
        assert_eq!(model::read_recent().value["items"], json!([]), "no invented times");
        record("timed.desktop");
        assert!(model::recent_items(&model::read_recent().value, model::now() + 86401).is_empty(), "retention");
        assert_eq!(model::recent_items(&model::read_recent().value, model::now()), ["timed.desktop"]);
        model::update_history("", Some(false), false, None, None).unwrap();
        record("private.desktop");
        assert_eq!(model::read_recent().value["items"], json!([]), "disabled history");
        let recent = model::config_path("recent.json");
        std::fs::write(&recent, r#"{"enabled":false,"enabled":true,"items":[]}"#).unwrap();
        assert!(!model::read_recent().error.is_empty(), "ambiguous recording setting refused");
        std::fs::remove_file(&recent).unwrap();
        std::os::unix::fs::symlink(model::config_path("favorites.json"), &recent).unwrap();
        assert!(!model::read_recent().error.is_empty(), "reject symlink");
        std::fs::remove_file(&recent).unwrap();

        // One Slint platform per process: every window check follows from here.
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();

        // Folder-link editor: rename the first link and save.
        prefs::edit_folder_preferences(|| {}).unwrap();
        let editor = prefs::open_window().unwrap();
        editor.invoke_label_edited(0, "My home".into());
        editor.invoke_add_separator();
        editor.invoke_remove();
        editor.invoke_save();
        assert!(!prefs::is_open(), "saving closes the editor");
        let saved = model::read_preference("folders.json", json!({})).value;
        let folders = saved["folders"].as_array().unwrap();
        assert!(folders.len() == 6 && folders[0]["label"] == "My home" && folders[0].get("type").is_none() && saved["version"] == 1);
        // A separator makes it a version 2 file; the portrait crop page saves its frame.
        let picture = home.join("portrait.png");
        image::RgbImage::from_pixel(40, 20, image::Rgb([0xb1, 0x27, 0xcd])).save(&picture).unwrap();
        prefs::edit_folder_preferences(|| {}).unwrap();
        let editor = prefs::open_window().unwrap();
        editor.invoke_add_separator();
        editor.invoke_move(-1);
        editor.invoke_choose_portrait();
        assert_eq!(editor.get_page(), 1);
        editor.invoke_go(picture.to_string_lossy().as_ref().into());
        assert_eq!((editor.get_page(), editor.get_clip_x(), editor.get_clip_side()), (2, 10, 20));
        editor.invoke_crop_shift(1.0, 0.0);
        assert_eq!(editor.get_clip_x(), 0, "dragging right shows the left part");
        editor.invoke_crop_done();
        editor.invoke_save();
        let saved = model::read_preference("folders.json", json!({})).value;
        assert!(saved["version"] == 2 && saved["folders"][5] == json!({"type": "separator"}) && saved["portrait"] == json!(picture.to_string_lossy()));
        assert_eq!(saved["portraitCrop"], json!({"x": 0.25, "y": 0.5, "zoom": 1.0}));
        assert!(prefs::valid(&saved));

        // The menu itself: eight pins, the saved portrait and both groups of places.
        let pin_ids: Vec<String> = (0..8).map(|i| format!("app-{i}.desktop")).collect();
        for (i, id) in pin_ids.iter().enumerate() {
            std::fs::write(apps_dir.join(id), desktop.replace("Café Editor", &format!("Sample {i}")).replace("FixtureWM", "Other")).unwrap();
        }
        let saved_pins = model::to_json(&json!(pin_ids));
        std::fs::write(model::config_path("favorites.json"), &saved_pins).unwrap();
        apps = model::load_catalog();
        assert_eq!(apps.len(), 9);
        App::new(apps).unwrap();
        let ui = with(|app| {
            app.prepare();
            app.ui.clone_strong()
        })
        .unwrap();
        ui.show().unwrap();
        window.set_size(slint::PhysicalSize::new(508, 634));
        assert_eq!(names(&ui).len(), 8);
        assert!(ui.get_pinned() && ui.get_can_reorder() && !ui.get_show_recent());
        assert_eq!(ui.get_links().iter().filter(|l| l.kind == 1).count(), 3, "the saved separator and one divider above each system group");
        assert!(ui.get_clip_side() == 20 && ui.get_clip_x() == 0, "saved portrait crop is shown");

        // Typing searches without clicking the field; arrows enter the list; Escape works in stages.
        for c in "caf".chars() {
            press(&ui, c);
        }
        assert_eq!(names(&ui), ["Café Editor"]);
        press(&ui, Key::Escape);
        assert_eq!((ui.get_query().as_str(), names(&ui).len()), ("", 8));
        ui.invoke_programs();
        assert!(ui.get_browsing() && names(&ui).len() == 9 && names(&ui)[0] == "Café Editor");
        press(&ui, Key::DownArrow);
        press(&ui, Key::DownArrow);
        assert_eq!((ui.get_zone(), ui.get_current()), (1, 1));
        press(&ui, Key::RightArrow);
        assert_eq!(ui.get_zone(), 2, "Right moves to the places");
        press(&ui, Key::DownArrow);
        assert_eq!(ui.get_rcurrent(), 1);
        press(&ui, Key::LeftArrow);
        assert_eq!((ui.get_zone(), ui.get_current()), (1, 1), "Left returns to the selected result");
        press(&ui, Key::UpArrow);
        press(&ui, Key::UpArrow);
        assert_eq!(ui.get_zone(), 0, "Up at the first row returns to search");
        press(&ui, Key::Escape);
        assert!(!ui.get_browsing() && ui.window().is_visible());

        // Context menu: unpin, then pin again at the end; reorder by drop.
        with(|app| app.context_menu("app-0.desktop", 10.0, 10.0));
        assert_eq!(menu(&ui), ["Unpin", "Move pin up", "Move pin down", "Properties…"]);
        assert!(!ui.get_menu_rows().row_data(1).unwrap().enabled, "the first pin cannot move up");
        press(&ui, Key::Return);
        assert!(!ui.get_menu_open() && names(&ui).len() == 7);
        with(|app| app.context_menu("app-0.desktop", 10.0, 10.0));
        assert_eq!(menu(&ui), ["Pin application", "Properties…"]);
        press(&ui, Key::DownArrow);
        press(&ui, Key::Return);
        assert!(ui.get_dialog_open() && ui.get_dialog_text().contains("fixture") == false && ui.get_dialog_text().contains("app-0.desktop"));
        press(&ui, Key::Return);
        ui.invoke_reorder("app-7.desktop".into(), "app-1.desktop".into(), false);
        assert_eq!(names(&ui)[..2], ["Sample 7", "Sample 1"]);
        assert_eq!(model::read_pins(&[]).value[0], "app-7.desktop");
        assert!(std::fs::read_dir(model::config_path("")).unwrap().flatten().any(|f| f.file_name().to_string_lossy().starts_with("favorites.json.backup-")));

        // Options: nested levels, and a session question that defaults to Cancel.
        with(|app| app.options_menu(0.0, 0.0));
        ui.invoke_menu_activated(2);
        assert_eq!((ui.get_menu_title().as_str(), menu(&ui).len()), ("Recent program count", 6));
        press(&ui, Key::Escape);
        assert!(ui.get_menu_open() && ui.get_menu_title().is_empty(), "Escape leaves one level");
        ui.invoke_menu_activated(0);
        assert_eq!(model::read_recent().value["enabled"], false, "recording switched off");
        with(|app| app.options_menu(0.0, 0.0));
        assert!(!ui.get_menu_rows().row_data(0).unwrap().checked);
        ui.invoke_menu_activated(0);
        assert_eq!(model::read_recent().value["enabled"], true, "recording switched back on");
        with(|app| {
            app.power.insert("shutdown", true);
            app.dialog("Shut down", "Shut down this computer?", &["Yes", "Cancel"], Act::Confirmed("shutdown".into()));
        });
        press(&ui, Key::Return);
        assert!(!ui.get_dialog_open() && ui.window().is_visible(), "Enter on the default button cancels");

        // Enter launches through GIO, records the program and closes the menu.
        for c in "cafe".chars() {
            press(&ui, c);
        }
        press(&ui, Key::Return);
        assert!(!ui.window().is_visible(), "a launch closes Start");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !launched.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(launched.exists(), "the desktop entry ran");
        assert_eq!(model::read_recent().value["items"], json!(["fixture.desktop"]));

        // Reopening shows Recent programs; render what the user would see and keep it.
        with(App::prepare);
        ui.show().unwrap();
        assert!(ui.get_show_recent());
        let (width, height) = (508usize, 634usize);
        let mut buffer = vec![slint::Rgb8Pixel::default(); width * height];
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width);
        });
        let pixel = |x: usize, y: usize| buffer[y * width + x];
        assert!(pixel(5, 300).r > pixel(5, 300).g, "frame is Doro pink");
        assert!(pixel(150, 400).r > 230 && pixel(150, 400).b > 200, "application panel is light");
        assert_eq!((pixel(406, 46).r, pixel(406, 46).g, pixel(406, 46).b), (0xb1, 0x27, 0xcd), "saved portrait is displayed in its frame");
        let bytes: Vec<u8> = buffer.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        if let Some(out) = std::env::var_os("DOROSHELL_START_PNG") {
            image::RgbImage::from_raw(width as u32, height as u32, bytes).unwrap().save(out).unwrap();
        }

        // A theme preset: Heretic's red glass frame, a dark list well and a light search field.
        std::fs::create_dir_all(model::config_home().join("doroshell")).unwrap();
        std::fs::write(model::config_home().join("doroshell/theme.conf"), "[Theme]\nname=heretic\n").unwrap();
        std::fs::write(model::config_home().join("doroshell/start-theme.qss"), "").unwrap();
        with(App::prepare);
        ui.show().unwrap();
        window.request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut buffer, width);
        });
        let pixel = |x: usize, y: usize| buffer[y * width + x];
        assert!(pixel(5, 300).r > 2 * pixel(5, 300).g.max(10), "frame is red glass");
        assert!(pixel(150, 400).r < 60, "application list is a dark well");
        assert!(pixel(250, 596).r > 200 && pixel(250, 596).g > 180, "search field is light");
        if let Some(out) = std::env::var_os("DOROSHELL_START_THEMED_PNG") {
            let bytes: Vec<u8> = buffer.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
            image::RgbImage::from_raw(width as u32, height as u32, bytes).unwrap().save(out).unwrap();
        }
    }
}
