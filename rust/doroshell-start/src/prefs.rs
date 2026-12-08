// SPDX-License-Identifier: GPL-2.0-or-later
//! Folder-link, system-link and portrait preferences (folders.json) and the window that edits them.
use crate::model::{int, read_preference, Preference};
use crate::{FileRow, LinkRow, Preferences};
use serde_json::{json, Map, Value};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Label, saved key and icon of the standard folders.
pub const PLACES: [(&str, &str, &str); 6] = [
    ("Home", "HomeLocation", "user-home"),
    ("Documents", "DocumentsLocation", "folder-documents"),
    ("Downloads", "DownloadLocation", "folder-download"),
    ("Pictures", "PicturesLocation", "folder-pictures"),
    ("Music", "MusicLocation", "folder-music"),
    ("Videos", "MoviesLocation", "folder-videos"),
];
pub const SYSTEM_LINKS: [&str; 6] = ["Games", "Computer", "Control Panel", "Network connections", "Printers", "Default programs"];

/// Where a standard folder is on this system, from the XDG user directories.
pub fn standard_path(key: &str) -> Option<String> {
    use gio::glib::{user_special_dir, UserDirectory::*};
    let (directory, fallback) = match key {
        "HomeLocation" => return Some(crate::model::home().to_string_lossy().into_owned()),
        "DocumentsLocation" => (Documents, "Documents"),
        "DownloadLocation" => (Downloads, "Downloads"),
        "PicturesLocation" => (Pictures, "Pictures"),
        "MusicLocation" => (Music, "Music"),
        "MoviesLocation" => (Videos, "Videos"),
        _ => return None,
    };
    Some(user_special_dir(directory).unwrap_or_else(|| crate::model::home().join(fallback)).to_string_lossy().into_owned())
}

pub fn resolved(link: &Value) -> String {
    link.get("standard").and_then(Value::as_str).and_then(standard_path).unwrap_or_else(|| link.get("path").and_then(Value::as_str).unwrap_or("").to_string())
}

pub fn valid(settings: &Value) -> bool {
    let version = int(settings.get("version")).unwrap_or(0);
    let Some(folders) = settings.get("folders").and_then(Value::as_array) else { return false };
    if !(1..=2).contains(&version) || folders.len() > 100 {
        return false;
    }
    let folders_ok = folders.iter().all(|link| {
        let Some(o) = link.as_object() else { return false };
        if o.contains_key("type") {
            return version == 2 && o.len() == 1 && o["type"] == "separator";
        }
        let label = o.get("label").and_then(Value::as_str).unwrap_or("");
        let path = resolved(link);
        o.get("visible").is_some_and(Value::is_boolean)
            && !label.trim().is_empty()
            && label.chars().count() <= 100
            && o.get("icon").is_none_or(Value::is_string)
            && o.contains_key("standard") != o.contains_key("path")
            && path.starts_with('/')
            && !path.contains('\0')
    });
    let hidden_ok = settings.get("hiddenSystemLinks").is_none_or(|v| v.as_array().is_some_and(|list| list.iter().all(Value::is_string)));
    let portrait_ok = settings.get("portrait").is_none_or(|v| v.as_str().is_some_and(|p| p.is_empty() || p.starts_with('/')));
    let crop_ok = settings.get("portraitCrop").filter(|v| !v.is_null()).is_none_or(|v| {
        let within = |key: &str, low: f64, high: f64| v.get(key).and_then(Value::as_f64).is_some_and(|n| n >= low && n <= high);
        v.as_object().is_some_and(|c| c.len() == 3) && within("x", 0.0, 1.0) && within("y", 0.0, 1.0) && within("zoom", 1.0, 4.0)
    });
    folders_ok && hidden_ok && portrait_ok && crop_ok
}

pub fn default_folders(with_icons: bool) -> Value {
    PLACES
        .iter()
        .map(|(label, key, icon)| {
            let mut link = json!({"label": label, "standard": key, "visible": true});
            if with_icons {
                link["icon"] = json!(icon);
            }
            link
        })
        .collect()
}

