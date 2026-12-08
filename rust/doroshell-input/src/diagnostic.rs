// SPDX-License-Identifier: GPL-2.0-or-later
//! Read-only evidence about Xorg's AccelerationScheme rules. A bounded reader, not Xorg's parser.
use crate::preferences::Device;
use std::collections::BTreeSet;
use std::ffi::CString;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

#[derive(Clone)]
pub struct Directive {
    pub key: String,
    pub values: Vec<String>,
}

#[derive(Default)]
pub struct Configuration {
    /// InputClass sections that request an acceleration scheme.
    pub rules: Vec<Vec<Directive>>,
    pub issues: BTreeSet<&'static str>,
}

fn normalized(value: &str) -> String {
    value.to_lowercase().replace(['_', ' '], "")
}

fn lex(line: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && quote != Some('\'') {
            let next = chars.next()?;
            if quote == Some('"') && next != '"' && next != '\\' {
                word.push('\\');
            }
            word.push(next);
            started = true;
        } else if let Some(open) = quote {
            if c == open {
                quote = None;
            } else {
                word.push(c);
            }
        } else if c == '"' || c == '\'' {
            quote = Some(c);
            started = true;
        } else if c == '#' {
            break;
        } else if c.is_whitespace() {
            if started {
                tokens.push(std::mem::take(&mut word));
            }
            word.clear();
            started = false;
        } else {
            word.push(c);
            started = true;
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        tokens.push(word);
    }
    Some(tokens)
}

fn fnmatch(pattern: &str, text: &str) -> bool {
    let (Ok(pattern), Ok(text)) = (CString::new(pattern), CString::new(text)) else { return false };
    // Safety: both arguments are valid NUL-terminated strings.
    unsafe { libc::fnmatch(pattern.as_ptr(), text.as_ptr(), 0) == 0 }
}

impl Configuration {
    pub fn parse(&mut self, text: &str) {
        let mut parsed = Vec::new();
        let mut section: Vec<Directive> = Vec::new();
        let mut kind = String::new();
        let mut malformed = false;
        for line in text.split('\n') {
            let Some(mut row) = lex(line) else {
                malformed = true;
                continue;
            };
            if row.is_empty() {
                continue;
            }
            let key = normalized(&row.remove(0));
            let args = row;
            if key == "section" {
                malformed |= !kind.is_empty() || args.len() != 1;
                kind = if args.len() == 1 { normalized(&args[0]) } else { "unknown".into() };
                section.clear();
            } else if key == "endsection" {
                malformed |= kind.is_empty() || !args.is_empty();
                let scheme = section.iter().any(|e| e.key == "option" && e.values.len() == 2 && normalized(&e.values[0]) == "accelerationscheme");
                let identifiers = section.iter().filter(|e| e.key == "identifier" && e.values.len() == 1 && !e.values[0].is_empty()).count();
                if scheme {
                    if kind != "inputclass" {
                        self.issues.insert("unsupported");
                    } else if identifiers != 1 {
                        malformed = true;
                    } else {
                        parsed.push(std::mem::take(&mut section));
                    }
                }
                kind.clear();
                section.clear();
            } else if kind.is_empty() {
                malformed = true;
            } else {
                if (key == "identifier" || key == "driver") && args.len() != 1 {
                    malformed = true;
                }
                if key == "option" && (args.is_empty() || args.len() > 2 || (normalized(&args[0]) == "accelerationscheme" && args.len() != 2)) {
                    malformed = true;
                }
                section.push(Directive { key, values: args });
            }
        }
        if malformed || !kind.is_empty() {
            self.issues.insert("malformed");
        } else {
            self.rules.extend(parsed);
        }
    }

    /// Reads the standard Xorg configuration locations: /etc/X11/xorg.conf and the two xorg.conf.d directories.
    pub fn read_system() -> Configuration {
        Self::read("/etc/X11/xorg.conf", &["/etc/X11/xorg.conf.d", "/usr/share/X11/xorg.conf.d"])
    }

