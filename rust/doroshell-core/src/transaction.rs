// SPDX-License-Identifier: GPL-2.0-or-later
use crate::{catalog::*, record::*};
use doroshell_setup::appearance_upgrade::{self, Action};
use doroshell_setup::files::*;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    env, fs, io,
    os::unix::fs::{symlink, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub struct Core<'a> {
    pub home: &'a Path,
    pub bin: &'a Path,
}
impl Core<'_> {
    fn child(&self, program: &str, args: &[&str], capture: bool) -> Result<Vec<u8>> {
        let mut cmd = Command::new(self.bin.join(program));
        cmd.args(args).env("HOME", self.home);
        if program == "doroshell-theme" {
            doroshell_setup::session_bus::isolate_if_foreign(&mut cmd, self.home);
        }
        for (k, dir) in [
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_STATE_HOME", ".local/state"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_CACHE_HOME", ".cache"),
        ] {
            cmd.env(k, self.home.join(dir));
        }
        let (status, bytes) = if capture {
            let r = cmd.stderr(Stdio::inherit()).output()?;
            (r.status, r.stdout)
        } else {
            (cmd.status()?, vec![])
        };
        if !status.success() {
            return Err(format!("{} {} failed ({status})", program, args.join(" ")).into());
        }
        Ok(bytes)
    }
    fn exists(&self, name: &str) -> Result<bool> {
        Ok(path(self.home, name)?.try_exists()?)
    }
    fn alias(&self, s: &Stage) -> Result<PathBuf> {
        let leaf = Path::new(&s.receipt)
            .file_name()
            .ok_or("Missing maintenance alias")?;
        Ok(path(self.home, ".local/bin")?.join(leaf))
    }
    fn valid_alias(&self, p: &Path) -> Result<bool> {
        match fs::symlink_metadata(p) {
            Ok(m)
                if m.is_symlink()
                    && fs::read_link(p)? == self.bin.join("doroshell-maintenance") =>
            {
                Ok(true)
            }
            Ok(_) => Err(format!("Preserving edited maintenance command: {}", p.display()).into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    fn preset(&self) -> Result<String> {
        let value: Value =
            serde_json::from_slice(&self.child("doroshell-theme", &["--status"], true)?)?;
        let name = value["preset"].as_str().ok_or("Missing theme preset")?;
        if !PRESETS.contains(&name) || value["pending"] == true {
            return Err("Resolve the existing theme transaction first".into());
        }
        Ok(name.to_owned())
    }
    fn select(&self, j: &mut Receipt, req: &[String], panel: &str, fresh: bool) -> Result<()> {
        let default = vec!["core".to_owned()];
        let req = if fresh && req.is_empty() {
            &default
        } else {
            req
        };
        let wanted = wanted(req)?;
        let has_panel = j.steps.iter().any(|s| s == "panel");
        if !panel.is_empty() {
            if !has_panel && !wanted.contains(&"panel") {
                return Err("--panel requires the native-panel module".into());
            }
            if has_panel && j.panel != panel {
                return Err("Requested panel differs from the recorded selection".into());
            }
            j.panel = panel.to_owned();
        }
        let initial = j.steps.len();
        for name in wanted {
            if j.steps
                .iter()
                .any(|s| s == name || Some(s.as_str()) == group(name))
            {
                continue;
            }
            if !fresh && j.phase != "installed" {
                return Err(
                    "Finish the pending core transaction before extending its scope".into(),
                );
            }
            let s = stage(name)?;
            let mut exists = if s.program == "doroshell-maintenance" {
                self.valid_alias(&self.alias(&s)?)?
            } else {
                let p = path(self.home, &s.receipt)?;
                if p.try_exists()? && !p.is_file() {
                    return Err(format!("Invalid existing {}", s.receipt).into());
                }
                p.is_file()
            };
            if let Some(g) = group(name) {
                exists |= self.exists(&format!("{STATE}/{g}.json"))?;
            }
            match name {
                "snap" => exists |= self.exists(&format!("{STATE}/wm.json"))?,
                "start-key" => {
                    exists |= self.exists(&format!("{STATE}/modules/start-shortcut.json"))?
                        || self.exists(".local/state/lxqt-comfort/menu-integration.json")?
                }
                "theme" => j.preset = self.preset()?,
                "input" => {
                    j.input_absent = !self.exists(".config/doroshell/input-preferences.json")?
                }
                "panel" => {
                    if self.exists(".local/state/doroshell/native-panel.json")?
                        || self.exists(".local/bin/doroshell-native-panel")?
                    {
                        return Err("An RC2 panel installation exists. Remove RC2 with its own remover first.".into());
                    }
                    if exists && !panel.is_empty() {
                        return Err("An independently managed panel already exists".into());
                    }
                    if !exists {
                        let mut args = vec!["--plan"];
                        if !panel.is_empty() {
                            args.extend(["--panel", panel]);
                        }
                        self.child(s.program, &args, false)?;
                    }
                }
                _ => (),
            }
            j.steps.push(name.into());
            j.owned.push(!exists);
        }
        if !fresh && j.steps.len() > initial {
            j.phase = "extend".into();
        }
        for name in req {
            if !j.modules.contains(name) {
                j.modules.push(name.clone());
            }
        }
        Ok(())
    }
    fn step(&self, j: &Receipt, n: usize, remove: bool) -> Result<()> {
        if !j.owned[n] {
            return Ok(());
        }
        let s = stage(&j.steps[n])?;
        match s.program {
            "doroshell-maintenance" => {
                let alias = self.alias(&s)?;
                let exists = self.valid_alias(&alias)?;
                if exists && remove {
                    fs::remove_file(&alias)?;
                    sync_parent(&alias)?;
                }
                if !exists && !remove {
                    let dest = self.bin.join(s.program);
                    if !dest.is_file() || fs::metadata(&dest)?.permissions().mode() & 0o111 == 0 {
                        return Err("Missing maintenance command".into());
                    }
                    fs::create_dir_all(alias.parent().unwrap())?;
                    symlink(dest, &alias)?;
                    sync_parent(&alias)?;
                }
                return Ok(());
            }
            _ => (),
        }
        let mut args: Vec<&str> = s.options.iter().map(String::as_str).collect();
        match s.name.as_str() {
            "theme" => {
                let pend = ".local/state/doroshell/theme-native-pending.json";
                if remove && self.exists(pend)? {
                    let v: Value = serde_json::from_slice(&bytes(&read_limit(
                        &path(self.home, pend)?,
                        64 * 1024 * 1024,
                    )?)?)?;
                    if v["restore"] == false {
                        self.child(s.program, &["--apply", &j.preset], false)?;
                    }
                }
                if remove && !self.exists(&s.receipt)? && !self.exists(pend)? {
                    return Ok(());
                }
                if remove {
                    args.push("--restore")
                } else {
                    args.extend(["--apply", &j.preset]);
                }
            }
            "cursor" => args.push(if remove { "--rollback" } else { "--apply" }),
            _ => {
                args.push("--recover");
                self.child(s.program, &args, false)?;
                args.pop();
                args.push(if remove { "--undo" } else { "--apply" });
                if !remove && s.name == "panel" && !j.panel.is_empty() {
                    args.extend(["--panel", &j.panel]);
                }
            }
        }
        self.child(s.program, &args, false)?;
        if remove
            && s.name == "input"
            && j.input_absent
            && self.exists(".config/doroshell/input-preferences.json")?
        {
            let mut args = vec!["--remove-first-login"];
            if env::var_os("HOME").as_deref() != Some(self.home.as_os_str()) {
                args.push("--offline");
            }
            self.child("doroshell-input-preferences", &args, false)?;
        }
        Ok(())
    }
    fn refresh(&self, j: &Receipt) -> Result<()> {
        for (n, name) in j.steps.iter().enumerate() {
            if !j.owned[n] {
                continue;
            }
            if name == "theme" {
                let receipt =
                    read_limit(&path(self.home, &stage(name)?.receipt)?, 64 * 1024 * 1024)?;
                if receipt == absent() {
                    return Err("Missing managed theme receipt".into());
                }
                let saved: Value = serde_json::from_slice(&bytes(&receipt)?)?;
                if saved["backup"].get(RC).is_some() {
                    return Err("This theme was installed by DoroShell 0.3.0-rc.2 for Openbox, which this release no longer supports. Remove it with that release first.".into());
                }
                continue;
            }
            if !matches!(name.as_str(), "desktop" | "input" | "snap" | "session") {
                continue;
            }
            if !self.exists(&stage(name)?.receipt)? {
                return Err(format!("Missing managed {name} receipt").into());
            }
            self.step(j, n, false)?;
        }
        appearance_upgrade::run(self.home, self.bin, Action::Stage)
    }
    fn partial(&self, j: &mut Receipt, file: &Path, req: &[String]) -> Result<()> {
        let mut req = req.to_vec();
        req.sort();
        req.dedup();
        if let Some(p) = &j.subset {
            if !req.is_empty() && req != p.request {
                return Err("Finish the recorded partial removal with --recover".into());
            }
            req = p.request.clone();
        } else if j.phase != "installed" {
            return Err("Finish the pending installation before partial removal".into());
        }
        if req.is_empty() {
            return Err("Missing partial removal request".into());
        }
        let p = partition(j, &req)?;
        if j.subset.is_none() {
            if j.modules == p.modules {
                println!("The requested change leaves the recorded module selection unchanged.");
                return Ok(());
            }
            let mut preset = j.preset.clone();
            for i in &p.undo {
                let s = stage(&j.steps[*i])?;
                if s.program != "doroshell-maintenance" && !self.exists(&s.receipt)? {
                    return Err(format!("Missing managed receipt: {}", s.receipt).into());
                }
            }
            if p.reapply.iter().any(|i| j.steps[*i] == "theme") {
                preset = self.preset()?;
            }
            j.subset = Some(Partial {
                request: req,
                progress: 0,
                preset,
            });
            j.phase = "subset".into();
            j.save(file)?;
        }
        let detail = j.subset.as_ref().unwrap().clone();
        if p.undo.iter().any(|&i| j.steps[i] == "theme") {
            appearance_upgrade::run(self.home, self.bin, Action::Release)?;
        }
        let actions = [p.undo.as_slice(), p.reapply.as_slice()].concat();
        if detail.progress > actions.len() {
            return Err("Invalid pending partial removal".into());
        }
        let mut temp = j.clone();
        temp.preset = detail.preset.clone();
        for (at, i) in actions.into_iter().enumerate().skip(detail.progress) {
            if j.steps[i] == "theme"
                && p.reapply.contains(&i)
                && self.exists(&stage("theme")?.receipt)?
                && !self.exists(".local/state/doroshell/theme-native-pending.json")?
                && self.preset()? != detail.preset
            {
                return Err("Theme selection changed while removing modules".into());
            }
            self.step(&temp, i, at < p.undo.len())?;
            j.subset.as_mut().unwrap().progress = at + 1;
            j.save(file)?;
        }
        j.owned = p.retained.iter().map(|i| j.owned[*i]).collect();
        j.steps = p.retained.iter().map(|i| j.steps[*i].clone()).collect();
        if !j.steps.iter().any(|s| s == "panel") {
            j.panel.clear();
        }
        j.modules = p.modules;
        j.preset = detail.preset;
        j.subset = None;
        j.phase = "installed".into();
        j.next = j.steps.len();
        j.save(file)?;
        println!("Remaining modules: {}", j.modules.join(", "));
        Ok(())
    }
    pub fn run(&self, op: &str, panel: &str, requested: &[String]) -> Result<()> {
        home_ok(self.home)?;
        if env::var_os("HOME").as_deref() == Some(self.home.as_os_str()) {
            for (k, dir) in [
                ("XDG_CONFIG_HOME", ".config"),
                ("XDG_STATE_HOME", ".local/state"),
                ("XDG_DATA_HOME", ".local/share"),
            ] {
                if let Some(v) = env::var_os(k) {
                    if !v.is_empty() && Path::new(&v) != self.home.join(dir) {
                        return Err(format!("Unsupported custom {k}").into());
                    }
                }
            }
        }
        if op == "packages" {
            self.child("doroshell-setup", &["--packages"], false)?;
            return Ok(());
        }
        let file = path(self.home, &format!("{STATE}/core.json"))?;
        let _lock = if op != "plan" {
            Some(QtLock::acquire(&path(
                self.home,
                &format!("{STATE}/core.lock"),
            )?)?)
        } else {
            None
        };
        let old = Receipt::load(&file)?;
        let fresh = old.is_none();
        if fresh && matches!(op, "recover" | "remove") {
            return Ok(());
        }
        let mut j = old.clone().unwrap_or_else(Receipt::new);
        if j.phase == "subset" {
            if op == "recover" || op == "remove" && !requested.is_empty() {
                return self.partial(&mut j, &file, requested);
            }
            return Err("Finish the pending partial removal with --recover".into());
        }
        if op == "remove" && !requested.is_empty() {
            return self.partial(&mut j, &file, requested);
        }
        if op == "apply" && j.phase == "remove" {
            return Err("Finish the pending removal with --recover".into());
        }
        if op == "refresh" && !matches!(j.phase.as_str(), "installed" | "extend") {
            return Err("Refresh requires an installed core selection".into());
        }
        if matches!(op, "plan" | "apply" | "refresh") {
            self.select(&mut j, requested, panel, fresh)?;
        }
        if op == "plan" {
            println!(
                "Core transaction: {}\nModules: {}",
                j.phase,
                j.modules.join(", ")
            );
            if !j.panel.is_empty() {
                println!("Selected taskbar: {}", j.panel);
            }
            for (s, owned) in j.steps.iter().zip(&j.owned) {
                println!("{} {s}", if *owned { "Manage" } else { "Preserve" });
            }
            return Ok(());
        }
        if old.as_ref() != Some(&j) {
            j.save(&file)?;
        }
        if op == "remove" && j.phase != "remove" {
            if j.active {
                j.next += 1;
            }
            j.active = false;
            j.phase = "remove".into();
            j.save(&file)?;
        }
        match j.phase.as_str() {
            "installed" => self.refresh(&j)?,
            "install" | "extend" => {
                while j.next < j.steps.len() {
                    if !j.active {
                        if j.owned[j.next] {
                            let s = stage(&j.steps[j.next])?;
                            let name = if s.program == "doroshell-maintenance" {
                                self.alias(&s)?
                            } else {
                                path(self.home, &s.receipt)?
                            };
                            if fs::symlink_metadata(&name).is_ok() {
                                return Err(format!("New ownership or personal configuration appeared during install: {}",name.display()).into());
                            }
                        }
                        j.active = true;
                        j.save(&file)?;
                    }
                    self.step(&j, j.next, false)?;
                    j.active = false;
                    j.next += 1;
                    j.save(&file)?;
                }
                if j.phase == "extend" {
                    self.refresh(&j)?;
                }
                j.phase = "installed".into();
                j.save(&file)?;
            }
            "remove" => {
                appearance_upgrade::run(self.home, self.bin, Action::Release)?;
                while j.next > 0 {
                    self.step(&j, j.next - 1, true)?;
                    j.next -= 1;
                    j.save(&file)?;
                }
                write(&file, &absent())?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}
struct Partition {
    modules: Vec<String>,
    retained: Vec<usize>,
    undo: Vec<usize>,
    reapply: Vec<usize>,
}
fn partition(j: &Receipt, req: &[String]) -> Result<Partition> {
    let mut remaining = j.modules.clone();
    let contains = |list: &[String], s: &str| list.iter().any(|n| n == s);
    if contains(&remaining, "core")
        && !contains(req, "core")
        && req
            .iter()
            .any(|m| m == "clipboard" || FULL.contains(&m.as_str()))
    {
        remaining.retain(|x| x != "core");
        for &m in FULL {
            if !contains(&remaining, m) {
                remaining.push(m.into());
            }
        }
    }
    for m in req {
        if !NAMES.contains(&m.as_str()) {
            return Err(format!("Unknown removal module: {m}").into());
        }
        if m == "none" {
            continue;
        }
        remaining.retain(|x| {
            x != m
                && !(m == "core" && FULL.contains(&x.as_str()))
                && !(m == "menu" && x == "default-start-key")
                && !(m == "clipboard" && x == "default-clipboard-entry")
        });
    }
    let wanted = wanted(&remaining)?;
    let mut plan = Partition {
        modules: remaining,
        retained: vec![],
        undo: vec![],
        reapply: vec![],
    };
    let mut changing: BTreeSet<&str> = BTreeSet::new();
    for (i, name) in j.steps.iter().enumerate() {
        let keep = if matches!(name.as_str(), "session" | "launchers") {
            let member: Vec<_> = GROUPS
                .iter()
                .filter(|s| group(s) == Some(name.as_str()))
                .collect();
            let have = member.iter().filter(|s| wanted.contains(s)).count();
            if have > 0 && have != member.len() {
                return Err(format!(
                    "The older combined {name} receipt cannot be partially removed"
                )
                .into());
            }
            have > 0
        } else {
            wanted.contains(&name.as_str())
        };
        if keep {
            plan.retained.push(i);
        }
        if !j.owned[i] {
            continue;
        }
        if !keep || shared(name).iter().any(|f| changing.contains(f)) {
            if keep && name == "session" {
                return Err("The older combined session receipt cannot be safely rebased".into());
            }
            plan.undo.push(i);
            if keep {
                plan.reapply.push(i);
            }
            changing.extend(shared(name));
        }
    }
    plan.undo.reverse();
    Ok(plan)
}