pub fn folder_preference() -> Preference {
    let mut prefs = read_preference("folders.json", json!({"version": 1, "folders": default_folders(true)}));
    if prefs.error.is_empty() && !valid(&prefs.value) {
        prefs.error = "Invalid folder preferences. Original file preserved.".into();
    }
    prefs
}

pub fn document_preference() -> Preference {
    let mut p = read_preference("recent-documents.json", json!({"version": 1, "enabled": false}));
    let ok = p.value.as_object().is_some_and(|o| o.len() == 2 && int(o.get("version")) == Some(1) && o.get("enabled").is_some_and(Value::is_boolean));
    if p.error.is_empty() && !ok {
        p.error = "Invalid document-history preferences".into();
    }
    p
}

pub fn documents_enabled() -> bool {
    let p = document_preference();
    p.error.is_empty() && p.value["enabled"] == true
}

/// Square of a `width` x `height` picture shown for a crop centre (fractions) and zoom: x, y, side in pixels.
pub fn crop_rect(width: f64, height: f64, x: f64, y: f64, zoom: f64) -> (f64, f64, f64) {
    let side = (width.min(height) / zoom.clamp(1.0, 4.0)).max(1.0);
    let place = |centre: f64, size: f64| (centre.clamp(0.0, 1.0) * size - side / 2.0).clamp(0.0, (size - side).max(0.0));
    (place(x, width), place(y, height), side)
}

enum Picking {
    Add,
    Change(usize),
    Picture,
}

struct Editor {
    ui: Preferences,
    pref: Preference,
    settings: Map<String, Value>,
    links: Vec<Value>,
    rows: Rc<VecModel<LinkRow>>,
    picking: Picking,
    /// `--portrait`: only choose and frame a picture, then save.
    portrait_only: bool,
    picture: PathBuf,
    size: (f64, f64),
    centre: (f64, f64),
    done: Rc<dyn Fn()>,
}

thread_local!(static EDITOR: RefCell<Option<Rc<RefCell<Editor>>>> = const { RefCell::new(None) });

pub fn is_open() -> bool {
    EDITOR.with(|e| e.borrow().is_some())
}

fn row(link: &Value) -> LinkRow {
    let separator = link.get("type").is_some();
    LinkRow {
        label: link.get("label").and_then(Value::as_str).unwrap_or("").into(),
        path: if separator { String::new() } else { resolved(link) }.into(),
        visible: link.get("visible") == Some(&Value::Bool(true)),
        separator,
    }
}

