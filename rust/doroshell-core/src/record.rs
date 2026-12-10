// SPDX-License-Identifier: GPL-2.0-or-later
use crate::catalog::*;
use doroshell_setup::files::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeSet, path::Path};

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Partial {
    pub request: Vec<String>,
    pub progress: usize,
    pub preset: String,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub version: u32,
    pub next: usize,
    pub panel: String,
    pub active: bool,
    pub phase: String,
    pub owned: Vec<bool>,
    #[serde(rename = "inputPrefsAbsent")]
    pub input_absent: bool,
    pub preset: String,
    pub steps: Vec<String>,
    pub modules: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subset: Option<Partial>,
}
impl Receipt {
    pub fn new() -> Self {
        Self {
            version: 2,
            next: 0,
            panel: String::new(),
            active: false,
            phase: "install".into(),
            owned: vec![],
            input_absent: false,
            preset: "windows".into(),
            steps: vec![],
            modules: vec![],
            subset: None,
        }
    }
    pub fn load(filename: &Path) -> Result<Option<Self>> {
        let state = read_limit(filename, 3 * 1024 * 1024)?;
        if state == absent() {
            return Ok(None);
        }
        if state["mode"] != 0o600 {
            return Err("Unsafe core receipt permissions".into());
        }
        let mut v: Value = serde_json::from_slice(&bytes(&state)?)?;
        if v["version"] == 1 && v.as_object().is_some_and(|o| o.len() == 9) {
            v["steps"] = json!(OLD_STEPS);
            v["modules"] = json!(["core"]);
            v["version"] = json!(2);
        }
        retire_openbox(&mut v)?;
        let j: Self = serde_json::from_value(v)?;
        j.validate()?;
        Ok(Some(j))
    }
    fn validate(&self) -> Result<()> {
        let count = self.steps.len();
        let p = self.phase.as_str();
        if self.version != 2
            || self.next > count
            || self.owned.len() != count
            || !PRESETS.contains(&self.preset.as_str())
            || (!self.panel.is_empty() && !valid_panel(&self.panel))
            || !matches!(p, "install" | "extend" | "installed" | "remove" | "subset")
            || ((p == "subset") != self.subset.is_some())
            || matches!(p, "installed" | "subset") && self.next != count
            || self.active && (!matches!(p, "install" | "extend") || self.next >= count)
            || ![&self.steps, &self.modules]
                .iter()
                .all(|ls| ls.iter().collect::<BTreeSet<_>>().len() == ls.len())
        {
            return Err("Invalid core receipt".into());
        }
        let mut covered = vec![];
        for name in &self.steps {
            stage(name)?;
            if matches!(name.as_str(), "session" | "launchers") {
                covered.extend(
                    GROUPS
                        .iter()
                        .copied()
                        .filter(|s| group(s) == Some(name.as_str())),
                );
            } else {
                covered.push(name);
            }
        }
        let mut expected = wanted(&self.modules)?;
        covered.sort_unstable();
        expected.sort_unstable();
        if covered != expected {
            return Err("Saved module list does not match the installation stages".into());
        }
        if let Some(d) = &self.subset {
            if !PRESETS.contains(&d.preset.as_str())
                || d.request.is_empty()
                || d.request.iter().any(|v| !NAMES.contains(&v.as_str()))
                || d.request.windows(2).any(|w| w[0] >= w[1])
            {
                return Err("Invalid pending partial removal".into());
            }
        }
        Ok(())
    }
    pub fn save(&self, name: &Path) -> Result<()> {
        self.validate()?;
        atomic(name, &serde_json::to_vec(self)?, 0o600)
    }
}
/// Drops the retired Openbox placeholder step that receipts before Xfwm4 recorded.
/// Only a step that owned Openbox's rc.xml (DoroShell 0.3.0-rc.2) is refused.
fn retire_openbox(v: &mut Value) -> Result<()> {
    let seed = v.as_object_mut().and_then(|o| o.remove("seed"));
    let Some(i) = v["steps"]
        .as_array()
        .and_then(|s| s.iter().position(|s| s == RETIRED))
    else {
        return Ok(());
    };
    let owned = v["owned"].as_array_mut().filter(|o| o.len() > i);
    let owned = owned.ok_or("Invalid core receipt")?;
    if owned.remove(i) != false || seed.is_some_and(|s| s != absent()) {
        return Err("This installation manages Openbox for DoroShell 0.3.0-rc.2, which this release no longer supports. Remove it with that release first.".into());
    }
    v["steps"].as_array_mut().unwrap().remove(i);
    let next = v["next"].as_u64().ok_or("Invalid core receipt")? as usize;
    if next > i {
        v["next"] = json!(next - 1);
    } else if next == i {
        // The retired step was about to run; nothing remains to do for it.
        v["active"] = json!(false);
    }
    Ok(())
}
