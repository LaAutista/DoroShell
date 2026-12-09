// SPDX-License-Identifier: GPL-2.0-or-later
//! Read and replace only the selected value, keeping comments, encoding and line endings.
use doroshell_setup::{files::Result, xfconf};
use serde::Serialize;
use serde_json::{json, Value};
use std::ops::Range;

pub enum Key {
    Ini(String, String),
    Json(&'static str),
    File,
    Workspace,
    Openbox(&'static str),
}
pub struct Edit {
    pub file: &'static str,
    pub key: Key,
    pub desired: Value,
}

#[derive(Default)]
struct IniField {
    section_end: Option<usize>,
    line: Option<Range<usize>>,
    value: Option<Range<usize>>,
}
fn field(text: &str, group: &str, key: &str) -> Result<IniField> {
    let mut field = IniField::default();
    let header = format!("[{group}]");
    let mut active = false;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let end = pos + line.len();
        let body = line
            .trim_end_matches('\n')
            .strip_suffix('\r')
            .unwrap_or(line.trim_end_matches('\n'));
        let stripped = body.trim();
        if stripped.starts_with('[') {
            if active {
                field.section_end = Some(pos);
            }
            active = stripped == header;
            if active && field.section_end.replace(text.len()).is_some() {
                return Err(format!("Duplicate section {group}").into());
            }
        } else if active && !stripped.starts_with(['#', ';']) {
            if let Some((k, _)) = body.split_once('=') {
                if k.trim() == key {
                    if field.line.is_some() {
                        return Err(format!("Duplicate key {group}/{key}").into());
                    }
                    field.line = Some(pos..end);
                    field.value = Some(pos + k.len() + 1..pos + body.len());
                }
            }
        }
        pos = end;
    }
    Ok(field)
}
pub fn ini<'a>(text: &'a str, group: &str, key: &str) -> Result<Option<&'a str>> {
    Ok(field(text, group, key)?.value.map(|r| &text[r]))
}
pub(crate) fn set_ini(text: &str, group: &str, key: &str, value: Option<&str>) -> Result<String> {
    let f = field(text, group, key)?;
    let mut out = text.to_owned();
    match (f.value, value) {
        (Some(r), Some(v)) => out.replace_range(r, v),
        (Some(_), None) => out.replace_range(f.line.unwrap(), ""),
        (None, Some(v)) => {
            let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let pos = f.section_end.unwrap_or(text.len());
            let mut add = String::new();
            if pos > 0 && !text[..pos].ends_with('\n') {
                add += eol;
            }
            if f.section_end.is_none() {
                if pos > 0 {
                    add += eol;
                }
                add += &format!("[{group}]{eol}");
            }
            add += &format!("{key}={v}{eol}");
            out.insert_str(pos, &add);
        }
        (None, None) => (),
    }
    Ok(out)
}

pub fn text(d: Option<&[u8]>) -> Result<&str> {
    let s = std::str::from_utf8(d.unwrap_or_default())?;
    if s.contains('\0') {
        return Err("Expected UTF-8 configuration".into());
    }
    Ok(s)
}
fn glass(d: Option<&[u8]>) -> Result<Value> {
    let j = match d {
        Some(bytes) => serde_json::from_slice(bytes)?,
        None => json!({}),
    };
    if !j.is_object() || j.get("version").is_some_and(|v| *v != 1) {
        return Err("Unsupported wallpaper glass settings".into());
    }
    Ok(j)
}

