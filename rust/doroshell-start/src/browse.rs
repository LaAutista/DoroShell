// SPDX-License-Identifier: GPL-2.0-or-later
//! Folder listings and the shared recent-document history, read by a short-lived helper process
//! so a slow or hung filesystem can never block the menu.
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const UNSUPPORTED: &str = "Unsupported desktop history";
const BOOKMARKS: &str = "http://www.freedesktop.org/standards/desktop-bookmarks";

fn clean(text: &str) -> bool {
    !text.chars().any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

/// Local path of a plain `file:` URI; anything unusual (query, host, `..`) is refused.
fn local_path(raw: &str) -> Option<String> {
    if raw.len() > 4096 || !raw.get(..5)?.eq_ignore_ascii_case("file:") || raw.contains(['?', '#']) || !clean(raw) {
        return None;
    }
    let rest = &raw[5..];
    let encoded = match rest.strip_prefix("//") {
        Some(after) => {
            let (host, path) = after.split_at(after.find('/')?);
            (host.is_empty() || host.eq_ignore_ascii_case("localhost")).then_some(path)?
        }
        None => rest,
    };
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut input = encoded.bytes();
    while let Some(b) = input.next() {
        bytes.push(if b == b'%' { u8::from_str_radix(std::str::from_utf8(&[input.next()?, input.next()?]).ok()?, 16).ok()? } else { b });
    }
    let path = String::from_utf8(bytes).ok()?;
    let valid = path.starts_with('/') && clean(&path) && path[1..].split('/').all(|part| !part.is_empty() && part != "." && part != "..");
    valid.then_some(path)
}

/// Milliseconds since the epoch of an ISO 8601 time that names its time zone.
fn timestamp(text: Option<&str>) -> Option<i64> {
    let time = gio::glib::DateTime::from_iso8601(text?, None).ok()?;
    Some(time.to_unix() * 1000 + i64::from(time.microsecond()) / 1000)
}

/// The 20 most recent non-private local files of a recently-used.xbel document.
pub fn parse_documents(xml: &[u8]) -> Result<Vec<Value>, String> {
    let text = std::str::from_utf8(xml).ok().filter(|_| xml.len() <= 1024 * 1024).ok_or(UNSUPPORTED)?;
    // roxmltree refuses DTDs and undeclared entities by default.
    let document = roxmltree::Document::parse(text).map_err(|_| UNSUPPORTED)?;
    let root = document.root_element();
    if root.tag_name().name() != "xbel" || root.tag_name().namespace().is_some() {
        return Err(UNSUPPORTED.into());
    }
    let mut records: HashMap<String, i64> = HashMap::new();
    let mut private = HashSet::new();
    let mut count = 0;
    for node in root.descendants().filter(|n| n.is_element()) {
        let depth = node.ancestors().filter(|n| n.is_element()).count();
        let bookmark = node.tag_name().name() == "bookmark" && node.tag_name().namespace().is_none();
        count += usize::from(bookmark);
        if depth > 16 || node.attributes().len() > 32 || (bookmark && (depth != 2 || count > 2048)) {
            return Err(UNSUPPORTED.into());
        }
        let Some(path) = bookmark.then(|| node.attribute("href").and_then(local_path)).flatten() else { continue };
        if node.descendants().any(|n| n.tag_name().name() == "private" && n.tag_name().namespace() == Some(BOOKMARKS)) {
            private.insert(path.clone());
        }
        let stamp = ["visited", "modified", "added"].iter().filter_map(|key| timestamp(node.attribute(*key))).max().unwrap_or(i64::MIN);
        let known = records.entry(path).or_insert(stamp);
        *known = stamp.max(*known);
    }
    let mut keys: Vec<(&String, &i64)> = records.iter().filter(|(path, _)| !private.contains(*path)).collect();
    keys.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    Ok(keys.iter().take(20).map(|(path, _)| json!({"path": path, "name": path.rsplit('/').next().unwrap_or("").chars().take(128).collect::<String>()})).collect())
}

pub fn read_documents() -> Result<Vec<Value>, String> {
    let path = crate::model::data_home().join("recently-used.xbel");
    let file = match std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(UNSUPPORTED.into()),
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file() && meta.len() <= 1024 * 1024) {
        return Err(UNSUPPORTED.into());
    }
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1).read_to_end(&mut bytes).map_err(|_| UNSUPPORTED)?;
    parse_documents(&bytes)
}

