// SPDX-License-Identifier: GPL-2.0-or-later
//! Display snapshot parsed from `xrandr --current --verbose`, its token, and redacted differences.
use regex::Regex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Clone, Debug, Default)]
pub struct State {
    pub values: Map<String, Value>,
    /// Digests of protected properties, named precisely for diagnostics. Not part of equality.
    pub fields: Map<String, Value>,
}
impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        self.values == other.values
    }
}

#[derive(Clone, Debug)]
pub struct Error {
    pub message: String,
    pub reason: String,
    pub changes: Vec<Value>,
    pub diagnostics: Vec<Value>,
}
impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self::with(message, "operation_failed", Vec::new())
    }
    pub fn with(message: impl Into<String>, reason: &str, changes: Vec<Value>) -> Self {
        let details: Vec<String> = changes.iter().map(|d| format!("{} (output {})", d["field"].as_str().unwrap_or(""), d["output"].as_i64().unwrap_or(0))).collect();
        let mut message = message.into();
        if !details.is_empty() {
            message += &format!(": {}", details.join(", "));
        }
        Self { message, reason: reason.into(), changes, diagnostics: Vec::new() }
    }
    /// Record where the failure happened, once, with field labels only (never raw values).
    pub fn phase(&mut self, name: &str) {
        if !self.diagnostics.is_empty() {
            return;
        }
        let mut fields: Vec<Value> = Vec::new();
        for change in &self.changes {
            if !fields.contains(&change["field"]) {
                fields.push(change["field"].clone());
            }
            if fields.len() == 6 {
                break;
            }
        }
        self.diagnostics.push(json!({"phase": name, "reason": self.reason, "fields": fields}));
    }
}

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn hashes(groups: &BTreeMap<String, Vec<String>>) -> Map<String, Value> {
    groups.iter().map(|(key, lines)| (key.clone(), Value::String(digest(lines.join("\n").as_bytes())))).collect()
}

/// The RC2 token encoding (Python-style separators, ASCII escapes), kept so tokens stay comparable.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(object) => format!("{{{}}}", object.iter().map(|(k, v)| format!("{}: {}", canonical(&Value::String(k.clone())), canonical(v))).collect::<Vec<_>>().join(", ")),
        Value::Array(items) => format!("[{}]", items.iter().map(canonical).collect::<Vec<_>>().join(", ")),
        Value::Null => "null".into(),
        Value::Number(number) => number.as_i64().unwrap_or_else(|| number.as_f64().unwrap_or(0.0) as i64).to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::String(text) => {
            let mut out = String::from("\"");
            for unit in text.encode_utf16() {
                match unit {
                    0x22 => out += "\\\"",
                    0x5c => out += "\\\\",
                    0x08 => out += "\\b",
                    0x0c => out += "\\f",
                    0x0a => out += "\\n",
                    0x0d => out += "\\r",
                    0x09 => out += "\\t",
                    u if !(32..127).contains(&u) => out += &format!("\\u{u:04x}"),
                    u => out.push(u as u8 as char),
                }
            }
            out + "\""
        }
    }
}

fn progressive(mode: &Value) -> bool {
    let flags = mode["flags"].as_str().unwrap_or("");
    !flags.contains("Interlace") && !flags.contains("DoubleScan")
}

struct Patterns {
    framebuffer: Regex,
    heading: Regex,
    safe_output: Regex,
    active: Regex,
    crtc: Regex,
    entry: Regex,
    horizontal: Regex,
    vertical: Regex,
    stamp: Regex,
    mode_id: Regex,
    physical: Regex,
}
fn patterns() -> &'static Patterns {
    static CELL: OnceLock<Patterns> = OnceLock::new();
    let rx = |text| Regex::new(text).unwrap();
    CELL.get_or_init(|| Patterns {
        framebuffer: rx(r"^Screen \d+:.* current (\d+) x (\d+),"),
        heading: rx(r"^(\S+) (connected|disconnected|unknown connection)(.*)$"),
        safe_output: rx(r"^[A-Za-z0-9][A-Za-z0-9_.:-]*$"),
        active: rx(r"\b\d+x\d+[+-]\d+[+-]\d+ \((0x[0-9a-f]+)\)"),
        crtc: rx(r"^\s+CRTC:\s+(\d+)$"),
        entry: rx(r"^  (\S+) \((0x[0-9a-f]+)\) .*MHz(.*)$"),
        horizontal: rx(r"h: width\s+(\d+)"),
        vertical: rx(r"v: height\s+(\d+).*clock\s+([\d.]+)Hz"),
        stamp: rx(r"^\s*Timestamp:"),
        mode_id: rx(r" \(0x[0-9a-f]+\)"),
        physical: rx(r" ([1-9]\d*mm x [1-9]\d*mm)$"),
    })
}

