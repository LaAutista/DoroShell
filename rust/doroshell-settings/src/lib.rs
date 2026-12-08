// SPDX-License-Identifier: GPL-2.0-or-later
//! DoroShell Settings hub: links to the DoroShell tools, theme and cursor pages.
pub mod hub;

use slint::{CloseRequestResponse, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::path::{Path, PathBuf};
use std::rc::Rc;

slint::include_modules!();

const THEME_TAB: i32 = 4;

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

/// Run a theme or cursor helper off the UI thread; the pages stay disabled until it ends.
fn run_helper(ui: &Hub, exe: &Option<PathBuf>, args: Vec<String>, theme: bool) {
    let Some(exe) = exe.clone() else { return };
    if ui.get_busy() {
        return;
    }
    let show = move |ui: &Hub, text: &str| if theme { ui.set_theme_status(text.into()) } else { ui.set_cursor_status(text.into()) };
    ui.set_busy(true);
    show(ui, "Working…");
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let result = hub::run(&exe, &args);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let text = match result {
                Ok(output) if args == ["--status"] => match hub::theme_status(&output) {
                    Some((index, managed)) => {
                        ui.set_preset(index as i32);
                        if managed { format!("Current DoroShell theme: {}", hub::PRESETS[index].1) } else { "Using existing desktop settings.".into() }
                    }
                    None => output,
                },
                Ok(output) | Err(output) => output,
            };
            show(&ui, if text.trim().is_empty() { "Done." } else { text.trim() });
            ui.set_busy(false);
        });
    });
}

fn show_folder(ui: &Hub, dir: &Path) {
    ui.set_chooser_dir(dir.to_string_lossy().as_ref().into());
    ui.set_chooser_items(model(hub::listing(dir).into_iter().map(|(name, folder)| FileItem { name: name.into(), folder }).collect()));
}

/// Fill the window and connect it. `bin` is the directory the sibling programs are taken from.
pub fn wire(ui: &Hub, bin: &Path) {
    let links = Rc::new(hub::links(bin));
    let mut pages = vec![Vec::new(); 5];
    for (id, link) in links.iter().enumerate() {
        let (enabled, note) = match &link.target {
            hub::Target::Command(path, _) => (path.is_some(), "This native component is unavailable.".to_string()),
            hub::Target::Desktop(ids) => (hub::entry(ids).is_some(), format!("Missing {}", ids[0])),
        };
        pages[link.page].push(Entry { id: id as i32, label: link.label.into(), enabled, note: note.into() });
    }
    ui.set_pages(model(pages.into_iter().map(model).collect()));
    ui.set_presets(model(hub::PRESETS.iter().map(|(_, label)| SharedString::from(*label)).collect()));
    ui.set_sources(model(hub::SOURCES.iter().map(|(_, label)| SharedString::from(*label)).collect()));

    let weak = ui.as_weak();
    ui.on_activate(move |id| {
        if let (Some(ui), Err(message)) = (weak.upgrade(), hub::open(&links[id as usize].target)) {
            ui.set_error(message.into());
        }
    });

    let theme = hub::executable(&bin.join("doroshell-theme"));
    ui.set_theme_available(theme.is_some());
    if theme.is_none() {
        ui.set_theme_status("The native DoroShell theme component is unavailable.".into());
    }
    let (weak, exe) = (ui.as_weak(), theme.clone());
    ui.on_theme(move |operation| {
        let Some(ui) = weak.upgrade() else { return };
        let mut args = vec![operation.to_string()];
        if operation != "--restore" {
            args.push(hub::PRESETS[ui.get_preset() as usize].0.into());
        }
        run_helper(&ui, &exe, args, true);
    });
    let weak = ui.as_weak();
    ui.on_tab_changed(move |index| {
        if let (THEME_TAB, Some(ui)) = (index, weak.upgrade()) {
            run_helper(&ui, &theme, vec!["--status".into()], true);
        }
    });

    let cursor = hub::executable(&bin.join("doroshell-cursor"));
    ui.set_cursor_available(cursor.is_some());
    if cursor.is_none() {
        ui.set_cursor_status("The native cursor component is unavailable.".into());
    }
    let weak = ui.as_weak();
    ui.on_cursor(move |operation| {
        let Some(ui) = weak.upgrade() else { return };
        match hub::cursor_args(&operation, hub::SOURCES[ui.get_source() as usize].0, &ui.get_cursor_file(), ui.get_pink()) {
            Ok(args) => run_helper(&ui, &cursor, args, false),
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

    // A running theme or cursor operation is never abandoned half-way: closing waits for it.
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