/// Up to 200 visible files and folders of one directory, folders first, without following symlinks.
pub fn list_folder(path: &Path) -> Result<Vec<Value>, String> {
    if !path.is_absolute() {
        return Err("Invalid folder path".into());
    }
    let mut entries: Vec<(bool, String)> = Vec::new();
    let mut reader = std::fs::read_dir(path).map_err(|_| "Cannot read folder")?;
    let mut more = false;
    for scanned in 0.. {
        let Some(entry) = reader.next() else { break };
        if scanned == 2000 {
            more = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        // shortcut: names that are not UTF-8 are left out, a JSON row cannot carry them exactly.
        let (Ok(name), Ok(kind)) = (entry.file_name().into_string(), entry.file_type()) else { continue };
        if !name.starts_with('.') && (kind.is_dir() || kind.is_file()) {
            entries.push((kind.is_dir(), name));
        }
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())).then_with(|| a.1.cmp(&b.1)));
    let mut result: Vec<Value> = entries.iter().take(200).map(|(directory, name)| json!({"name": name, "directory": directory})).collect();
    if entries.len() > 200 || more {
        result.push(json!({"limited": true}));
    }
    Ok(result)
}

/// Run this program as a helper (`--list-folder PATH` or `--read-recent-documents`) for at most
/// 1.5 seconds and hand its rows, or None on any failure, to `finished` on a worker thread.
/// Setting the returned flag abandons the request and kills the helper.
pub fn worker(arguments: Vec<String>, finished: impl FnOnce(Option<Vec<Value>>) + Send + 'static) -> Arc<AtomicBool> {
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    std::thread::spawn(move || {
        let rows = (|| {
            let mut child = Command::new(std::env::current_exe().ok()?).args(arguments).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
            let mut pipe = child.stdout.take()?;
            // Read while waiting: a full pipe would otherwise stall the helper until the deadline.
            let reader = std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = (&mut pipe).take(1024 * 1024 + 1).read_to_end(&mut bytes);
                bytes
            });
            let deadline = Instant::now() + Duration::from_millis(1500);
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) if Instant::now() < deadline && !stop.load(Ordering::Relaxed) => std::thread::sleep(Duration::from_millis(5)),
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
            };
            let bytes = reader.join().ok()?;
            if !status?.success() || bytes.len() > 1024 * 1024 {
                return None;
            }
            serde_json::from_slice::<Vec<Value>>(&bytes).ok()
        })();
        if !stop.load(Ordering::Relaxed) {
            finished(rows);
        }
    });
    cancel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_exclude_private_duplicate_remote_and_unsafe_entries() {
        let docs = parse_documents(
            br#"<xbel xmlns:b="http://www.freedesktop.org/standards/desktop-bookmarks"><bookmark href="file:///tmp/hidden"/><bookmark href="file:///tmp/hidden"><b:private/></bookmark><bookmark href="https://example.org/x"/><bookmark href="file:///tmp/../bad"/><bookmark href="file:///tmp/sample%20file"/></xbel>"#,
        )
        .unwrap();
        assert_eq!(docs, [json!({"path": "/tmp/sample file", "name": "sample file"})]);
        assert!(parse_documents(b"<!DOCTYPE xbel><xbel/>").is_err());
        assert!(parse_documents(b"<other/>").is_err());
        let ordered = parse_documents(br#"<xbel><bookmark href="file:///a" visited="2024-01-01T10:00:00Z"/><bookmark href="file://localhost/b" modified="2024-01-02T10:00:00.500+01:00"/><bookmark href="file:///c" added="2024-01-03T10:00:00"/></xbel>"#).unwrap();
        let paths: Vec<&str> = ordered.iter().map(|row| row["path"].as_str().unwrap()).collect();
        assert_eq!(paths, ["/b", "/a", "/c"]); // a time without a zone does not count
    }

    #[test]
    fn folders_list_directories_first_and_report_truncation() {
        let dir = std::env::temp_dir().join(format!("doroshell-start-list-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Zeta")).unwrap();
        for name in ["beta.txt", "Alpha.txt", ".hidden"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        std::os::unix::fs::symlink(dir.join("beta.txt"), dir.join("link")).unwrap();
        assert_eq!(list_folder(&dir).unwrap(), [json!({"name": "Zeta", "directory": true}), json!({"name": "Alpha.txt", "directory": false}), json!({"name": "beta.txt", "directory": false})]);
        for i in 0..200 {
            std::fs::write(dir.join(format!("file-{i}")), "").unwrap();
        }
        let rows = list_folder(&dir).unwrap();
        assert_eq!((rows.len(), &rows[200]), (201, &json!({"limited": true})));
        assert!(list_folder(Path::new("relative")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
