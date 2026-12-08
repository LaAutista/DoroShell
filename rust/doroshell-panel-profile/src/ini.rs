// SPDX-License-Identifier: GPL-2.0-or-later
//! Preserve original lines, including unknown Qt variants, outside the keys being changed.
use doroshell_setup::files::Result;
use std::collections::{BTreeMap, BTreeSet};

fn key(line: &str) -> Option<(&str, &str)> {
    let line = line.trim();
    if line.starts_with([';', '#', '[']) {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    Some((k.trim(), v.trim()))
}

#[derive(Default)]
pub struct Ini {
    sections: BTreeMap<String, String>,
    order: Vec<String>,
}

impl Ini {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let data = std::str::from_utf8(data)?;
        if data.is_empty() || data.contains('\0') {
            return Err("Panel configuration must be UTF-8 INI text".into());
        }
        let mut cfg = Self::default();
        let mut section = "";
        cfg.order.push(section.into());
        cfg.sections.insert(section.into(), String::new());
        let mut seen = BTreeSet::new();
        for line in data.split_inclusive('\n') {
            let s = line.trim();
            if s.starts_with('[') {
                section = s
                    .strip_prefix('[')
                    .and_then(|v| v.strip_suffix(']'))
                    .filter(|s| !s.is_empty())
                    .ok_or("Invalid panel section header")?;
                if cfg.sections.contains_key(section) {
                    return Err(format!("Duplicate panel section {section}").into());
                }
                cfg.sections.insert(section.into(), String::new());
                cfg.order.push(section.into());
            } else if !s.is_empty() && !s.starts_with(['#', ';']) {
                let (k, _) = key(line)
                    .filter(|(k, _)| !k.is_empty())
                    .ok_or("Unsupported multiline panel setting")?;
                if !seen.insert((if section == "General" { "" } else { section }, k)) {
                    return Err(format!("Duplicate panel key {section}/{k}").into());
                }
            }
            cfg.sections.get_mut(section).unwrap().push_str(line);
        }
        Ok(cfg)
    }
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(String::as_str)
    }
    pub fn has_section(&self, s: &str) -> bool {
        self.sections.contains_key(s)
    }
    pub fn entries(&self, s: &str) -> impl Iterator<Item = (&str, &str)> {
        self.sections
            .get(s)
            .into_iter()
            .flat_map(|raw| raw.lines())
            .filter_map(key)
    }
    pub fn raw(&self, s: &str, k: &str) -> Option<&str> {
        self.entries(s)
            .find_map(|(n, v)| (k == n).then_some(v))
            .or_else(|| {
                if s.is_empty() {
                    self.entries("General")
                        .find_map(|(n, v)| (k == n).then_some(v))
                } else {
                    None
                }
            })
    }
    pub fn set(&mut self, s: &str, k: &str, v: &str) {
        let s = if s.is_empty()
            && !self.entries("").any(|(name, _)| name == k)
            && self.has_section("General")
        {
            "General"
        } else {
            s
        };
        if !self.has_section(s) {
            self.order.push(s.to_owned());
            self.sections.insert(s.to_owned(), format!("[{s}]\n"));
        }
        let raw = self.sections.get_mut(s).unwrap();
        let mut offset = 0;
        for line in raw.split_inclusive('\n') {
            if let Some((found, old)) = key(line) {
                if found == k {
                    if old != v {
                        let end = offset + line.trim_end_matches(['\r', '\n']).len();
                        raw.replace_range(offset..end, &format!("{k}={v}"));
                    }
                    return;
                }
            }
            offset += line.len();
        }
        if !raw.is_empty() && !raw.ends_with('\n') {
            raw.push('\n');
        }
        raw.push_str(&format!("{k}={v}\n"));
    }
    pub fn render(&self) -> Vec<u8> {
        let mut out = String::new();
        for name in &self.order {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&self.sections[name]);
        }
        out.into_bytes()
    }
    pub fn overlay(mut self, personal: Self) -> Self {
        for section in personal.order {
            let override_text = &personal.sections[&section];
            if override_text.is_empty() {
                continue;
            }
            let keys: BTreeSet<_> = override_text
                .lines()
                .filter_map(key)
                .map(|(k, _)| k)
                .collect();
            if let Some(original) = self.sections.get_mut(&section) {
                let mut merged = override_text.clone();
                for line in original.lines() {
                    if key(line).is_some_and(|(k, _)| !keys.contains(k)) {
                        if !merged.ends_with('\n') {
                            merged.push('\n');
                        }
                        merged.push_str(line);
                        merged.push('\n');
                    }
                }
                *original = merged;
            } else {
                self.order.push(section.clone());
                self.sections.insert(section, override_text.clone());
            }
        }
        self
    }
}

