// SPDX-License-Identifier: GPL-2.0-or-later
use crate::palette::Edit;
use crate::{b64, unb64, Res};
use regex::Regex;

struct Span {
    begin: usize,
    inside: usize,
    end_inside: usize,
    end: usize,
    empty: bool,
}

#[derive(Default)]
struct Openbox {
    root: Option<Span>,
    theme: Option<Span>,
    name: Option<Span>,
}

const AMBIGUOUS: &str = "Expected one unambiguous Openbox root, theme section and theme name.";

fn span(source: &str, node: roxmltree::Node) -> Span {
    let range = node.range();
    let text = &source[range.clone()];
    let mut quote = None;
    let mut tag = text.len();
    for (i, c) in text.bytes().enumerate() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == b'"' || c == b'\'' => quote = Some(c),
            None if c == b'>' => {
                tag = i + 1;
                break;
            }
            None => {}
        }
    }
    let empty = text.ends_with("/>");
    let inside = range.start + tag;
    let end_inside = if empty { inside } else { range.start + text.rfind("</").unwrap_or(tag) };
    Span { begin: range.start, inside, end_inside, end: if empty { inside } else { range.end }, empty }
}

fn openbox(source: &str) -> Res<Openbox> {
    // roxmltree rejects DTDs by default, as the C++ parser did.
    let doc = roxmltree::Document::parse(source).map_err(|_| AMBIGUOUS)?;
    let root = doc.root_element();
    if root.tag_name().name() != "openbox_config" {
        return Err(AMBIGUOUS.into());
    }
    let mut xml = Openbox { root: Some(span(source, root)), ..Default::default() };
    let mut themes = root.children().filter(|n| n.is_element() && n.tag_name().name() == "theme");
    if let Some(theme) = themes.next() {
        let mut names = theme.children().filter(|n| n.is_element() && n.tag_name().name() == "name");
        let name = names.next();
        if themes.next().is_some() || names.next().is_some() || name.is_some_and(|n| n.children().any(|c| c.is_element())) {
            return Err(AMBIGUOUS.into());
        }
        xml.theme = Some(span(source, theme));
        xml.name = name.map(|n| span(source, n));
    }
    Ok(xml)
}

#[derive(Default)]
struct Ini {
    body: Option<usize>,
    end: usize,
    line: Option<(usize, usize)>,
    value: (usize, usize),
}

fn locate(text: &[u8], edit: &Edit) -> Res<Ini> {
    let mut ini = Ini::default();
    let mut inside = false;
    let header = format!("[{}]", edit.section);
    let mut at = 0;
    while at < text.len() {
        let nl = text[at..].iter().position(|c| *c == b'\n').map(|i| at + i);
        let end = nl.map_or(text.len(), |i| i + 1);
        let mut content_end = nl.unwrap_or(end);
        if content_end > at && text[content_end - 1] == b'\r' {
            content_end -= 1;
        }
        let line = &text[at..content_end];
        let trim = line.trim_ascii();
        if trim.starts_with(b"[") {
            if inside {
                ini.end = at;
            }
            inside = trim == header.as_bytes();
            if inside {
                if ini.body.is_some() {
                    return Err(format!("Duplicate theme section in {}", edit.path));
                }
                ini.body = Some(end);
                ini.end = text.len();
            }
        } else if inside && !trim.starts_with(b"#") && !trim.starts_with(b";") {
            if let Some(eq) = line.iter().position(|c| *c == b'=') {
                if line[..eq].trim_ascii() == edit.key.as_bytes() {
                    if ini.line.is_some() {
                        return Err(format!("Duplicate theme key in {}", edit.path));
                    }
                    ini.line = Some((at, end));
                    ini.value = (at + eq + 1, content_end);
                }
            }
        }
        at = end;
    }
    Ok(ini)
}

fn text<'a>(e: &Edit, bytes: &'a [u8]) -> Res<&'a str> {
    match std::str::from_utf8(bytes) {
        Ok(s) if !bytes.contains(&0) => Ok(s),
        _ => Err(format!("Expected a UTF-8 configuration: {}", e.path)),
    }
}

/// `None` is an absent file or key (JSON null in the receipt).
pub fn read_value(e: &Edit, bytes: Option<&[u8]>) -> Res<Option<String>> {
    if e.kind == "file" {
        return Ok(bytes.map(b64));
    }
    let source = text(e, bytes.unwrap_or_default())?;
    if e.kind == "obtheme" {
        return Ok(openbox(source)?.name.map(|n| source[n.inside..n.end_inside].to_string()));
    }
    let ini = locate(source.as_bytes(), e)?;
    Ok(ini.line.map(|_| source[ini.value.0..ini.value.1].to_string()))
}

