// SPDX-License-Identifier: GPL-2.0-or-later
//! One clipboard copy: which formats are kept, how it travels from the capture child, and the history list.
use base64::Engine;
use std::collections::BTreeMap;
use std::io::Cursor;
use std::rc::Rc;

pub const MAX_ENTRY: usize = 4 * 1024 * 1024;
const MAX_TEXT: usize = 262144;
const BASE64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

#[derive(Clone, PartialEq, Debug)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub formats: BTreeMap<String, Vec<u8>>,
    pub text: String,
    pub image: Option<Picture>,
    /// Every format the source offered is kept, so taking the selection over loses nothing.
    pub complete: bool,
}

const SECRET: [&str; 3] = ["x-kde-passwordmanagerhint", "application/x-keepass", "excludeclipboardcontentfrommonitorprocessing"];
const PASSIVE: [&str; 10] = [
    "text/plain",
    "text/html",
    "text/uri-list",
    "text/rtf",
    "application/rtf",
    "x-special/gnome-copied-files",
    "application/x-kde-cutselection",
    "UTF8_STRING",
    "STRING",
    "COMPOUND_TEXT",
];
/// Image formats this program reads and offers again, best first.
const IMAGES: [(&str, image::ImageFormat); 2] = [("image/png", image::ImageFormat::Png), ("image/bmp", image::ImageFormat::Bmp)];

fn picture(bytes: &[u8], format: image::ImageFormat) -> Option<Picture> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.into_rgba8();
    Some(Picture { width: image.width(), height: image.height(), rgba: image.into_raw() })
}

impl Picture {
    fn encoded(&self, format: image::ImageFormat) -> Option<Vec<u8>> {
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::from_raw(self.width, self.height, self.rgba.clone())?.write_to(&mut out, format).ok()?;
        Some(out.into_inner())
    }
}

impl Entry {
    pub fn size(&self) -> usize {
        self.image.as_ref().map_or(0, |i| i.rgba.len()) + self.formats.values().map(Vec::len).sum::<usize>()
    }

    /// Two copies with the same data are one history item.
    pub fn same(&self, other: &Entry) -> bool {
        self.formats == other.formats && self.image == other.image
    }

    /// Selection targets offered when this entry owns the clipboard.
    pub fn targets(&self) -> Vec<String> {
        let mut names: Vec<String> = self.formats.keys().cloned().collect();
        if self.formats.contains_key("UTF8_STRING") || self.formats.contains_key("STRING") {
            names.push("TEXT".into());
        }
        if self.image.is_some() {
            names.extend(IMAGES.iter().map(|(name, _)| name.to_string()));
        }
        names
    }

    /// Property type and bytes for one target. `replay` is a pick from the history rather than the first hand-over.
    pub fn data(&self, target: &str, replay: bool) -> Option<(String, Vec<u8>)> {
        if let Some(value) = self.formats.get(target) {
            let mut value = value.clone();
            // A replayed "cut" must not move the files a second time.
            if replay && target == "application/x-kde-cutselection" {
                value = b"0".to_vec();
            }
            if replay && target == "x-special/gnome-copied-files" && value.starts_with(b"cut\n") {
                value.splice(0..3, *b"copy");
            }
            return Some((target.into(), value));
        }
        if target == "TEXT" {
            let kind = ["UTF8_STRING", "STRING"].into_iter().find(|kind| self.formats.contains_key(*kind))?;
            return Some((kind.into(), self.formats[kind].clone()));
        }
        let (_, format) = IMAGES.iter().find(|(name, _)| *name == target)?;
        Some((target.into(), self.image.as_ref()?.encoded(*format)?))
    }

    /// List label: the text on one line, or the image size.
    pub fn label(&self) -> String {
        let text: String = self.text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect();
        match (&self.image, text.is_empty()) {
            (Some(image), true) => format!("Image {} × {}", image.width, image.height),
            _ => text,
        }
    }