impl Editor {
    fn insert(&mut self, link: Value) {
        if self.links.len() < 100 {
            self.rows.push(row(&link));
            self.links.push(link);
            self.ui.set_selected(self.links.len() as i32 - 1);
        }
    }
    fn selected(&self) -> Option<usize> {
        usize::try_from(self.ui.get_selected()).ok().filter(|i| *i < self.links.len())
    }
    fn show_folder(&mut self, path: &Path) {
        match crate::browse::list_folder(path) {
            Ok(entries) => {
                let pictures = matches!(self.picking, Picking::Picture);
                let wanted = |name: &str| ["png", "jpg", "jpeg", "bmp", "webp"].iter().any(|ext| name.to_lowercase().ends_with(&format!(".{ext}")));
                let files: Vec<FileRow> = entries
                    .iter()
                    .filter_map(|e| Some(FileRow { name: e.get("name")?.as_str()?.into(), directory: e["directory"] == true }))
                    .filter(|f| f.directory || (pictures && wanted(&f.name)))
                    .collect();
                self.ui.set_files(ModelRc::from(Rc::new(VecModel::from(files))));
                self.ui.set_file(-1);
                self.ui.set_folder(path.to_string_lossy().as_ref().into());
                self.ui.set_message("".into());
            }
            Err(error) => self.ui.set_message(error.into()),
        }
    }
    fn pick(&mut self, picking: Picking, start: String) {
        self.picking = picking;
        self.ui.set_picking_folder(!matches!(self.picking, Picking::Picture));
        self.ui.set_page(1);
        let start = PathBuf::from(start);
        let start = if start.is_dir() { start } else { start.parent().filter(|p| p.is_dir()).map(Path::to_path_buf).unwrap_or_else(crate::model::home) };
        self.show_folder(&start);
    }
    /// A typed path or a clicked name: a folder is entered, a file is taken as the picture.
    fn open(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.show_folder(&path);
        } else if matches!(self.picking, Picking::Picture) && path.is_file() {
            self.frame(path);
        } else {
            self.ui.set_message("Choose an existing folder.".into());
        }
    }
    fn chosen(&mut self) {
        let path = self.ui.get_folder().to_string();
        match self.picking {
            Picking::Add => {
                let name = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
                self.insert(json!({"label": name, "path": path, "visible": true}));
            }
            Picking::Change(index) => {
                if let Some(link) = self.links[index].as_object_mut() {
                    link.remove("standard");
                    link.insert("path".into(), json!(path));
                }
                self.rows.set_row_data(index, LinkRow { path: path.into(), ..self.rows.row_data(index).unwrap_or_default() });
            }
            Picking::Picture => {}
        }
        self.ui.set_page(0);
    }
    fn frame(&mut self, path: PathBuf) {
        let Ok(picture) = slint::Image::load_from_path(&path) else {
            self.ui.set_message("This picture cannot be read.".into());
            return;
        };
        self.size = (f64::from(picture.size().width), f64::from(picture.size().height));
        let same = self.settings.get("portrait").and_then(Value::as_str) == path.to_str();
        let crop = self.settings.get("portraitCrop").filter(|_| same);
        let saved = |key: &str, default: f64| crop.and_then(|c| c.get(key)).and_then(Value::as_f64).unwrap_or(default);
        self.centre = (saved("x", 0.5), saved("y", 0.5));
        self.ui.set_zoom((saved("zoom", 1.0) * 100.0) as f32);
        self.picture = path;
        self.ui.set_picture(picture);
        self.ui.set_message("".into());
        self.ui.set_page(2);
        self.recrop();
    }
    /// Clamp the crop to the picture and show it, keeping the centre inside the reachable range.
    fn recrop(&mut self) {
        let (w, h) = self.size;
        let (x, y, side) = crop_rect(w, h, self.centre.0, self.centre.1, f64::from(self.ui.get_zoom()) / 100.0);
        self.centre = ((x + side / 2.0) / w, (y + side / 2.0) / h);
        self.ui.set_clip_x(x.round() as i32);
        self.ui.set_clip_y(y.round() as i32);
        self.ui.set_clip_side(side.round() as i32);
    }
    fn shift(&mut self, dx: f32, dy: f32) {
        let side = f64::from(self.ui.get_clip_side());
        self.centre.0 -= f64::from(dx) * side / self.size.0;
        self.centre.1 -= f64::from(dy) * side / self.size.1;
        self.recrop();
    }
    fn cropped(&mut self) -> bool {
        self.settings.insert("portrait".into(), json!(self.picture.to_string_lossy()));
        self.settings.insert("portraitCrop".into(), json!({"x": self.centre.0, "y": self.centre.1, "zoom": f64::from(self.ui.get_zoom()) / 100.0}));
        self.ui.set_page(0);
        self.portrait_only && self.write()
    }
    fn write(&mut self) -> bool {
        let next = Value::Object(self.settings.clone());
        let result = if valid(&next) { self.pref.save(&next, true) } else { Err("Check the folder names and paths.".into()) };
        self.ui.set_message(result.as_ref().err().cloned().unwrap_or_default().into());
        if result.is_err() && self.portrait_only {
            self.ui.set_page(3);
        }
        result.is_ok()
    }
    /// Collect the table into the settings and save them.
    fn save(&mut self) -> bool {
        let mut version = 1;
        for (index, link) in self.links.iter_mut().enumerate() {
            if link.get("type").is_some() {
                version = 2;
            } else if let Some(shown) = self.rows.row_data(index) {
                link["label"] = json!(shown.label.trim());
                link["visible"] = json!(shown.visible);
            }
        }
        self.settings.insert("folders".into(), json!(self.links));
        self.settings.insert("version".into(), json!(version));
        let hidden: Vec<&str> = SYSTEM_LINKS.iter().zip(self.ui.get_system().iter()).filter(|(_, shown)| !shown).map(|(label, _)| *label).collect();
        self.settings.insert("hiddenSystemLinks".into(), json!(hidden));
        self.write()
    }
}