fn category(label: &str) -> &'static str {
    match label {
        "Gamma" => "gamma",
        "Brightness" => "brightness",
        "CRTC" => "CRTC assignment",
        "Transform" => "transform",
        "Border" => "border",
        "_KDE_SCREEN_INDEX" => "screen index",
        "CTM" => "color transform",
        "CscMatrix" => "color matrix",
        "h" | "v" => "mode timings/flags",
        _ => "other protected properties",
    }
}
const PROPERTIES: [&str; 10] = ["BorderDimensions", "link-status", "Colorspace", "Dithering", "dithering", "DitheringMode", "DitheringDepth", "Broadcast RGB", "max bpc", "non-desktop"];

pub fn parse(text: &[u8]) -> Result<State, Error> {
    let p = patterns();
    let input = String::from_utf8_lossy(text);
    let screen = p.framebuffer.captures(&input).ok_or_else(|| Error::new("No X11 RandR screen found"))?;

    let (mut outputs, mut modes): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
    let (mut output, mut mode): (Map<String, Value>, Map<String, Value>) = (Map::new(), Map::new());
    fn finish_mode(mode: &mut Map<String, Value>, modes: &mut Vec<Value>) -> Result<(), Error> {
        if mode.is_empty() {
            return Ok(());
        }
        if !["width", "height", "hz"].iter().all(|key| mode.contains_key(*key)) {
            return Err(Error::new("Incomplete RandR mode timings"));
        }
        modes.push(Value::Object(std::mem::take(mode)));
        Ok(())
    }
    fn finish_output(output: &mut Map<String, Value>, mode: &mut Map<String, Value>, modes: &mut Vec<Value>, outputs: &mut Vec<Value>) -> Result<(), Error> {
        if output.is_empty() {
            return Ok(());
        }
        finish_mode(mode, modes)?;
        if !output["current"].is_null() && !modes.iter().any(|m| m["id"] == output["current"]) {
            return Err(Error::new("Current RandR mode missing"));
        }
        output.insert("modes".into(), Value::Array(std::mem::take(modes)));
        outputs.push(Value::Object(std::mem::take(output)));
        Ok(())
    }

    let (mut fields, mut details): (BTreeMap<String, Vec<String>>, BTreeMap<String, Vec<String>>) = Default::default();
    let mut signature: Vec<String> = Vec::new();
    let (mut group, mut detail) = ("screen geometry".to_string(), "screen geometry".to_string());
    let mut lines: Vec<&str> = input.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    for raw in lines {
        let mut line = raw.strip_suffix('\r').unwrap_or(raw).to_string();
        let head = p.heading.captures(&line).map(|c| (c[1].to_string(), c[2].to_string(), c[3].to_string()));
        let item = p.entry.captures(&line).map(|c| (c[1].to_string(), c[2].to_string(), c[3].to_string()));
        if let Some((name, connection, rest)) = &head {
            finish_output(&mut output, &mut mode, &mut modes, &mut outputs)?;
            if !p.safe_output.is_match(name) || name.starts_with("XWAYLAND") {
                return Err(Error::new("Unsupported output name or Xwayland display"));
            }
            output = Map::new();
            output.insert("name".into(), json!(name));
            output.insert("connection".into(), json!(connection));
            output.insert("current".into(), p.active.captures(rest).map_or(Value::Null, |c| json!(c[1])));
            output.insert("crtc".into(), Value::Null);
        }
        if let (Some(c), false) = (p.crtc.captures(&line), output.is_empty()) {
            output.insert("crtc".into(), json!(c[1].parse::<i64>().unwrap_or(0)));
        }
        if let (Some((name, id, flags)), false) = (&item, output.is_empty()) {
            finish_mode(&mut mode, &mut modes)?;
            let flags = flags.replace("*current", "").split_whitespace().collect::<Vec<_>>().join(" ");
            mode.insert("name".into(), json!(name));
            mode.insert("id".into(), json!(id));
            mode.insert("flags".into(), json!(flags));
        }
        if !mode.is_empty() {
            if let Some(c) = p.horizontal.captures(&line) {
                mode.insert("width".into(), json!(c[1].parse::<i64>().unwrap_or(0)));
            }
            if let Some(c) = p.vertical.captures(&line) {
                mode.insert("height".into(), json!(c[1].parse::<i64>().unwrap_or(0)));
                mode.insert("hz".into(), json!(c[2]));
            }
        }
        if p.stamp.is_match(&line) {
            continue;
        }
        if head.is_some() {
            line = p.mode_id.replace_all(&line, "").into_owned();
            let size = p.physical.captures(&line).map(|c| (c.get(0).unwrap().start(), c[1].to_string()));
            if let (Some((start, mm)), false) = (size, output["current"].is_null()) {
                // NVIDIA reports a different physical size per mode: compared on its own, not in the layout.
                output.insert("reported_mm".into(), json!(mm));
                line.truncate(start);
            }
            group = "connection/geometry/rotation".into();
            detail = group.clone();
        } else if item.is_some() {
            group = "mode timings/flags".into();
            detail = group.clone();
        } else if line.contains(':') {
            let label = line.trim().split(':').next().unwrap_or("").to_string();
            group = category(&label).into();
            detail = if PROPERTIES.contains(&label.as_str()) { label } else { group.clone() };
        }
        let line = line.replace(" *current", "").trim_end().to_string();
        let prefix = format!("{}:", if output.is_empty() { -1 } else { outputs.len() as i64 });
        fields.entry(format!("{prefix}{group}")).or_default().push(line.clone());
        details.entry(format!("{prefix}{detail}")).or_default().push(line.clone());
        signature.push(line);
    }
    finish_output(&mut output, &mut mode, &mut modes, &mut outputs)?;
    let mut values = Map::new();
    values.insert("framebuffer".into(), json!(format!("{}x{}", &screen[1], &screen[2])));
    values.insert("outputs".into(), Value::Array(outputs));
    values.insert("layout_fields".into(), Value::Object(hashes(&fields)));
    values.insert("layout".into(), json!(digest(signature.join("\n").as_bytes())));
    Ok(State { values, fields: hashes(&details) })
}

