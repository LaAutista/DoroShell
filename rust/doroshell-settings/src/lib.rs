// SPDX-License-Identifier: GPL-2.0-or-later
//! DoroShell Settings: a control panel for the DoroShell tools, theme, scaling and cursor.
pub mod hub;

use slint::{CloseRequestResponse, Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

slint::include_modules!();

/// The page that lists search results.
const SEARCH: i32 = -1;

type Step = (PathBuf, Vec<String>);

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

/// The icon theme LXQt is using.
pub fn icon_theme() -> String {
    let conf = std::fs::read_to_string(gio::glib::user_config_dir().join("lxqt/lxqt.conf")).unwrap_or_default();
    conf.lines().find_map(|line| line.strip_prefix("icon_theme=")).map(str::trim).filter(|theme| !theme.is_empty()).unwrap_or("hicolor").into()
}

/// The first of `names` that `theme` has, at `size` pixels.
pub fn icon(theme: &str, names: &[&str], size: u16) -> Option<slint::Image> {
    names.iter().find_map(|name| slint::Image::load_from_path(&freedesktop_icons::lookup(name).with_size(size).with_theme(theme).find()?).ok())
}

fn swatch(label: &str, row: &[[u8; 3]; 8]) -> Swatch {
    let [base, window, ink, muted, accent, selection, side, edge] = row.map(|[r, g, b]| Color::from_rgb_u8(r, g, b));
    Swatch { label: label.into(), base, window, ink, muted, accent, selection, side, edge }
}

/// Draw the window itself in the colours of preset `index`.
fn paint(ui: &Hub, index: usize) {
    let Some(s) = ui.get_swatches().row_data(index) else { return };
    let dark = |c: Color| (299 * c.red() as u32 + 587 * c.green() as u32 + 114 * c.blue() as u32) < 128_000;
    // Text on a fill: white on dark fills, the palette's ink (or black) on light ones.
    let on = |fill: Color| if dark(fill) { Color::from_rgb_u8(255, 255, 255) } else if dark(s.ink) { s.ink } else { Color::from_rgb_u8(0, 0, 0) };
    let theme = ui.global::<Theme>();
    theme.set_base(s.base);
    theme.set_window(s.window);
    theme.set_ink(s.ink);
    theme.set_muted(s.muted);
    theme.set_accent(s.accent);
    theme.set_selection(s.selection);
    theme.set_side(s.side);
    theme.set_edge(s.edge);
    theme.set_on_selection(on(s.selection));
    theme.set_on_side(on(s.side));
}

/// Run helper programs one after another off the UI thread; the window stays busy until they end.
/// `done` gets their merged output, or the failure of the first that failed.
fn run_steps(ui: &Hub, steps: Vec<Step>, done: impl FnOnce(&Hub, Result<String, String>) + Send + 'static) {
    if ui.get_busy() || steps.is_empty() {
        return;
    }
    ui.set_busy(true);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let (mut output, mut failure) = (String::new(), None);
        for (exe, args) in &steps {
            match hub::run(exe, args) {
                Ok(text) => output.push_str(&text),
                Err(text) => {
                    failure = Some(text);
                    break;
                }
            }
        }
        let result = failure.map_or(Ok(output), Err);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_busy(false);
            done(&ui, result);
        });
    });
}

/// Ask doroshell-theme what is in effect and show it. The pending choices are reset to it, unless `keep`
/// (after a failed Apply: what was chosen stays chosen, to try again).
fn refresh(ui: &Hub, theme: &Option<PathBuf>, keep: bool) {
    let Some(exe) = theme.clone() else { return };
    run_steps(ui, vec![(exe, vec!["--status".into()])], move |ui, result| {
        let text = match result.as_deref().map(|output| (output, hub::theme_status(output))) {
            Ok((_, Some((index, managed, dark)))) => {
                // An unmanaged desktop has no DoroShell preset in effect: no tile is selected.
                let current = if managed { index as i32 } else { -1 };
                ui.set_current_preset(current);
                ui.set_current_dark_apps(dark);
                if !keep {
                    ui.set_preset(current);
                    ui.set_dark_apps(dark);
                }
                paint(ui, index);
                if managed { format!("Current DoroShell theme: {}", hub::PRESETS[index].1) } else { "Using the desktop's own theme. Choose a DoroShell theme and press Apply.".into() }
            }
            Ok((output, None)) => output.trim().into(),
            Err(output) => output.trim().into(),
        };
        ui.set_theme_status(text.into());
    });
}