fn open(portrait_only: bool, done: impl Fn() + 'static) -> Result<(), slint::PlatformError> {
    if is_open() {
        return Ok(());
    }
    let ui = Preferences::new()?;
    let pref = folder_preference();
    let settings = pref.value.as_object().cloned().unwrap_or_default();
    let links = settings.get("folders").and_then(Value::as_array).cloned().unwrap_or_default();
    let rows = Rc::new(VecModel::from(links.iter().map(row).collect::<Vec<_>>()));
    let hidden = crate::model::string_list(settings.get("hiddenSystemLinks"));
    ui.set_rows(ModelRc::from(rows.clone()));
    ui.set_system(ModelRc::from(Rc::new(VecModel::from(SYSTEM_LINKS.iter().map(|label| !hidden.iter().any(|h| h == label)).collect::<Vec<_>>()))));
    let failed = !pref.error.is_empty();
    ui.set_message(pref.error.as_str().into());
    let editor = Rc::new(RefCell::new(Editor { ui: ui.clone_strong(), pref, settings, links, rows, picking: Picking::Add, portrait_only, picture: PathBuf::new(), size: (1.0, 1.0), centre: (0.5, 0.5), done: Rc::new(done) }));
    EDITOR.with(|e| *e.borrow_mut() = Some(editor.clone()));
    let close = || {
        if let Some(editor) = EDITOR.with(|e| e.borrow_mut().take()) {
            let (ui, done) = (editor.borrow().ui.clone_strong(), editor.borrow().done.clone());
            let _ = ui.hide();
            done();
        }
    };
    // Each handler borrows the editor for one call; `$e` is that borrow.
    macro_rules! on {
        ($setter:ident, |$e:ident $(, $arg:ident)*| $body:expr) => {{
            let editor = editor.clone();
            ui.$setter(move |$($arg),*| {
                let mut $e = editor.borrow_mut();
                let _ = &mut $e;
                $body
            });
        }};
    }
    on!(on_label_edited, |e, index, text| {
        let index = index as usize;
        if let Some(shown) = e.rows.row_data(index) {
            e.rows.set_row_data(index, LinkRow { label: text, ..shown });
        }
    });
    on!(on_visible_toggled, |e, index, on| {
        let index = index as usize;
        if let Some(shown) = e.rows.row_data(index) {
            e.rows.set_row_data(index, LinkRow { visible: on, ..shown });
        }
    });
    on!(on_add_folder, |e| e.pick(Picking::Add, String::new()));
    on!(on_change_folder, |e| {
        if let Some(index) = e.selected().filter(|i| e.links[*i].get("type").is_none()) {
            let start = resolved(&e.links[index]);
            e.pick(Picking::Change(index), start);
        }
    });
    on!(on_add_separator, |e| e.insert(json!({"type": "separator"})));
    on!(on_move, |e, step| {
        let Some(from) = e.selected() else { return };
        let Some(to) = from.checked_add_signed(step as isize).filter(|to| *to < e.links.len()) else { return };
        e.links.swap(from, to);
        let (a, b) = (e.rows.row_data(from).unwrap_or_default(), e.rows.row_data(to).unwrap_or_default());
        e.rows.set_row_data(from, b);
        e.rows.set_row_data(to, a);
        e.ui.set_selected(to as i32);
    });
    on!(on_remove, |e| {
        if let Some(index) = e.selected() {
            e.links.remove(index);
            e.rows.remove(index);
        }
    });
    on!(on_choose_portrait, |e| {
        let start = e.settings.get("portrait").and_then(Value::as_str).unwrap_or("").to_string();
        e.pick(Picking::Picture, start);
    });
    on!(on_default_portrait, |e| {
        e.settings.remove("portrait");
        e.settings.remove("portraitCrop");
    });
    on!(on_go, |e, path| e.open(PathBuf::from(path.as_str())));
    on!(on_open, |e, name| {
        let path = Path::new(e.ui.get_folder().as_str()).join(name.as_str());
        e.open(path);
    });
    on!(on_up, |e| {
        let folder = PathBuf::from(e.ui.get_folder().as_str());
        if let Some(parent) = folder.parent() {
            e.show_folder(parent);
        }
    });
    on!(on_choose, |e| e.chosen());
    on!(on_crop_shift, |e, dx, dy| e.shift(dx, dy));
    on!(on_crop_zoom, |e, _percent| e.recrop());
    {
        let cropping = editor.clone();
        ui.on_crop_done(move || {
            if cropping.borrow_mut().cropped() {
                close();
            }
        });
        let saving = editor.clone();
        ui.on_save(move || {
            if saving.borrow_mut().save() {
                close();
            }
        });
        let leaving = editor.clone();
        ui.on_cancel(move || {
            // Leaving the chooser or crop page returns to the table, except when only a portrait was asked for.
            let back = { leaving.borrow().ui.get_page() == 1 || leaving.borrow().ui.get_page() == 2 } && !leaving.borrow().portrait_only;
            if back {
                leaving.borrow().ui.set_page(0);
            } else {
                close();
            }
        });
        ui.window().on_close_requested(move || {
            slint::Timer::single_shot(std::time::Duration::ZERO, close);
            slint::CloseRequestResponse::KeepWindowShown
        });
    }
    if failed {
        ui.set_page(3);
    } else if portrait_only {
        let start = editor.borrow().settings.get("portrait").and_then(Value::as_str).unwrap_or("").to_string();
        editor.borrow_mut().pick(Picking::Picture, start);
    }
    ui.show()
}