    pub fn matches(&self, query: &str) -> bool {
        self.text.to_lowercase().contains(&query.to_lowercase())
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Build an entry from the targets a selection owner offers. `data` fetches one target.
/// Returns nothing for secrets, oversized or empty copies.
pub fn snapshot(names: &[String], mut data: impl FnMut(&str) -> Option<Vec<u8>>) -> Option<Entry> {
    // Image formats are not counted: Qt with its image plugins offers more than forty of them, and at most one is read.
    if names.iter().filter(|name| !name.starts_with("image/")).count() > 32 {
        return None;
    }
    if names.iter().any(|name| SECRET.iter().any(|secret| name.to_lowercase().contains(secret))) {
        return None;
    }
    let mut represented: Vec<&str> = vec!["TARGETS", "MULTIPLE", "TIMESTAMP", "SAVE_TARGETS"];
    let mut entry = Entry::default();
    for name in names {
        if !PASSIVE.contains(&name.as_str()) && !name.starts_with("text/plain;charset=") {
            continue;
        }
        let Some(bytes) = data(name) else { continue };
        entry.formats.insert(name.clone(), bytes);
        if entry.size() > MAX_ENTRY {
            return None;
        }
        represented.push(name);
    }
    let utf8 = |name: &str| entry.formats.get(name).map(|bytes| String::from_utf8_lossy(bytes).into_owned());
    entry.text = utf8("UTF8_STRING")
        .or_else(|| utf8("text/plain;charset=utf-8"))
        .or_else(|| utf8("text/plain"))
        // STRING is Latin-1 by definition.
        .or_else(|| entry.formats.get("STRING").map(|bytes| bytes.iter().map(|&b| b as char).collect()))
        .unwrap_or_default();
    if utf16_len(&entry.text) > MAX_TEXT {
        return None;
    }
    if entry.formats.contains_key("UTF8_STRING") || entry.formats.contains_key("STRING") {
        represented.push("TEXT");
    }
    if let Some((name, format)) = IMAGES.iter().find(|(name, _)| names.iter().any(|n| n == name)) {
        let image = picture(&data(name)?, *format)?;
        entry.image = Some(image);
        if entry.size() > MAX_ENTRY {
            return None;
        }
        // shortcut: other image/* targets count as kept although only PNG and BMP are offered again; add encoders if a program needs another.
        represented.extend(names.iter().map(String::as_str).filter(|n| n.starts_with("image/") || ["application/x-qt-image", "BITMAP", "PIXMAP"].contains(n)));
    }
    if entry.text.is_empty() && entry.image.is_none() {
        return None;
    }
    entry.complete = names.iter().all(|name| represented.contains(&name.as_str()));
    Some(entry)
}

/// What the capture child prints for its parent.
pub fn encode(entry: &Entry) -> Vec<u8> {
    let formats: serde_json::Map<String, serde_json::Value> = entry.formats.iter().map(|(name, bytes)| (name.clone(), BASE64.encode(bytes).into())).collect();
    let png = match &entry.image {
        Some(image) => match image.encoded(image::ImageFormat::Png) {
            Some(png) => png,
            None => return b"null".to_vec(),
        },
        None => Vec::new(),
    };
    serde_json::json!({"formats": formats, "image": BASE64.encode(png), "text": entry.text, "complete": entry.complete}).to_string().into_bytes()
}

pub fn decode(bytes: &[u8]) -> Option<Entry> {
    if bytes.len() > 8 * 1024 * 1024 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let mut entry = Entry { text: value.get("text")?.as_str()?.to_string(), complete: value.get("complete").and_then(|v| v.as_bool()).unwrap_or(false), ..Entry::default() };
    if utf16_len(&entry.text) > MAX_TEXT {
        return None;
    }
    for (name, data) in value.get("formats")?.as_object()? {
        entry.formats.insert(name.clone(), BASE64.decode(data.as_str()?).ok()?);
    }
    let png = value.get("image").and_then(|v| v.as_str()).unwrap_or_default();
    if !png.is_empty() {
        entry.image = Some(picture(&BASE64.decode(png).ok()?, image::ImageFormat::Png)?);
    }
    if (entry.image.is_none() && entry.text.is_empty()) || entry.size() > MAX_ENTRY {
        return None;
    }
    Some(entry)
}

/// Put a copy at the top of the history: no duplicates, at most 50 items and 16 MiB.
pub fn add(entries: &mut Vec<Rc<Entry>>, entry: Rc<Entry>) {
    entries.retain(|e| !e.same(&entry));
    entries.insert(0, entry);
    let mut used = 0;
    for i in 0..entries.len() {
        used += entries[i].size();
        if i >= 50 || used > 16 * 1024 * 1024 {
            entries.truncate(i);
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(items: &[(&str, &[u8])]) -> Option<Entry> {
        let names: Vec<String> = items.iter().map(|(name, _)| name.to_string()).collect();
        snapshot(&names, |name| items.iter().find(|(n, _)| *n == name).map(|(_, bytes)| bytes.to_vec()))
    }

    /// The cases of the C++ clipboard-formats test.
    #[test]
    fn formats() {
        let ordinary: Vec<(&str, &[u8])> = vec![("TARGETS", b""), ("UTF8_STRING", b"ordinary"), ("TEXT", b"ordinary"), ("text/plain", b"ordinary"), ("text/html", b"<b>ordinary</b>")];
        let entry = source(&ordinary).unwrap();
        assert!(entry.complete);
        assert_eq!(entry.text, "ordinary");
        assert!(!entry.formats.contains_key("TEXT"));
        assert_eq!(entry.data("TEXT", false).unwrap(), ("UTF8_STRING".to_string(), b"ordinary".to_vec()));
        let decoded = decode(&encode(&entry)).unwrap();
        assert!(decoded.same(&entry) && decoded.complete && decoded.text == entry.text);

        let mut mixed = ordinary.clone();
        mixed.push(("arbitrary", b"original"));
        assert!(!source(&mixed).unwrap().complete);
        mixed.push(("x-kde-passwordManagerHint", b"secret"));
        assert!(source(&mixed).is_none());

        let files = source(&[("text/plain", b"file:///example"), ("x-special/gnome-copied-files", b"cut\nfile:///example")]).unwrap();
        assert_eq!(files.data("x-special/gnome-copied-files", true).unwrap().1, b"copy\nfile:///example");
        assert_eq!(files.data("x-special/gnome-copied-files", false).unwrap().1, b"cut\nfile:///example");

        let red = Picture { width: 32, height: 40, rgba: [255, 0, 0, 255].repeat(32 * 40) };
        let png = red.encoded(image::ImageFormat::Png).unwrap();
        let photo = source(&[("image/png", &png), ("image/jpeg", b"unread"), ("application/x-qt-image", b"")]).unwrap();
        assert!(photo.complete);
        assert_eq!(photo.label(), "Image 32 × 40");
        let restored = decode(&encode(&photo)).unwrap();
        assert_eq!(restored.image, Some(red.clone()));
        assert_eq!(picture(&restored.data("image/bmp", true).unwrap().1, image::ImageFormat::Bmp), Some(red));
    }

    #[test]
    fn limits() {
        // Nothing to show, a broken image, too much text and too many formats are all dropped.
        assert!(source(&[("application/x-fixture", b"x")]).is_none());
        assert!(source(&[("UTF8_STRING", b"text"), ("image/png", b"not a png")]).is_none());
        assert!(source(&[("UTF8_STRING", &vec![b'a'; MAX_TEXT + 1])]).is_none());
        assert!(source(&[("text/html", &vec![b'a'; MAX_ENTRY + 1]), ("UTF8_STRING", b"a")]).is_none());
        let many: Vec<(String, &[u8])> = (0..33).map(|i| (format!("x{i}"), &b""[..])).collect();
        assert!(source(&many.iter().map(|(n, b)| (n.as_str(), *b)).collect::<Vec<_>>()).is_none());
        assert_eq!(source(&[("STRING", b"caf\xe9")]).unwrap().text, "café");
        assert!(decode(b"null").is_none());
        assert!(decode(br#"{"text":"a","formats":{"x":"!!"}}"#).is_none());
        assert!(decode(br#"{"text":"","formats":{}}"#).is_none());
    }

    #[test]
    fn history() {
        let text = |t: &str| Rc::new(source(&[("UTF8_STRING", t.as_bytes())]).unwrap());
        let mut entries = Vec::new();
        for i in 0..60 {
            add(&mut entries, text(&format!("copy {i}")));
        }
        assert_eq!(entries.len(), 50);
        assert_eq!(entries[0].text, "copy 59");
        // Copying something again moves it to the top instead of listing it twice.
        add(&mut entries, text("copy 30"));
        assert_eq!((entries.len(), entries[0].text.as_str(), entries[1].text.as_str()), (50, "copy 30", "copy 59"));
        // The 16 MiB budget drops the oldest items.
        for i in 0..6 {
            add(&mut entries, text(&format!("{i}{}", "a".repeat(200_000))));
            let html = Entry { formats: [("text/html".to_string(), vec![i; 3_500_000])].into(), text: "big".into(), ..Entry::default() };
            add(&mut entries, Rc::new(html));
        }
        assert!(entries.iter().map(|e| e.size()).sum::<usize>() <= 16 * 1024 * 1024);
        assert!(entries.len() < 50 && entries[0].text == "big");
        assert_eq!(text(" two\n lines\t here ").label(), "two lines here");
        assert!(text("Hello").matches("ELL") && !text("Hello").matches("x"));
    }
}