/// The helper runs that turn the pending theme, application appearance and scale into the current ones.
fn changes(ui: &Hub, theme: &Option<PathBuf>, display: &Option<PathBuf>) -> Vec<Step> {
    let mut steps = Vec::new();
    let apps = (ui.get_dark_apps() != ui.get_current_dark_apps()).then(|| if ui.get_dark_apps() { "dark" } else { "light" });
    let preset = ui.get_preset();
    if let Some(exe) = theme {
        if preset >= 0 && preset != ui.get_current_preset() {
            let mut args = vec!["--apply".to_string(), hub::PRESETS[preset as usize].0.into()];
            args.extend(apps.map(|mode| ["--apps".into(), mode.into()]).into_iter().flatten());
            steps.push((exe.clone(), args));
        } else if let Some(mode) = apps {
            steps.push((exe.clone(), vec!["--apps".into(), mode.into()]));
        }
    }
    if let (Some(exe), true) = (display, ui.get_scale() != ui.get_current_scale()) {
        steps.push((exe.clone(), vec!["scale".into(), ui.get_scale().to_string()]));
    }
    steps
}

fn show_folder(ui: &Hub, dir: &Path) {
    ui.set_chooser_dir(dir.to_string_lossy().as_ref().into());
    ui.set_chooser_items(model(hub::listing(dir).into_iter().map(|(name, folder)| FileItem { name: name.into(), folder }).collect()));
}