pub fn string_list(raw: Option<&str>) -> Result<Vec<String>> {
    let Some(raw) = raw else { return Ok(vec![]) };
    if raw.is_empty() || raw == "@Invalid()" {
        return Ok(vec![]);
    }
    let mut chars = raw.trim().chars().peekable();
    let mut out = Vec::new();
    let mut text = String::new();
    let mut spaces = String::new();
    let mut quoted = false;
    let mut started = false;
    let finish = |text: &mut String| -> Result<String> {
        let mut s = std::mem::take(text);
        if s.starts_with("@@") {
            s.remove(0);
        } else if s.starts_with('@') {
            return Err("Unsupported typed Qt panel value".into());
        }
        Ok(s)
    };
    while let Some(c) = chars.next() {
        if !quoted && c == ';' {
            break;
        }
        if !quoted && c == ',' {
            out.push(finish(&mut text)?);
            spaces.clear();
            started = false;
            continue;
        }
        if !quoted && c.is_ascii_whitespace() {
            if started {
                spaces.push(c);
            }
            continue;
        }
        text.push_str(&spaces);
        spaces.clear();
        started = true;
        match c {
            '"' => quoted = !quoted,
            '\\' => {
                let c = chars.next().ok_or("Incomplete Qt panel escape")?;
                let escaped = match c {
                    '\\' | '"' | '\'' | '?' => c,
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    'a' => '\u{7}',
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'v' => '\u{b}',
                    'x' | '0'..='7' => {
                        let radix = if c == 'x' { 16 } else { 8 };
                        let mut digits = String::new();
                        if c != 'x' {
                            digits.push(c);
                        }
                        while chars.peek().is_some_and(|c| c.is_digit(radix)) {
                            digits.push(chars.next().unwrap());
                        }
                        char::from_u32(u32::from_str_radix(&digits, radix)?)
                            .ok_or("Invalid Qt character escape")?
                    }
                    _ => return Err("Unsupported Qt panel escape".into()),
                };
                text.push(escaped);
            }
            _ => text.push(c),
        }
    }
    if quoted {
        return Err("Unterminated Qt panel quote".into());
    }
    out.push(finish(&mut text)?);
    Ok(out)
}

pub fn scalar(raw: Option<&str>) -> Result<String> {
    let mut list = string_list(raw)?;
    match list.len() {
        0 => Ok(String::new()),
        1 => Ok(list.pop().unwrap()),
        _ => Err("Expected a scalar panel setting".into()),
    }
}

pub fn encoded(list: &[String]) -> String {
    if list.is_empty() {
        return "@Invalid()".into();
    }
    list.iter()
        .map(|v| {
            let quote = v.trim() != v || v.contains([',', ';', '=']);
            let mut s = String::new();
            if v.starts_with('@') {
                s.push('@');
            }
            for c in v.chars() {
                match c {
                    '\\' => s.push_str("\\\\"),
                    '"' => s.push_str("\\\""),
                    '\n' => s.push_str("\\n"),
                    '\t' => s.push_str("\\t"),
                    '\r' => s.push_str("\\r"),
                    _ => s.push(c),
                }
            }
            if quote {
                format!("\"{s}\"")
            } else {
                s
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}
