// SPDX-License-Identifier: GPL-2.0-or-later
//! A Python RC2 single-desktop receipt owns Openbox XML values, not the entire
//! file. Verify them before asking setup to carry the choice across to Xfwm4.
use crate::{hex, object, receipt};
use doroshell_setup::files::*;
use roxmltree::Document;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

fn fields(xml: &[u8]) -> Result<[Option<String>; 2]> {
    let doc = Document::parse(std::str::from_utf8(xml)?)?;
    let mut sections = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "desktops");
    let section = sections.next().ok_or("Missing Openbox desktops section")?;
    if sections.next().is_some() {
        return Err("Ambiguous Openbox desktops sections".into());
    }
    let mut out = [None, None];
    for (i, tag) in ["number", "firstdesk"].iter().enumerate() {
        let mut nodes = section
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == *tag);
        if let Some(n) = nodes.next() {
            let s = n.text().unwrap_or("").trim();
            if nodes.next().is_some()
                || n.children().any(|n| n.is_element())
                || s.is_empty()
                || !s.bytes().all(|c| c.is_ascii_digit())
            {
                return Err(format!("Ambiguous Openbox desktops/{tag}").into());
            }
            out[i] = Some(s.into());
        }
    }
    if out[0].is_none() {
        return Err("Missing Openbox desktop count".into());
    }
    Ok(out)
}

/// A custom-root receipt records a different, explicitly selected offline
/// profile. It is validated in place and does not select the login WM.
pub fn evidence(home: &Path, expected: bool) -> Result<Option<String>> {
    let file = read_limit(&path(home, &receipt("single-desktop"))?, 32 * 1024 * 1024)?;
    if file == absent() {
        return if expected {
            Err("The RC2 single-desktop receipt was removed".into())
        } else {
            Ok(None)
        };
    }
    if file["mode"] != 0o600 {
        return Err("Unexpected RC2 single-desktop receipt permissions".into());
    }
    let record = object(&file)?;
    let root = record
        .get("config_root")
        .map(|v| v.as_str().ok_or("Invalid RC2 configuration root"))
        .transpose()?;
    if let Some(root) = root {
        let first = root.split('/').next().unwrap_or("");
        if matches!(first, "" | ".config" | ".local" | ".cache" | ".icons")
            || root.chars().any(char::is_control)
            || record["phase"] != "complete"
        {
            return Err("Invalid or incomplete custom-root single-desktop receipt".into());
        }
    } else if record.get("phase").is_some() {
        return Err("Incomplete RC2 single-desktop receipt".into());
    }
    let xml_name = format!("{}/openbox/rc.xml", root.unwrap_or(".config"));
    let snapshots = record["backup"]
        .as_object()
        .ok_or("Missing Openbox workspace backup")?;
    let backup = snapshots
        .get(&xml_name)
        .ok_or("Missing owned Openbox workspace file")?;
    if snapshots.len() != 1 {
        return Err("Unexpected files in the RC2 single-desktop receipt".into());
    }
    let original = json!({"exists":true,"mode":backup["mode"],"data":backup["data"]});
    validate(&original)?;
    let current = read(&path(home, &xml_name)?)?;
    if current["mode"] != original["mode"] {
        return Err("Removed or mode-changed Openbox workspace configuration".into());
    }
    let before = fields(&bytes(&original)?)?;
    let actual = fields(&bytes(&current)?)?;
    let edits = record["edits"]
        .as_array()
        .ok_or("Missing RC2 single-desktop edits")?;
    let mut owned = [false, false];
    for edit in edits {
        let kind = edit["kind"].as_str().ok_or("Invalid workspace edit")?;
        let kind = if root.is_some() {
            kind.strip_prefix("root-")
                .ok_or("Invalid custom-root workspace edit")?
        } else {
            kind
        };
        let n = match kind {
            "desktop" => 0,
            "firstdesk" => 1,
            _ => return Err("Unexpected RC2 workspace edit".into()),
        };
        if owned[n]
            || edit["file"] != xml_name
            || edit["after"] != "1"
            || edit.get("before") != Some(&json!(before[n]))
            || actual[n].as_deref() != Some("1")
        {
            return Err("Edited or incomplete RC2 single-desktop ownership evidence".into());
        }
        owned[n] = true;
    }
    // The oldest default-root records only owned <number>.
    if !owned[0] || (root.is_some() && !owned[1]) {
        return Err("Missing owned RC2 desktop count".into());
    }
    if root.is_some() {
        return Ok(None);
    }
    if path(
        home,
        ".local/state/doroshell-native/modules/single-desktop.json",
    )?
    .try_exists()?
    {
        return Err("Both the RC2 and native optional module claim the desktop count".into());
    }
    let value = hex(&Sha256::digest(bytes(&file)?));
    Ok(Some(value))
}
pub fn recorded(j: &Value) -> Option<&str> {
    j["workspaceEvidence"].as_str()
}