/// Fill the window and connect it. `bin` is the directory the sibling programs are taken from.
pub fn wire(ui: &Hub, bin: &Path) {
    let icons = icon_theme();
    ui.set_categories(model(
        hub::CATEGORIES.iter().map(|(title, description, names)| Category { title: (*title).into(), description: (*description).into(), icon: icon(&icons, names, 48).unwrap_or_default() }).collect(),
    ));
    let links = Rc::new(hub::links(bin));
    let mut pages = vec![Vec::new(); hub::CATEGORIES.len()];
    for (id, link) in links.iter().enumerate() {
        let (enabled, note) = match &link.target {
            hub::Target::Command(path, _) => (path.is_some(), "not installed".to_string()),
            hub::Target::Desktop(ids) => (hub::entry(ids).is_some(), format!("missing {}", ids[0])),
        };
        pages[link.page].push(Entry { id: id as i32, label: link.label.into(), enabled, note: note.into() });
    }
    let entries: Rc<Vec<Entry>> = Rc::new(pages.iter().flatten().cloned().collect());
    ui.set_pages(model(pages.into_iter().map(model).collect()));
    ui.set_sources(model(hub::SOURCES.iter().map(|(_, label)| SharedString::from(*label)).collect()));

    // Search finds categories (negative ids: -1 - page) and links by their words.
    let search = move |query: &str| -> ModelRc<Entry> {
        let query = query.trim().to_lowercase();
        let found = |words: &str| words.to_lowercase().contains(&query);
        let mut rows: Vec<Entry> = hub::CATEGORIES
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, (title, description, _))| found(title) || found(description))
            .map(|(page, (title, _, _))| Entry { id: -1 - page as i32, label: (*title).into(), enabled: true, note: SharedString::new() })
            .collect();
        rows.extend(entries.iter().filter(|entry| found(&entry.label)).cloned());
        model(rows)
    };

    // Back and forward walk the pages visited, as in a file manager; a search page keeps its query.
    let history = Rc::new(RefCell::new((vec![(0, SharedString::new())], 0usize)));
    let show = {
        let (history, search) = (history.clone(), search.clone());
        move |ui: &Hub| {
            let (visited, at) = &*history.borrow();
            let (page, query) = visited[*at].clone();
            if page == SEARCH {
                ui.set_results(search(&query));
            }
            ui.set_search(query);
            ui.set_page(page);
            ui.set_can_back(*at > 0);
            ui.set_can_forward(at + 1 < visited.len());
        }
    };
    let (weak, visit, go) = (ui.as_weak(), history.clone(), show.clone());
    ui.on_navigate(move |page| {
        let Some(ui) = weak.upgrade() else { return };
        if page == ui.get_page() {
            return;
        }
        {
            let (visited, at) = &mut *visit.borrow_mut();
            visited.truncate(*at + 1);
            visited.push((page, if page == SEARCH { ui.get_search() } else { SharedString::new() }));
            *at += 1;
        }
        go(&ui);
    });
    let (weak, visit, go) = (ui.as_weak(), history.clone(), show.clone());
    ui.on_back(move || {
        let Some(ui) = weak.upgrade() else { return };
        let moved = {
            let (_, at) = &mut *visit.borrow_mut();
            at.checked_sub(1).map(|to| *at = to).is_some()
        };
        if moved {
            go(&ui);
        }
    });
    let (weak, visit) = (ui.as_weak(), history.clone());
    ui.on_forward(move || {
        let Some(ui) = weak.upgrade() else { return };
        let moved = {
            let (visited, at) = &mut *visit.borrow_mut();
            (*at + 1 < visited.len()).then(|| *at += 1).is_some()
        };
        if moved {
            show(&ui);
        }
    });

    let weak = ui.as_weak();
    ui.on_searched(move |text| {
        let Some(ui) = weak.upgrade() else { return };
        if text.trim().is_empty() {
            ui.invoke_navigate(0);
        } else if ui.get_page() == SEARCH {
            // Typing on the results page refines this history entry instead of adding one.
            let (visited, at) = &mut *history.borrow_mut();
            visited[*at].1 = text.clone();
            ui.set_results(search(&text));
        } else {
            ui.invoke_navigate(SEARCH);
        }
    });

    let weak = ui.as_weak();
    ui.on_activate(move |id| {
        let Some(ui) = weak.upgrade() else { return };
        if id < 0 {
            ui.invoke_navigate(-1 - id);
        } else if let Err(message) = hub::open(&links[id as usize].target) {
            ui.set_error(message.into());
        }
    });

    let theme = hub::executable(&bin.join("doroshell-theme"));
    let display = hub::executable(&bin.join("doroshell-display"));
    ui.set_theme_available(theme.is_some());
    ui.set_display_available(display.is_some());
    let palettes = theme.as_ref().and_then(|exe| hub::palettes(&hub::run(exe, &["--palettes".into()]).ok()?));
    if let Some(rows) = palettes {
        ui.set_swatches(model(hub::PRESETS.iter().zip(&rows).map(|((_, label), row)| swatch(label, row)).collect()));
    }
    let scale = hub::saved_scale();
    ui.set_current_scale(scale);
    ui.set_scale(scale);
    refresh(ui, &theme, false);

    let (weak, exe) = (ui.as_weak(), theme.clone());
    ui.on_theme(move |operation| {
        let (Some(ui), Some(path)) = (weak.upgrade(), exe.clone()) else { return };
        let exe = exe.clone();
        run_steps(&ui, vec![(path, vec![operation.to_string()])], move |ui, result| match result {
            Ok(_) => refresh(ui, &exe, false),
            Err(output) => ui.set_error(output.trim().into()),
        });
    });

    // Apply and OK run the changes; OK closes once they succeed.
    let apply = {
        let (theme, display) = (theme.clone(), display.clone());
        move |ui: &Hub, close: bool| {
            let steps = changes(ui, &theme, &display);
            if steps.is_empty() {
                if close {
                    let _ = ui.hide();
                }
                return;
            }
            let theme = theme.clone();
            run_steps(ui, steps, move |ui, result| {
                // The scale that was saved, whatever step failed after saving it.
                ui.set_current_scale(hub::saved_scale());
                match result {
                    Ok(_) if close => {
                        let _ = ui.hide();
                    }
                    Ok(_) => refresh(ui, &theme, false),
                    Err(output) => {
                        ui.set_error(output.trim().into());
                        refresh(ui, &theme, true);
                    }
                }
            });
        }
    };
    let (weak, run) = (ui.as_weak(), apply.clone());
    ui.on_apply(move || {
        if let Some(ui) = weak.upgrade() {
            run(&ui, false);
        }
    });
    let weak = ui.as_weak();
    ui.on_ok(move || {
        if let Some(ui) = weak.upgrade() {
            apply(&ui, true);
        }
    });

    let cursor = hub::executable(&bin.join("doroshell-cursor"));
    ui.set_cursor_available(cursor.is_some());
    let weak = ui.as_weak();
    ui.on_cursor(move |operation| {
        let (Some(ui), Some(exe)) = (weak.upgrade(), cursor.clone()) else { return };
        match hub::cursor_args(&operation, hub::SOURCES[ui.get_source() as usize].0, &ui.get_cursor_file(), ui.get_pink()) {
            Ok(args) => {
                ui.set_cursor_status("Working…".into());
                run_steps(&ui, vec![(exe, args)], |ui, result| {
                    let text = result.unwrap_or_else(|failure| failure);
                    ui.set_cursor_status(if text.trim().is_empty() { "Done.".into() } else { text.trim().into() });
                });
            }
            Err(message) => ui.set_cursor_status(message.into()),
        }
    });

    let weak = ui.as_weak();
    ui.on_browse(move || {
        let Some(ui) = weak.upgrade() else { return };
        let typed = PathBuf::from(ui.get_cursor_file().as_str());
        let start = typed.parent().filter(|dir| dir.is_dir()).map(Path::to_path_buf).or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| "/".into());
        show_folder(&ui, &start);
        ui.set_choosing(true);
    });
    let weak = ui.as_weak();
    ui.on_pick(move |index| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(item) = ui.get_chooser_items().row_data(index as usize) else { return };
        let dir = PathBuf::from(ui.get_chooser_dir().as_str());
        if item.name == ".." {
            show_folder(&ui, dir.parent().unwrap_or(&dir));
        } else if item.folder {
            show_folder(&ui, &dir.join(item.name.as_str()));
        } else {
            ui.set_cursor_file(dir.join(item.name.as_str()).to_string_lossy().as_ref().into());
            ui.set_choosing(false);
        }
    });

    // A running theme, scale or cursor operation is never abandoned half-way: closing waits for it.
    let weak = ui.as_weak();
    ui.on_close_hub(move || {
        if let Some(ui) = weak.upgrade().filter(|ui| !ui.get_busy()) {
            let _ = ui.hide();
        }
    });
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || match weak.upgrade() {
        Some(ui) if ui.get_busy() => CloseRequestResponse::KeepWindowShown,
        _ => CloseRequestResponse::HideWindow,
    });
}