pub fn token(state: &State) -> String {
    digest(canonical(&Value::Object(state.values.clone())).as_bytes())
}

pub fn named_output(list: &[Value], name: &Value) -> Option<usize> {
    list.iter().position(|output| &output["name"] == name)
}

pub fn outputs(state: &State) -> &[Value] {
    state.values.get("outputs").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// What the dialog may offer: per output, the progressive modes at its current resolution.
pub fn options(state: &State) -> Value {
    let all = outputs(state);
    let mut allowed = Vec::new();
    for o in all {
        let modes = o["modes"].as_array().cloned().unwrap_or_default();
        let Some(current) = modes.iter().find(|m| m["id"] == o["current"]) else { continue };
        if o["crtc"].is_null() || !progressive(current) {
            continue;
        }
        // An output sharing its CRTC with another (clone mode) cannot change rate alone.
        if all.iter().filter(|s| !s["current"].is_null() && s["crtc"] == o["crtc"]).count() != 1 {
            continue;
        }
        let rates: Vec<Value> = modes.iter().filter(|m| m["width"] == current["width"] && m["height"] == current["height"] && m["hz"].as_str().and_then(|hz| hz.parse::<f64>().ok()).unwrap_or(0.0) > 0.0 && progressive(m)).cloned().collect();
        if !rates.is_empty() {
            allowed.push(json!({"name": o["name"], "current": o["current"], "modes": rates}));
        }
    }
    json!({"token": token(state), "vsync": state.values.get("vsync"), "vsync_reason": state.values.get("vsync_reason"), "outputs": allowed})
}

pub fn differences(before: &State, after: &State) -> Vec<Value> {
    let mut changes: Vec<Value> = Vec::new();
    let mut add = |index: i64, field: &str| {
        if changes.len() < 32 {
            changes.push(json!({"output": index, "field": field}));
        }
    };
    if before.values.get("framebuffer") != after.values.get("framebuffer") {
        add(-1, "framebuffer geometry");
    }
    let (a, b) = (outputs(before), outputs(after));
    for (i, x) in a.iter().enumerate() {
        let Some(other) = named_output(b, &x["name"]) else {
            add(i as i64, "output disappeared");
            continue;
        };
        for (field, label) in [("connection", "connection status changed"), ("reported_mm", "connection/geometry/rotation"), ("current", "current mode mismatch"), ("crtc", "CRTC assignment"), ("modes", "advertised mode timings/flags")] {
            if x.get(field) != b[other].get(field) {
                add(i as i64, label);
            }
        }
    }
    let names = |list: &[Value]| list.iter().map(|o| o["name"].clone()).collect::<Vec<_>>();
    let (old, new) = (names(a), names(b));
    if new.iter().any(|name| !old.contains(name)) {
        add(-1, "output added");
    }
    if old != new {
        add(-1, "output enumeration changed");
    }
    if before.values.get("vsync") != after.values.get("vsync") {
        add(-1, "NVIDIA OpenGL VSync");
    }
    let mut keys: Vec<&String> = before.fields.keys().chain(after.fields.keys()).collect();
    keys.sort();
    keys.dedup();
    for key in keys {
        if before.fields.get(key) != after.fields.get(key) {
            let (index, label) = key.split_once(':').unwrap_or(("0", key));
            add(index.parse().unwrap_or(0), label);
        }
    }
    if before.values.get("layout") != after.values.get("layout") && before.fields == after.fields {
        add(-1, "protected layout fingerprint");
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: &str = "Screen 0: minimum 8 x 8, current 1920 x 1080, maximum 32767 x 32767\n\
        DP-0 connected primary 1920x1080+0+0 (0x11) normal (normal left inverted right x axis y axis) 500mm x 300mm\n\
        \tCRTC: 0\n\tTimestamp: 12\n\
        \x20 1920x1080 (0x11) 148.500MHz +HSync +VSync *current\n\
        \x20       h: width 1920 start 2008 end 2052 total 2200 skew 0 clock 67.50KHz\n\
        \x20       v: height 1080 start 1084 end 1089 total 1125 clock 60.00Hz\n\
        \x20 1920x1080 (0x12) 148.500MHz +HSync +VSync\n\
        \x20       h: width 1920 start 2008 end 2052 total 2200 skew 0 clock 67.50KHz\n\
        \x20       v: height 1080 start 1084 end 1089 total 1125 clock 144.00Hz\n";

    fn state(text: &str) -> State {
        parse(text.as_bytes()).unwrap()
    }

    #[test]
    fn token_modes_and_protection_match_the_cpp_helper() {
        let mut baseline = state(RAW);
        baseline.values.insert("vsync".into(), json!(1));
        baseline.values.insert("vsync_reason".into(), json!(""));
        assert_eq!(token(&baseline), "f4c706d8ba8a4b273f29471d2a2e597a89e7c4aa2d8a9fde1a2ddeb767b7afb3", "token differs from the RC2 fixture");
        let public = options(&baseline);
        assert_eq!(public["outputs"][0]["current"], "0x11");
        assert_eq!(public["outputs"][0]["modes"].as_array().unwrap().len(), 2);

        let changed = state(&RAW.replace("500mm x 300mm", "490mm x 310mm"));
        assert_eq!(changed.values["layout"], baseline.values["layout"]);
        assert_ne!(changed.values["outputs"], baseline.values["outputs"], "mode-specific sizes are protected separately");

        let a = state(&format!("{RAW}\tEDID: private-serial\n\tColorspace: Original\n"));
        let b = state(&format!("{RAW}\tEDID: other-serial\n\tColorspace: Changed\n"));
        let redacted = serde_json::to_string(&differences(&a, &b)).unwrap();
        assert!(redacted.contains("Colorspace") && redacted.contains("other protected properties"));
        assert!(!redacted.contains("serial") && !redacted.contains("Changed"), "diagnostics carry labels only");

        assert_eq!(state(&RAW.replace("Timestamp: 12", "Timestamp: 999")).values["layout"], baseline.values["layout"]);
        assert!(options(&state(&RAW.replace("+VSync *current", "+VSync Interlace *current")))["outputs"].as_array().unwrap().is_empty(), "interlaced current mode refused");
        let cloned = format!("{RAW}{}", RAW[RAW.find("DP-0").unwrap()..].replace("DP-0", "DP-1"));
        assert!(options(&state(&cloned))["outputs"].as_array().unwrap().is_empty(), "shared CRTC not offered");
        assert!(parse(RAW.replace("DP-0", "XWAYLAND0").as_bytes()).is_err());
        assert!(parse(RAW[..RAW.rfind("v: height").unwrap()].as_bytes()).is_err());
    }
}