    /// At most 64 files, 64 KiB each and 256 KiB in total; anything else is reported as an issue, not guessed.
    pub fn read(main_file: &str, directories: &[&str]) -> Configuration {
        let mut result = Configuration::default();
        let mut files: Vec<String> = Vec::new();
        if Path::new(main_file).symlink_metadata().is_ok() {
            files.push(main_file.into());
        }
        for directory in directories {
            let Ok(info) = Path::new(directory).symlink_metadata() else { continue };
            let Some(entries) = (info.is_dir()).then(|| std::fs::read_dir(directory).ok()).flatten() else {
                result.issues.insert("unreadable");
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.to_lowercase().ends_with(".conf") || entry.path().is_dir() {
                    continue;
                }
                if files.len() >= 64 {
                    result.issues.insert("bounded");
                    break;
                }
                files.push(format!("{directory}/{name}"));
            }
        }
        files.sort();
        let mut remaining: u64 = 262144;
        for file in files {
            // O_NOFOLLOW refuses symlinks; O_NONBLOCK keeps a FIFO from hanging the page.
            let opened = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&file);
            let Some((mut handle, initial)) = opened.ok().and_then(|f| f.metadata().ok().filter(|m| m.is_file()).map(|m| (f, m))) else {
                result.issues.insert("unreadable");
                continue;
            };
            let limit = remaining.min(65536);
            if initial.len() > limit {
                result.issues.insert("bounded");
                continue;
            }
            let mut bytes = Vec::new();
            let (Ok(size), Ok(last)) = ((&mut handle).take(limit + 1).read_to_end(&mut bytes), handle.metadata()) else {
                result.issues.insert("unreadable");
                continue;
            };
            let size = size as u64;
            remaining = remaining.saturating_sub(size);
            if size > limit {
                result.issues.insert("bounded");
                continue;
            }
            if size != initial.len() || last.len() != initial.len() || initial.mtime() != last.mtime() || initial.mtime_nsec() != last.mtime_nsec() {
                result.issues.insert("changed");
                continue;
            }
            match String::from_utf8(bytes) {
                Ok(text) => result.parse(&text),
                Err(_) => {
                    result.issues.insert("malformed");
                }
            }
        }
        result
    }

    pub fn describe(&self, device: &Device, runtime: bool) -> String {
        let mut problems = self.issues.clone();
        let mut requested = BTreeSet::new();
        for rule in &self.rules {
            let (mut unknown, mut matched) = (false, true);
            let mut schemes = Vec::new();
            for entry in rule {
                let (name, values) = (entry.key.as_str(), &entry.values);
                if name == "identifier" || name == "driver" {
                    continue;
                }
                if name == "option" {
                    if values.len() == 2 && normalized(&values[0]) == "accelerationscheme" {
                        schemes.push(normalized(&values[1]));
                    }
                    continue;
                }
                if values.len() != 1 {
                    unknown = true;
                    continue;
                }
                let alternatives: Vec<&str> = values[0].split('|').collect();
                if alternatives.contains(&"") {
                    unknown = true;
                    continue;
                }
                let negated = name.starts_with("nomatch");
                let key = if negated { &name[2..] } else { name };
                let found = if key == "matchproduct" {
                    alternatives.iter().any(|part| device.name.contains(part))
                } else if key == "matchdevicepath" {
                    alternatives.iter().any(|part| fnmatch(part, &device.node))
                } else if name == "matchispointer" || name == "matchistouchpad" {
                    let expected = normalized(&values[0]);
                    let yes = ["on", "true", "yes", "1"].contains(&expected.as_str());
                    if !yes && !["off", "false", "no", "0"].contains(&expected.as_str()) {
                        unknown = true;
                        continue;
                    }
                    (if name == "matchistouchpad" { device.kind == "touchpad" } else { device.kind == "mouse" || device.kind == "touchpad" }) == yes
                } else {
                    unknown = true;
                    continue;
                };
                if found == negated {
                    matched = false;
                    break;
                }
            }
            if !matched {
                continue;
            }
            if unknown {
                problems.insert("unsupported");
                continue;
            }
            if schemes.iter().any(|s| s != "none" && s != "predictable" && s != "lightweight") {
                problems.insert("malformed");
                continue;
            }
            requested.extend(schemes);
        }
        let mut intent = match requested.len() {
            0 => "no matching scheme request established in standard locations".to_string(),
            1 => format!("matching rule requests {} (intent only)", requested.first().unwrap()),
            _ => "conflicting matching scheme requests; effective scheme unknown".to_string(),
        };
        if !problems.is_empty() {
            intent += &format!("; incomplete: {}", problems.into_iter().collect::<Vec<_>>().join(", "));
        }
        format!(
            "Runtime acceleration-profile control: {}.\nSystem configuration: {intent}.\nCurrent Xorg initialization: unverified; XInput supplies no current-device/session proof. Historical logs and a missing profile do not prove acceleration is disabled.\nThis page cannot change the system scheme. No physical motion test is performed.",
            if runtime { "available" } else { "unavailable for this device/driver" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::mouse;

    #[test]
    fn scheme_rules_are_intent_and_conflicts_or_damage_are_reported() {
        let mut config = Configuration::default();
        config.parse("Section \"InputClass\"\n Identifier \"My Mouse\"\n MatchProduct \"Mouse\"\n MatchDevicePath \"/dev/input/event*\"\n Option \"AccelerationScheme\" \"none\" # comment\n EndSection");
        assert!(config.describe(&mouse(), true).contains("requests none (intent only)"));
        config.parse("Section \"InputClass\"\n Identifier \"Other\"\n Option \"AccelerationScheme\" \"predictable\"\n EndSection");
        assert!(config.describe(&mouse(), true).contains("conflicting"));
        config.parse("Section \"inputclass");
        assert!(config.issues.contains("malformed"));
        assert!(config.describe(&mouse(), false).contains("unavailable for this device/driver.\n") && config.describe(&mouse(), false).contains("; incomplete: malformed."));
    }

    #[test]
    fn reading_is_bounded_and_refuses_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).display().to_string();
        std::fs::create_dir(path("d")).unwrap();
        std::fs::write(path("d/10-mouse.conf"), "Section \"InputClass\"\nIdentifier \"m\"\nNoMatchProduct \"Pad|Other\"\nMatchIsPointer \"on\"\nOption \"AccelerationScheme\" \"none\"\nEndSection\n").unwrap();
        std::fs::write(path("d/ignored.txt"), "Section").unwrap();
        let clean = Configuration::read(&path("xorg.conf"), &[&path("d"), &path("missing")]);
        assert!(clean.issues.is_empty() && clean.describe(&mouse(), true).contains("requests none"));
        std::fs::write(path("d/20-big.conf"), vec![b'#'; 65537]).unwrap();
        std::os::unix::fs::symlink(path("d/10-mouse.conf"), path("d/30-link.conf")).unwrap();
        let issues = Configuration::read(&path("xorg.conf"), &[&path("d")]).issues;
        assert_eq!(issues.into_iter().collect::<Vec<_>>(), ["bounded", "unreadable"]);
    }
}
