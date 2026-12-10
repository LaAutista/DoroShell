// SPDX-License-Identifier: GPL-2.0-or-later
use crate::palette::Edit;
use crate::{b64, unb64, Res};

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