/// Show the folder-link editor; `done` runs when it is saved or cancelled.
pub fn edit_folder_preferences(done: impl Fn() + 'static) -> Result<(), slint::PlatformError> {
    open(false, done)
}

/// Choose and frame a portrait, then save it; `done` runs afterwards.
pub fn edit_portrait(done: impl Fn() + 'static) -> Result<(), slint::PlatformError> {
    open(true, done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_settings_are_validated() {
        let link = json!({"label": "Work", "path": "/work", "visible": true});
        assert!(valid(&json!({"version": 1, "folders": [link]})));
        assert!(valid(&json!({"version": 2, "folders": [link, {"type": "separator"}], "hiddenSystemLinks": ["Games"], "portrait": "", "portraitCrop": {"x": 0.5, "y": 1, "zoom": 4}})));
        for bad in [
            json!({"version": 1, "folders": [{"type": "separator"}]}), // separators need version 2
            json!({"version": 2, "folders": [{"type": "separator", "label": "x"}]}),
            json!({"version": 3, "folders": []}),
            json!({"version": 1, "folders": [{"label": " ", "path": "/work", "visible": true}]}),
            json!({"version": 1, "folders": [{"label": "Work", "path": "work", "visible": true}]}),
            json!({"version": 1, "folders": [{"label": "Work", "path": "/work", "standard": "HomeLocation", "visible": true}]}),
            json!({"version": 1, "folders": [{"label": "Work", "standard": "Elsewhere", "visible": true}]}),
            json!({"version": 1, "folders": [link], "portrait": "relative.png"}),
            json!({"version": 1, "folders": [link], "portraitCrop": {"x": 0.5, "y": 0.5, "zoom": 5}}),
            json!({"version": 1, "folders": [link], "hiddenSystemLinks": [1]}),
        ] {
            assert!(!valid(&bad), "{bad}");
        }
    }

    #[test]
    fn crop_stays_inside_the_picture() {
        assert_eq!(crop_rect(400.0, 200.0, 0.5, 0.5, 1.0), (100.0, 0.0, 200.0));
        assert_eq!(crop_rect(400.0, 200.0, 0.0, 0.0, 2.0), (0.0, 0.0, 100.0));
        assert_eq!(crop_rect(400.0, 200.0, 1.0, 1.0, 2.0), (300.0, 100.0, 100.0));
        assert_eq!(crop_rect(400.0, 200.0, 0.5, 0.5, 9.0).2, 50.0); // zoom is capped at 4
    }
}

/// The open preferences window, for tests that drive it.
#[cfg(test)]
pub fn open_window() -> Option<Preferences> {
    EDITOR.with(|e| e.borrow().as_ref().map(|editor| editor.borrow().ui.clone_strong()))
}
