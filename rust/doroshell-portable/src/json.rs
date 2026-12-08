// SPDX-License-Identifier: GPL-2.0-or-later
//! JSON values as the settings files need them: object keys keep their order, duplicate keys are
//! refused, integers and reals stay distinct, and output matches the earlier writers (2-space indent, ASCII).
use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use std::fmt::Write;

pub type Res<T> = Result<T, String>;

#[derive(Clone, Debug)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}
static NULL: Json = Json::Null;

impl PartialEq for Json {
    fn eq(&self, other: &Json) -> bool {
        use Json::*;
        match (self, other) {
            (Null, Null) => true,
            (Bool(a), Bool(b)) => a == b,
            (Int(a), Int(b)) => a == b,
            (Real(a), Real(b)) => a == b,
            (Str(a), Str(b)) => a == b,
            (Array(a), Array(b)) => a == b,
            // Key order is presentation, not content.
            (Object(a), Object(b)) => a.len() == b.len() && a.iter().all(|(k, v)| other.get(k) == Some(v)),
            _ => false,
        }
    }
}

impl Json {
    pub fn object<const N: usize>(items: [(&str, Json); N]) -> Json {
        Json::Object(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
    pub fn str(text: &str) -> Json {
        Json::Str(text.to_string())
    }
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    /// The member, or null when it is missing; the typed readers below then give their empty value.
    pub fn at(&self, key: &str) -> &Json {
        self.get(key).unwrap_or(&NULL)
    }
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    pub fn is_object(&self) -> bool {
        matches!(self, Json::Object(_))
    }
    pub fn is_array(&self) -> bool {
        matches!(self, Json::Array(_))
    }
    pub fn is_string(&self) -> bool {
        matches!(self, Json::Str(_))
    }
    pub fn is_bool(&self) -> bool {
        matches!(self, Json::Bool(_))
    }
    pub fn text(&self) -> &str {
        if let Json::Str(s) = self { s } else { "" }
    }
    pub fn flag(&self) -> bool {
        *self == Json::Bool(true)
    }
    pub fn int(&self) -> i64 {
        if let Json::Int(n) = self { *n } else { 0 }
    }
    pub fn in_range(&self, low: i64, high: i64) -> bool {
        matches!(self, Json::Int(n) if (low..=high).contains(n))
    }
    pub fn list(&self) -> &[Json] {
        if let Json::Array(items) = self { items } else { &[] }
    }
    pub fn keys(&self) -> Vec<&str> {
        let mut keys: Vec<&str> = match self {
            Json::Object(items) => items.iter().map(|(k, _)| k.as_str()).collect(),
            _ => Vec::new(),
        };
        keys.sort();
        keys
    }
    /// Replace a member in place or append it; only called on objects.
    pub fn set(&mut self, key: &str, value: Json) {
        if let Json::Object(items) = self {
            match items.iter_mut().find(|(k, _)| k == key) {
                Some(slot) => slot.1 = value,
                None => items.push((key.to_string(), value)),
            }
        }
    }
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Json, D::Error> {
        struct Reader;
        impl<'de> Visitor<'de> for Reader {
            type Value = Json;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Null)
            }
            fn visit_bool<E>(self, v: bool) -> Result<Json, E> {
                Ok(Json::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Json, E> {
                Ok(Json::Int(v))
            }
            fn visit_u64<E: Error>(self, v: u64) -> Result<Json, E> {
                i64::try_from(v).map(Json::Int).map_err(|_| E::custom("too big integer"))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Json, E> {
                Ok(Json::Real(v))
            }
            fn visit_str<E>(self, v: &str) -> Result<Json, E> {
                Ok(Json::str(v))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Json::Array(items))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
                let mut items: Vec<(String, Json)> = Vec::new();
                while let Some(key) = map.next_key::<String>()? {
                    if items.iter().any(|(k, _)| *k == key) {
                        return Err(A::Error::custom(format!("duplicate object key \"{key}\"")));
                    }
                    items.push((key, map.next_value()?));
                }
                Ok(Json::Object(items))
            }
        }
        deserializer.deserialize_any(Reader)
    }
}

pub fn decode(raw: &[u8], cap: usize) -> Res<Json> {
    if raw.len() > cap {
        return Err("Settings file is too large.".into());
    }
    match serde_json::from_slice::<Json>(raw) {
        Ok(value) if value.is_object() => Ok(value),
        Ok(_) => Err("Invalid settings file at line 1: an object is expected".into()),
        Err(error) => Err(format!("Invalid settings file at line {}: {error}", error.line())),
    }
}

fn write(out: &mut String, value: &Json, depth: usize) {
    let pad = |out: &mut String, depth: usize| out.push_str(&"  ".repeat(depth));
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Int(n) => write!(out, "{n}").unwrap(),
        // Shortest form that reads back to the same number, always marked as a real.
        Json::Real(n) => write!(out, "{n:?}").unwrap(),
        Json::Str(s) => quote(out, s),
        Json::Array(items) if items.is_empty() => out.push_str("[]"),
        Json::Object(items) if items.is_empty() => out.push_str("{}"),
        Json::Array(items) => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                pad(out, depth + 1);
                write(out, item, depth + 1);
                out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
            }
            pad(out, depth);
            out.push(']');
        }
        Json::Object(items) => {
            out.push_str("{\n");
            for (i, (key, item)) in items.iter().enumerate() {
                pad(out, depth + 1);
                quote(out, key);
                out.push_str(": ");
                write(out, item, depth + 1);
                out.push_str(if i + 1 < items.len() { ",\n" } else { "\n" });
            }
            pad(out, depth);
            out.push('}');
        }
    }
}

fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ' '..='\u{7f}' => out.push(c),
            _ => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    write!(out, "\\u{unit:04X}").unwrap();
                }
            }
        }
    }
    out.push('"');
}

pub fn encode(value: &Json) -> Vec<u8> {
    let mut out = String::new();
    write(&mut out, value, 0);
    out.push('\n');
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_reading_and_compatible_writing() {
        assert!(decode(br#"{"limit":1,"limit":2}"#, 1024).is_err(), "duplicate keys");
        assert!(decode(br#"{"a":{"b":1,"b":1}}"#, 1024).is_err(), "nested duplicate keys");
        assert!(decode(b"[]", 1024).is_err() && decode(b"{} x", 1024).is_err() && decode(b"{}", 1).is_err());
        let value = decode("{\"z\":1,\"a\":[1.0,2,\"\u{e9}\u{1F600}/\\u0001\"],\"e\":{},\"l\":[]}".as_bytes(), 1024).unwrap();
        assert_ne!(value.at("a").list()[0], Json::Int(1), "integers and reals stay distinct");
        let expected = "{\n  \"z\": 1,\n  \"a\": [\n    1.0,\n    2,\n    \"\\u00E9\\uD83D\\uDE00/\\u0001\"\n  ],\n  \"e\": {},\n  \"l\": []\n}\n";
        assert_eq!(String::from_utf8(encode(&value)).unwrap(), expected);
        assert_eq!(decode(&encode(&value), 1024).unwrap(), value);
        assert_eq!(decode(br#"{"a":1,"b":2}"#, 99).unwrap(), decode(br#"{"b":2,"a":1}"#, 99).unwrap());
    }
}