pub fn set_value(e: &Edit, bytes: Option<&[u8]>, value: Option<&str>) -> Res<Option<Vec<u8>>> {
    if e.kind == "file" {
        return match value {
            None => Ok(None),
            Some(v) => Ok(Some(unb64(v).ok_or("Invalid saved theme file.")?)),
        };
    }
    if read_value(e, bytes)?.as_deref() == value {
        return Ok(bytes.map(<[u8]>::to_vec));
    }
    let source = bytes.unwrap_or_default();
    let mut out = source.to_vec();
    let v = value.unwrap_or_default();
    if e.kind == "obtheme" {
        let xml = openbox(text(e, source)?)?;
        let prefix = |s: &Span| {
            let tag: &[u8] = source[s.begin + 1..s.inside].split(|c| b" \n\r\t/>".contains(c)).next().unwrap_or_default();
            let colon = tag.iter().position(|c| *c == b':').map_or(0, |i| i + 1);
            String::from_utf8_lossy(&tag[..colon]).into_owned()
        };
        if let Some(n) = &xml.name {
            if value.is_none() {
                out.drain(n.begin..n.end);
            } else if !n.empty {
                out.splice(n.inside..n.end_inside, v.bytes());
            } else {
                out.splice(n.inside - 2..n.inside, format!(">{v}</{}name>", prefix(n)).bytes());
            }
            return Ok(Some(out));
        }
        let root = xml.root.as_ref().ok_or(AMBIGUOUS)?;
        let ns = prefix(xml.theme.as_ref().unwrap_or(root));
        let entry = format!("<{ns}name>{v}</{ns}name>");
        match &xml.theme {
            Some(t) if t.empty => drop(out.splice(t.inside - 2..t.inside, format!(">{entry}</{ns}theme>").bytes())),
            Some(t) => drop(out.splice(t.inside..t.inside, entry.bytes())),
            None => {
                let theme = format!("<{ns}theme>{entry}</{ns}theme>");
                if root.empty {
                    out.splice(root.inside - 2..root.inside, format!(">{theme}</{ns}openbox_config>").bytes());
                } else {
                    out.splice(root.end_inside..root.end_inside, theme.bytes());
                }
            }
        }
        return Ok(Some(out));
    }
    let i = locate(source, e)?;
    if let Some((line, line_end)) = i.line {
        if value.is_none() {
            out.drain(line..line_end);
        } else {
            out.splice(i.value.0..i.value.1, v.bytes());
        }
        return Ok(Some(out));
    }
    let newline = if source.windows(2).any(|w| w == b"\r\n") { "\r\n" } else { "\n" };
    let mut insert = String::new();
    let pos = if i.body.is_some() { i.end } else { source.len() };
    if pos > 0 && source[pos - 1] != b'\n' {
        insert += newline;
    }
    if i.body.is_none() {
        if pos > 0 {
            insert += newline;
        }
        insert += &format!("[{}]{newline}", e.section);
    }
    insert += &format!("{}={v}{newline}", e.key);
    out.splice(pos..pos, insert.bytes());
    Ok(Some(out))
}

// RC2 inserted blank lines and trimmed trailing section whitespace. Reproduce
// its image only for recognizing a byte-exact restoration of an RC2 backup.
pub fn rc2_value(e: &Edit, bytes: Option<&[u8]>, value: &str) -> Res<Option<Vec<u8>>> {
    if e.kind != "ini" {
        return set_value(e, bytes, Some(value));
    }
    let text = String::from_utf8_lossy(bytes.unwrap_or_default()).into_owned();
    let re = |pattern: String| Regex::new(&pattern).map_err(|err| err.to_string());
    let line = format!("{}={value}", e.key);
    let Some(header) = re(format!(r"(?m)^\[{}\](?-u:\s)*\n", regex::escape(&e.section)))?.find(&text) else {
        return Ok(Some(format!("{}\n\n[{}]\n{line}\n", text.trim_end(), e.section).into_bytes()));
    };
    let pos = header.end();
    let end = re(r"(?m)^\[".into())?.find_at(&text, pos).map_or(text.len(), |m| m.start());
    let mut body = text[pos..end].to_string();
    match re(format!(r"(?m)^{}(?-u:\s)*=.*$", regex::escape(&e.key)))?.find(&body) {
        Some(found) => body.replace_range(found.range(), &line),
        None => body = format!("{}\n{line}\n", body.trim_end()),
    }
    Ok(Some(format!("{}{body}{}", &text[..pos], &text[end..]).into_bytes()))
}