struct OpenboxKey {
    contents: Option<Range<usize>>,
    element: Option<Range<usize>>,
    insertion: usize,
    prefix: String,
}
impl OpenboxKey {
    fn parse(xml: &str, key: &str) -> Result<Self> {
        let d = roxmltree::Document::parse(xml)?;
        let root = d.root_element();
        if root.tag_name().name() != "openbox_config" {
            return Err("Expected an Openbox configuration".into());
        }
        let mut containers = root
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == "desktops");
        let c = containers.next().ok_or("Missing Openbox desktops")?;
        if containers.next().is_some() {
            return Err("Duplicate Openbox desktops".into());
        }
        for a in root
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name() == "application")
        {
            if a.children()
                .filter(|n| n.is_element() && n.tag_name().name() == "desktop")
                .any(|n| {
                    n.text()
                        .unwrap_or("")
                        .trim()
                        .parse::<i32>()
                        .is_ok_and(|i| i > 1)
                })
            {
                return Err("Openbox application pinned to another desktop".into());
            }
        }
        let mut children = c
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == key);
        let child = children.next();
        if children.next().is_some() || key == "number" && child.is_none() {
            return Err("Ambiguous Openbox desktop setting".into());
        }
        let contents = if let Some(n) = child {
            let r = n.range();
            let raw = &xml[r.clone()];
            let inside = raw.find('>').ok_or("Invalid Openbox desktop setting")? + 1;
            let end = raw.rfind("</").ok_or("Empty Openbox desktop setting")?;
            if end < inside
                || raw[inside..end].trim().is_empty()
                || !raw[inside..end].trim().bytes().all(|b| b.is_ascii_digit())
            {
                return Err("Expected numeric Openbox desktop setting".into());
            }
            Some(r.start + inside..r.start + end)
        } else {
            None
        };
        let range = c.range();
        let raw = &xml[range.clone()];
        let tag = raw[1..]
            .split(|c: char| c.is_whitespace() || matches!(c, '/' | '>'))
            .next()
            .unwrap_or("");
        let prefix = tag
            .rsplit_once(':')
            .map(|(p, _)| format!("{p}:"))
            .unwrap_or_default();
        Ok(Self {
            contents,
            element: child.map(|n| n.range()),
            insertion: range.start + raw.rfind("</").ok_or("Empty Openbox desktops")?,
            prefix,
        })
    }
}
impl Edit {
    pub fn get(&self, data: Option<&[u8]>) -> Result<Value> {
        Ok(match &self.key {
            Key::File => data.map_or(Value::Null, |b| {
                doroshell_setup::files::present(b, 0)["data"].clone()
            }),
            Key::Ini(g, k) => json!(ini(text(data)?, g, k)?),
            Key::Json(key) => {
                let j = glass(data)?;
                match j.get(key) {
                    Some(v)
                        if (self.desired.is_boolean() && v.is_boolean())
                            || (self.desired.is_number() && v.is_number()) =>
                    {
                        v.clone()
                    }
                    Some(_) => return Err("Malformed wallpaper-glass setting".into()),
                    None => Value::Null,
                }
            }
            Key::Workspace => {
                let value = xfconf::property(text(data)?, "/general/workspace_count")?;
                if value.as_ref().is_some_and(|(ty, n)| {
                    !matches!(ty.as_str(), "uint" | "int") || n.parse::<u32>().is_err()
                }) {
                    return Err("Unsupported Xfwm4 workspace count".into());
                }
                json!(value)
            }
            Key::Openbox(key) => {
                let s = text(data)?;
                json!(OpenboxKey::parse(s, key)?.contents.map(|r| s[r].trim()))
            }
        })
    }
    pub fn set(&self, data: Option<Vec<u8>>, val: &Value) -> Result<Option<Vec<u8>>> {
        if self.get(data.as_deref())? == *val {
            return Ok(data);
        }
        let s = text(data.as_deref())?;
        let bytes = match &self.key {
            Key::File => {
                if val.is_null() {
                    return Ok(None);
                }
                doroshell_setup::files::bytes(&json!({"data":val}))?
            }
            Key::Ini(g, k) => set_ini(s, g, k, val.as_str())?.into_bytes(),
            Key::Json(k) => {
                let mut j = glass(data.as_deref())?;
                if val.is_null() {
                    j.as_object_mut().unwrap().remove(*k);
                } else {
                    j[k] = val.clone();
                }
                let mut bytes = Vec::new();
                let fmt = serde_json::ser::PrettyFormatter::with_indent(b"    ");
                j.serialize(&mut serde_json::Serializer::with_formatter(&mut bytes, fmt))?;
                bytes.push(b'\n');
                bytes
            }
            Key::Workspace => {
                let (ty, v) = if val.is_null() {
                    ("int", None)
                } else {
                    (
                        val[0].as_str().ok_or("Invalid XFConf type")?,
                        Some(val[1].as_str().ok_or("Invalid XFConf value")?),
                    )
                };
                xfconf::with_property(s, "/general/workspace_count", ty, v)?.into_bytes()
            }
            Key::Openbox(key) => {
                let f = OpenboxKey::parse(s, key)?;
                let mut out = s.to_owned();
                match (f.contents, val.as_str()) {
                    (Some(r), Some(v)) => out.replace_range(r, v),
                    (Some(_), None) => out.replace_range(f.element.unwrap(), ""),
                    (None, Some(v)) => {
                        let name = format!("{}{key}", f.prefix);
                        out.insert_str(f.insertion, &format!("<{name}>{v}</{name}>"));
                    }
                    (None, None) => (),
                }
                out.into_bytes()
            }
        };
        Ok(Some(bytes))
    }
}
