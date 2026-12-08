// SPDX-License-Identifier: GPL-2.0-or-later
//! Change one xfwm4 /general property without serializing unrelated settings.
use crate::files::Result;
use roxmltree::{Document, Node};

pub const FILE: &str = ".config/xfce4/xfconf/xfce-perchannel-xml/xfwm4.xml";
const EMPTY: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<channel name=\"xfwm4\" version=\"1.0\">\n</channel>\n";

fn fields<'a>(
    doc: &'a Document<'_>,
    key: &str,
) -> Result<(Node<'a, 'a>, Option<Node<'a, 'a>>, Option<Node<'a, 'a>>)> {
    let leaf = key
        .strip_prefix("/general/")
        .ok_or("Expected an xfwm4 /general property")?;
    if leaf.is_empty() || !leaf.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("Invalid XFConf property name".into());
    }
    let channel = doc.root_element();
    if !channel.has_tag_name("channel")
        || channel.attribute("name") != Some("xfwm4")
        || channel.attribute("version") != Some("1.0")
    {
        return Err("Unsupported xfwm4 channel configuration".into());
    }
    fn child<'a>(node: Node<'a, 'a>, name: &str) -> Result<Option<Node<'a, 'a>>> {
        let mut matching = node
            .children()
            .filter(|n| n.has_tag_name("property") && n.attribute("name") == Some(name));
        let first = matching.next();
        if matching.next().is_some() {
            return Err(format!("Ambiguous XFConf property {name}").into());
        }
        Ok(first)
    }
    let general = child(channel, "general")?;
    if general.is_some_and(|n| n.attribute("type") != Some("empty")) {
        return Err("Unsupported xfwm4 general group".into());
    }
    let prop = general.map(|n| child(n, leaf)).transpose()?.flatten();
    if prop.is_some_and(|n| {
        n.attribute("type").is_none()
            || n.attribute("value").is_none()
            || n.children().any(|c| c.is_element())
    }) {
        return Err(format!("Unsupported XFConf property {key}").into());
    }
    Ok((channel, general, prop))
}

pub fn property(xml: &str, key: &str) -> Result<Option<(String, String)>> {
    let doc = Document::parse(if xml.is_empty() { EMPTY } else { xml })?;
    Ok(fields(&doc, key)?.2.map(|n| {
        (
            n.attribute("type").unwrap().to_owned(),
            n.attribute("value").unwrap().to_owned(),
        )
    }))
}
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
fn append(xml: &str, parent: Node<'_, '_>, child: &str) -> Result<String> {
    let r = parent.range();
    let elem = &xml[r.clone()];
    let mut result = xml.to_owned();
    if elem.ends_with("/>") {
        result.replace_range(
            r.end - 2..r.end,
            &format!(">\n{child}\n</{}>", parent.tag_name().name()),
        );
    } else {
        let at = elem.rfind("</").ok_or("Missing XFConf closing element")? + r.start;
        result.insert_str(at, &format!("{child}\n"));
    }
    Ok(result)
}
pub fn with_property(xml: &str, key: &str, ty: &str, value: Option<&str>) -> Result<String> {
    if xml.is_empty() && value.is_none() {
        return Ok(String::new());
    }
    let xml = if xml.is_empty() { EMPTY } else { xml };
    let doc = Document::parse(xml)?;
    let (channel, general, prop) = fields(&doc, key)?;
    let mut out = xml.to_owned();
    match (prop, value) {
        (Some(n), None) => out.replace_range(n.range(), ""),
        (Some(n), Some(v)) => {
            let mut edits = vec![
                (n.attribute_node("type").unwrap().range_value(), escape(ty)),
                (n.attribute_node("value").unwrap().range_value(), escape(v)),
            ];
            edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
            for (r, val) in edits {
                out.replace_range(r, &val);
            }
        }
        (None, Some(v)) => {
            let leaf = key.strip_prefix("/general/").unwrap();
            let entry = format!(
                "    <property name=\"{leaf}\" type=\"{}\" value=\"{}\"/>",
                escape(ty),
                escape(v)
            );
            out = if let Some(g) = general {
                append(xml, g, &entry)?
            } else {
                append(
                    xml,
                    channel,
                    &format!(
                        "  <property name=\"general\" type=\"empty\">\n{entry}\n  </property>"
                    ),
                )?
            };
        }
        (None, None) => {}
    }
    Ok(out)
}
