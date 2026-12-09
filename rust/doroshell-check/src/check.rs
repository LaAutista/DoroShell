// SPDX-License-Identifier: GPL-2.0-or-later
//! The preflight itself. It reads files and asks bounded questions through `Machine::run`; it never writes.
use crate::packages::{self, Group};
use std::{fs, path::Path};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Ok,
    /// Install something.
    MissingPackage,
    /// This session or system cannot run DoroShell.
    Unsupported,
    /// The probe itself could not run, so nothing is known.
    Unavailable,
    /// Works, with a caveat.
    Warning,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::MissingPackage => "missing-package",
            Status::Unsupported => "unsupported",
            Status::Unavailable => "unavailable",
            Status::Warning => "warning",
        }
    }
    pub fn blocks(self) -> bool {
        matches!(self, Status::MissingPackage | Status::Unsupported)
    }
}

pub struct Check {
    pub id: &'static str,
    pub status: Status,
    pub summary: String,
    pub fix: String,
    pub packages: Vec<String>,
}

/// Everything the check may look at. Tests replace `env` and `run`; the files live under `home` and `sysroot`.
pub struct Machine<'a> {
    pub home: String,
    /// Prefix for /etc and /sys; empty on a real system.
    pub sysroot: String,
    /// Panel the user chose with --panel; empty means panel1.
    pub panel: String,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// Run a tool and return (exit code, stdout). None: not installed, or no answer in time.
    pub run: &'a dyn Fn(&str, &[&str]) -> Option<(i32, String)>,
}

pub struct Report {
    pub distribution: String,
    pub arch_based: bool,
    pub desktop: String,
    pub session: String,
    pub active_window_manager: Option<String>,
    pub wifi_adapters: usize,
    pub wired_adapters: usize,
    pub checks: Vec<Check>,
}

fn read(path: &str) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    (meta.is_file() && meta.len() <= 1024 * 1024).then(|| fs::read_to_string(path).ok())?
}

fn os_release(text: &str) -> (String, Vec<String>) {
    let value = |key: &str| {
        text.lines()
            .filter(|line| !line.starts_with('#'))
            .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
            .map(|v| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
    };
    (value("ID").unwrap_or_else(|| "unknown".into()), value("ID_LIKE").unwrap_or_default().split(' ').map(String::from).collect())
}

/// `[panelN]` section names, in file order.
fn panel_groups(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("[panel")?.strip_suffix(']'))
        .filter(|n| !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
        .map(|n| format!("panel{n}"))
        .collect()
}

fn panels_key(text: &str) -> Option<String> {
    text.lines().find_map(|line| Some(line.trim_start().strip_prefix("panels")?.trim_start().strip_prefix('=')?.trim().to_string()))
}

/// The declared panels match the sections, and the wanted one (panel1 unless chosen) is unambiguous.
/// LXQt omits `panels=` for its default single-panel layout, so a missing key means panel1.
fn selected_layout(text: &str, selection: &str) -> bool {
    let mut declared: Vec<String> = panels_key(text).unwrap_or_else(|| "panel1".into()).split(',').map(|id| id.trim().to_string()).collect();
    let mut groups = panel_groups(text);
    declared.sort();
    groups.sort();
    declared == groups && if selection.is_empty() { groups == ["panel1"] } else { groups.iter().filter(|g| *g == selection).count() == 1 }
}

/// `key=value` inside `[section]`, as LXQt writes it.
fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            inside = name == section;
        } else if inside {
            if let Some(value) = line.strip_prefix(key).and_then(|rest| rest.trim_start().strip_prefix('=')) {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// The installer needs a populated widget list of ordinary LXQt widgets; DockBarX layouts are refused.
fn widgets_usable(text: &str, panel: &str) -> bool {
    let plugins = ini_value(text, panel, "plugins").unwrap_or_default();
    let widgets: Vec<&str> = plugins.split(',').map(str::trim).filter(|w| !w.is_empty()).collect();
    !widgets.is_empty() && widgets.iter().all(|w| ini_value(text, w, "type").as_deref().unwrap_or(w) != "dockbarx")
}

/// Name the running X11 window manager advertises through EWMH.
fn active_window_manager(m: &Machine) -> Option<String> {
    (m.env)("DISPLAY").filter(|d| !d.is_empty())?;
    let (code, root) = (m.run)("xprop", &["-root", "_NET_SUPPORTING_WM_CHECK"])?;
    let id = root.trim_end().rsplit_once("window id # ")?.1;
    if code != 0 || u64::from_str_radix(id.strip_prefix("0x")?, 16).ok()? == 0 {
        return None;
    }
    let (code, name) = (m.run)("xprop", &["-id", id, "-notype", "_NET_WM_NAME"])?;
    let name = name.trim_end().strip_prefix("_NET_WM_NAME = \"")?.strip_suffix('"')?;
    (code == 0 && !name.is_empty() && !name.contains(['"', '\n'])).then(|| name.to_string())
}

fn check(id: &'static str, status: Status, summary: impl Into<String>, fix: &str) -> Check {
    Check { id, status, summary: summary.into(), fix: fix.into(), packages: vec![] }
}

pub fn inspect(m: &Machine) -> Report {
    use Status::*;
    let env = |name: &str| (m.env)(name).unwrap_or_default();
    let mut checks = Vec::new();

    let (distro, like) = os_release(&read(&format!("{}/etc/os-release", m.sysroot)).unwrap_or_default());
    let arch = distro == "arch" || like.iter().any(|l| l == "arch");
    checks.push(if arch {
        check("distribution", Ok, format!("Distribution: {distro} (Arch-based)."), "")
    } else {
        check("distribution", Unsupported, format!("Distribution: {distro}. DoroShell needs Arch or an Arch derivative."), "")
    });

    let desktop = env("XDG_CURRENT_DESKTOP");
    checks.push(if desktop.to_lowercase().split(':').any(|d| d == "lxqt") {
        check("desktop", Ok, "Desktop: LXQt.", "")
    } else {
        let shown = if desktop.is_empty() { "not reported" } else { &desktop };
        check("desktop", Unsupported, format!("Desktop: {shown}. DoroShell extends LXQt."), "Log in to an LXQt session and run this again.")
    });

    let mut session = env("XDG_SESSION_TYPE");
    if session.is_empty() {
        session = if !env("WAYLAND_DISPLAY").is_empty() { "wayland" } else if !env("DISPLAY").is_empty() { "x11" } else { "unknown" }.into();
    }
    checks.push(if session == "x11" {
        check("display-server", Ok, "Display server: X11.", "")
    } else {
        check("display-server", Unsupported, format!("Display server: {session}. Only X11 is supported."), "Choose the LXQt (X11) session at the login screen.")
    });

    let moved: Vec<&str> = [("XDG_CONFIG_HOME", ".config"), ("XDG_DATA_HOME", ".local/share"), ("XDG_STATE_HOME", ".local/state")]
        .into_iter()
        .filter(|(variable, standard)| {
            let value = env(variable);
            !value.is_empty() && Path::new(&value) != Path::new(&m.home).join(standard)
        })
        .map(|(variable, _)| variable)
        .collect();
    checks.push(if moved.is_empty() {
        check("home-layout", Ok, "Settings folders use the standard home layout.", "")
    } else {
        check("home-layout", Unsupported, format!("{} point outside the standard home layout.", moved.join(", ")), "Unset them for the desktop session, then run this again.")
    });

    // One bounded dependency test; pacman -T also honours packages that provide another name.
    let mut arguments = vec!["-T"];
    arguments.extend(packages::ALL.iter().map(|(name, _)| *name));
    let missing: Option<Vec<String>> = match (m.run)("pacman", &arguments) {
        Some((0 | 127, out)) => Some(out.lines().filter(|l| !l.is_empty()).map(String::from).collect()),
        _ => None,
    };
    checks.push(if missing.is_some() {
        check("package-manager", Ok, "pacman answered the package query.", "")
    } else {
        check("package-manager", Unavailable, "pacman is not installed or did not answer, so installed packages could not be checked.", "")
    });

    let mut group = |wanted: Group, id: &'static str, present: &str, absent: &str| {
        let Some(missing) = &missing else {
            checks.push(check(id, Unavailable, format!("Not checked: {} (no package query).", present.trim_end_matches('.')), ""));
            return true;
        };
        let lacking: Vec<String> = packages::ALL.iter().filter(|(name, g)| *g == wanted && missing.iter().any(|m| m == name)).map(|(name, _)| name.to_string()).collect();
        let installed = lacking.is_empty();
        checks.push(if installed {
            check(id, Ok, present, "")
        } else {
            Check { packages: lacking.clone(), ..check(id, MissingPackage, format!("{absent} Missing: {}.", lacking.join(", ")), "") }
        });
        installed
    };
    group(Group::Build, "build-tools", "Build tools are installed.", "Build tools are incomplete.");
    group(Group::Desktop, "desktop-packages", "LXQt and Qt packages are installed.", "LXQt or Qt packages are incomplete.");
    group(Group::WindowManager, "window-manager-installed", "Xfwm4 is installed.", "The Xfwm4 window manager is not installed.");
    group(Group::Archive, "archive-actions", "Dolphin and Ark are installed for archive actions.", "Archive actions need Dolphin and Ark.");
    let network_installed = group(Group::Network, "network-packages", "NetworkManager packages are installed.", "Wi-Fi & Network needs NetworkManager packages.");

    // Asked directly: a rustup toolchain works as well as the pacman package and pacman cannot see it.
    // cargo alone is not enough: the build also needs the compiler it drives.
    checks.push(match ((m.run)("cargo", &["--version"]), (m.run)("rustc", &["--version"])) {
        (Some((0, version)), Some((0, _))) => check("rust-toolchain", Ok, format!("Rust toolchain: {}.", version.trim()), ""),
        _ => Check { packages: vec!["rust".into()], ..check("rust-toolchain", MissingPackage, "The Rust toolchain (cargo and rustc) is not installed.", "") },
    });

    // Which window manager is running is a separate fact from whether Xfwm4 is installed.
    let wm = if session == "x11" { active_window_manager(m) } else { None };
    checks.push(match &wm {
        _ if session != "x11" => check("window-manager", Unavailable, "Running window manager not checked outside an X11 session.", ""),
        None => check("window-manager", Unavailable, "The running window manager could not be read (xprop missing or no answer).", ""),
        Some(name) if name.eq_ignore_ascii_case("xfwm4") => check("window-manager", Ok, "Running window manager: Xfwm4.", ""),
        Some(name) => check(
            "window-manager",
            Warning,
            format!("Running window manager: {name}. Snapping, the window theme and single-desktop mode apply to Xfwm4."),
            "In LXQt Session Settings choose xfwm4 as the window manager, then log in again.",
        ),
    });

    // A compositor adds a frame of input delay; DoroShell runs Xfwm4 with its own switched off.
    // This reads the saved Xfwm4 preference, which says nothing about another running window manager.
    const COMPOSITOR_OFF: &str = "xfconf-query -c xfwm4 -p /general/use_compositing -n -t bool -s false";
    checks.push(match (m.run)("xfconf-query", &["-c", "xfwm4", "-p", "/general/use_compositing"]) {
        None => check("compositor", Unavailable, "Xfwm4 compositor setting not checked: xfconf-query is not installed or did not answer.", ""),
        Some((0, value)) if value.trim() == "false" => check("compositor", Ok, "Saved Xfwm4 setting: compositor off (lowest input latency).", ""),
        Some((0, _)) => check("compositor", Warning, "Saved Xfwm4 setting: compositor on, which adds input latency. Setup turns it off.", COMPOSITOR_OFF),
        Some(_) => check("compositor", Unavailable, "Xfwm4 compositor setting could not be read (not saved yet, or its settings service did not answer). Setup turns it off.", COMPOSITOR_OFF),
    });

    let system_default = |relative: &str| {
        let dirs = env("XDG_CONFIG_DIRS");
        let dirs = if dirs.is_empty() { "/etc/xdg".to_string() } else { dirs };
        dirs.split(':').filter(|d| d.starts_with('/')).find_map(|d| read(&format!("{}{d}/{relative}", m.sysroot)))
    };
    let layout = read(&format!("{}/.config/lxqt/panel.conf", m.home))
        .filter(|text| !panel_groups(text).is_empty() || panels_key(text).is_some())
        .or_else(|| system_default("lxqt/panel.conf"));
    checks.push(match &layout {
        Some(text) if selected_layout(text, &m.panel) && !widgets_usable(text, if m.panel.is_empty() { "panel1" } else { &m.panel }) => check(
            "panel-layout",
            Unsupported,
            "The selected panel has no usable LXQt widget list (it is empty or uses DockBarX).",
            "Give the panel standard LXQt widgets (remove DockBarX), then run this again.",
        ),
        Some(text) if selected_layout(text, &m.panel) => {
            check("panel-layout", Ok, format!("Selected taskbar panel: {}", if m.panel.is_empty() { "panel1" } else { &m.panel }), "")
        }
        Some(_) => check(
            "panel-layout",
            Unsupported,
            "Cannot select a panel from this layout.",
            "Check the panel names in panel.conf and pass --panel panelN to the check and installer.",
        ),
        None if missing.is_some() => Check {
            packages: vec!["lxqt-panel".into()],
            ..check("panel-layout", MissingPackage, "No LXQt panel layout exists yet; installing lxqt-panel provides the default.", "")
        },
        None => check("panel-layout", Unavailable, "No LXQt panel layout exists yet; installing lxqt-panel provides the default.", ""),
    });

    // NetworkManager availability and Wi-Fi hardware are separate: an Ethernet-only desktop passes.
    checks.push(match (m.run)("nmcli", &["-t", "-f", "RUNNING", "general"]) {
        None if network_installed && missing.is_some() => check("network-service", Unavailable, "NetworkManager did not answer (nmcli missing or timed out).", ""),
        None => check("network-service", Unavailable, "NetworkManager not checked: nmcli is not installed.", ""),
        Some((0, out)) if out.trim() == "running" => check("network-service", Ok, "NetworkManager is running.", ""),
        Some(_) => check(
            "network-service",
            Warning,
            "NetworkManager is installed but not running, so Wi-Fi & Network cannot list connections.",
            "sudo systemctl enable --now NetworkManager",
        ),
    });

    let (mut wifi, mut wired) = (0, 0);
    for entry in fs::read_dir(format!("{}/sys/class/net", m.sysroot)).into_iter().flatten().flatten() {
        let base = entry.path();
        if base.join("wireless").exists() || base.join("phy80211").exists() {
            wifi += 1;
        } else if base.join("device").exists() {
            wired += 1; // virtual interfaces (lo, bridges) have no device
        }
    }
    checks.push(check(
        "wifi-hardware",
        Ok,
        if wifi > 0 {
            "Wi-Fi adapter found."
        } else if wired > 0 {
            "No Wi-Fi adapter; wired network only, which is supported."
        } else {
            "No network adapter found; Wi-Fi & Network will show none."
        },
        "",
    ));

    Report { distribution: distro, arch_based: arch, desktop, session, active_window_manager: wm, wifi_adapters: wifi, wired_adapters: wired, checks }
}

fn json_str(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out + "\""
}

fn json_list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|i| json_str(i)).collect::<Vec<_>>().join(", "))
}

impl Report {
    pub fn ok(&self) -> bool {
        !self.checks.iter().any(|c| c.status.blocks())
    }

    /// Every package to install, each once, in check order.
    pub fn missing_packages(&self) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for package in self.checks.iter().flat_map(|c| &c.packages) {
            if !all.contains(package) {
                all.push(package.clone());
            }
        }
        all
    }

    pub fn to_json(&self) -> String {
        let checks: Vec<String> = self
            .checks
            .iter()
            .map(|c| {
                format!(
                    "    {{\"id\": {}, \"status\": {}, \"summary\": {}, \"fix\": {}, \"packages\": {}}}",
                    json_str(c.id),
                    json_str(c.status.as_str()),
                    json_str(&c.summary),
                    json_str(&c.fix),
                    json_list(&c.packages)
                )
            })
            .collect();
        format!(
            "{{\n  \"ok\": {},\n  \"distribution\": {},\n  \"arch_based\": {},\n  \"desktop\": {},\n  \"session\": {},\n  \"active_window_manager\": {},\n  \"wifi_adapters\": {},\n  \"wired_adapters\": {},\n  \"missing_packages\": {},\n  \"checks\": [\n{}\n  ]\n}}\n",
            self.ok(),
            json_str(&self.distribution),
            self.arch_based,
            json_str(&self.desktop),
            json_str(&self.session),
            self.active_window_manager.as_deref().map_or("null".into(), json_str),
            self.wifi_adapters,
            self.wired_adapters,
            json_list(&self.missing_packages()),
            checks.join(",\n")
        )
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from("DoroShell compatibility check (nothing is changed)\n\n");
        for c in &self.checks {
            let label = match c.status {
                Status::Ok => "[ok]      ",
                Status::MissingPackage => "[missing] ",
                Status::Unsupported => "[blocked] ",
                Status::Unavailable => "[unknown] ",
                Status::Warning => "[note]    ",
            };
            out += &format!("{label}{}\n", c.summary);
            if !c.fix.is_empty() {
                out += &format!("          Fix: {}\n", c.fix);
            }
        }
        out.push('\n');
        let install = self.missing_packages();
        if !install.is_empty() {
            out += &format!("Install what is missing:\n  sudo pacman -S --needed {}\n\n", install.join(" "));
        }
        let blocking = self.checks.iter().filter(|c| c.status.blocks()).count();
        let unverified = self.checks.iter().filter(|c| c.status == Status::Unavailable).count();
        out += &if blocking > 0 {
            format!("Result: not ready. {blocking} item(s) above must be fixed first.\n")
        } else if unverified > 0 {
            format!("Result: no problem found, but {unverified} item(s) could not be checked.\n")
        } else {
            "Result: ready for DoroShell.\n".to_string()
        };
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, path::PathBuf, time::SystemTime};

    /// A simulated computer: files in a temporary directory, tools answered from these fields.
    struct Fixture {
        dir: PathBuf,
        env: HashMap<&'static str, String>,
        tools: Vec<&'static str>,
        missing: Vec<&'static str>,
        wm: &'static str,
        nm: &'static str,
        compositing: Option<&'static str>,
        panel: &'static str,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("doroshell-check-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let f = Fixture {
                env: HashMap::from([
                    ("XDG_CURRENT_DESKTOP", "LXQt".into()),
                    ("XDG_SESSION_TYPE", "x11".into()),
                    ("DISPLAY", ":99".into()),
                ]),
                tools: vec!["pacman", "xprop", "nmcli", "xfconf-query", "cargo", "rustc"],
                missing: vec![],
                wm: "Xfwm4",
                nm: "running",
                compositing: Some("false"),
                panel: "",
                dir,
            };
            f.write("root/etc/os-release", "NAME=\"CachyOS Linux\"\nID=cachyos\nID_LIKE=arch\n");
            f.write("root/etc/xdg/lxqt/panel.conf", "[General]\npanels=panel1\n\n[panel1]\nplugins=fancymenu, taskbar\nposition=Bottom\n");
            f.write("root/sys/class/net/lo/type", "772\n");
            f.write("root/sys/class/net/enp3s0/device/vendor", "0x8086\n");
            f.write("home/.config/lxqt/panel.conf", "[taskbar]\nbuttonWidth=200\n"); // plugin overrides only, as LXQt leaves it
            f.write("home/.local/state/doroshell/menu.json", "{\"receipt\": true}\n");
            f
        }
        fn path(&self, relative: &str) -> String {
            self.dir.join(relative).to_str().unwrap().to_string()
        }
        fn write(&self, relative: &str, content: &str) {
            let path = self.dir.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
        fn home_snapshot(&self) -> Vec<(PathBuf, Vec<u8>, SystemTime)> {
            fn walk(dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>, SystemTime)>) {
                for entry in fs::read_dir(dir).unwrap().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        walk(&path, out);
                    } else {
                        out.push((path.clone(), fs::read(&path).unwrap(), entry.metadata().unwrap().modified().unwrap()));
                    }
                }
            }
            let mut out = Vec::new();
            walk(&self.dir.join("home"), &mut out);
            out.sort();
            out
        }
        fn inspect(&self) -> Report {
            let env = |name: &str| self.env.get(name).cloned();
            let run = |tool: &str, args: &[&str]| -> Option<(i32, String)> {
                if !self.tools.contains(&tool) {
                    return None;
                }
                Some(match tool {
                    "pacman" => {
                        let lacking: Vec<&str> = args[1..].iter().copied().filter(|a| self.missing.contains(a)).collect();
                        (if lacking.is_empty() { 0 } else { 127 }, lacking.join("\n"))
                    }
                    "xprop" if args.contains(&"-root") => (0, "_NET_SUPPORTING_WM_CHECK(WINDOW): window id # 0x200001\n".into()),
                    "xprop" => (0, format!("_NET_WM_NAME = \"{}\"\n", self.wm)),
                    "nmcli" => (0, format!("{}\n", self.nm)),
                    "cargo" => (0, "cargo 1.98.1 (797e8a9bc 2026-08-05)\n".into()),
                    "rustc" => (0, "rustc 1.98.1\n".into()),
                    _ => self.compositing.map_or((1, String::new()), |v| (0, format!("{v}\n"))),
                })
            };
            let before = self.home_snapshot();
            let report = inspect(&Machine { home: self.path("home"), sysroot: self.path("root"), panel: self.panel.into(), env: &env, run: &run });
            assert!(before == self.home_snapshot(), "the check changed files in the home directory");
            report
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn status(report: &Report, id: &str) -> Status {
        report.checks.iter().find(|c| c.id == id).unwrap_or_else(|| panic!("no check {id}")).status
    }

    #[test]
    fn healthy_ethernet_only_desktop_passes() {
        let r = Fixture::new("healthy").inspect();
        assert!(r.ok(), "{}", r.to_text());
        assert!(r.checks.iter().all(|c| c.status == Status::Ok), "{}", r.to_text());
        assert_eq!((r.wifi_adapters, r.wired_adapters), (0, 1));
        assert!(r.missing_packages().is_empty());
        assert!(r.to_text().ends_with("Result: ready for DoroShell.\n"));
    }

    #[test]
    fn laptop_missing_xfwm4_and_network_tools() {
        let mut f = Fixture::new("laptop");
        f.missing = vec!["xfwm4", "xfconf", "networkmanager", "network-manager-applet", "ark"];
        f.tools = vec!["pacman", "xprop", "cargo", "rustc"];
        f.wm = "Openbox";
        f.write("root/sys/class/net/wlan0/wireless/x", "");
        let r = f.inspect();
        assert!(!r.ok());
        assert_eq!(status(&r, "window-manager-installed"), Status::MissingPackage);
        // The running window manager is reported separately from what is installed.
        assert_eq!(status(&r, "window-manager"), Status::Warning);
        assert_eq!(r.active_window_manager.as_deref(), Some("Openbox"));
        assert_eq!(status(&r, "archive-actions"), Status::MissingPackage);
        assert_eq!(status(&r, "network-packages"), Status::MissingPackage);
        // Absent tools are unavailable probes, not second failures.
        assert_eq!(status(&r, "network-service"), Status::Unavailable);
        assert_eq!(status(&r, "compositor"), Status::Unavailable);
        assert_eq!((r.wifi_adapters, status(&r, "build-tools")), (1, Status::Ok));
        assert_eq!(r.missing_packages(), ["xfwm4", "xfconf", "ark", "networkmanager", "network-manager-applet"]);
        assert!(r.to_text().contains("sudo pacman -S --needed xfwm4 xfconf ark networkmanager network-manager-applet"));
        assert!(!r.to_text().to_lowercase().contains("install openbox"));
    }

    #[test]
    fn missing_probes_are_unknown_not_failures() {
        let mut f = Fixture::new("noprobes");
        f.tools = vec!["nmcli", "cargo", "rustc"];
        let r = f.inspect();
        for id in ["package-manager", "window-manager-installed", "window-manager", "compositor"] {
            assert_eq!(status(&r, id), Status::Unavailable, "{id}");
        }
        assert!(r.ok() && r.missing_packages().is_empty());
        assert!(r.to_text().contains("could not be checked"));
    }

    #[test]
    fn unsupported_sessions_block() {
        let mut f = Fixture::new("unsupported");
        f.env.insert("XDG_SESSION_TYPE", "wayland".into());
        f.env.insert("XDG_CURRENT_DESKTOP", "KDE".into());
        f.env.insert("XDG_CONFIG_HOME", f.path("elsewhere"));
        f.write("root/etc/os-release", "ID=fedora\n");
        let r = f.inspect();
        for id in ["display-server", "desktop", "distribution", "home-layout"] {
            assert_eq!(status(&r, id), Status::Unsupported, "{id}");
        }
        assert!(!r.ok());
        assert_eq!(status(&r, "window-manager"), Status::Unavailable);
        // The standard location spelled with a trailing slash is still the standard location.
        f.env.insert("XDG_CONFIG_HOME", f.path("home/.config/"));
        assert_eq!(status(&f.inspect(), "home-layout"), Status::Ok);
    }

    #[test]
    fn panel_selection() {
        let mut f = Fixture::new("panels");
        f.write("home/.config/lxqt/panel.conf", "[General]\npanels=panel1, panel2\n\n[panel1]\nplugins=taskbar\n\n[panel2]\nplugins=dock, clock\n\n[dock]\ntype=taskbar\n");
        assert_eq!(status(&f.inspect(), "panel-layout"), Status::Unsupported); // ambiguous without a choice
        f.panel = "panel2";
        assert_eq!(status(&f.inspect(), "panel-layout"), Status::Ok);
        f.panel = "panel3";
        assert_eq!(status(&f.inspect(), "panel-layout"), Status::Unsupported);
        // The installer refuses an empty widget list and DockBarX, by name or by type; so does the check.
        for layout in ["[panel1]\n", "[panel1]\nplugins=dockbarx\n", "[panel1]\nplugins=dock, clock\n\n[dock]\ntype=dockbarx\n"] {
            f.write("home/.config/lxqt/panel.conf", layout);
            f.panel = "";
            let r = f.inspect();
            assert_eq!(status(&r, "panel-layout"), Status::Unsupported, "{layout}");
            assert!(!r.ok());
        }
        // Declared panels that do not match the sections are never selectable.
        f.write("home/.config/lxqt/panel.conf", "panels=panel1\n[panel1]\n[panel2]\n[panel02]\n[panelx]\n");
        f.panel = "panel1";
        assert_eq!(status(&f.inspect(), "panel-layout"), Status::Unsupported);
        // No layout anywhere: lxqt-panel supplies it.
        fs::remove_file(f.path("home/.config/lxqt/panel.conf")).unwrap();
        fs::remove_file(f.path("root/etc/xdg/lxqt/panel.conf")).unwrap();
        f.panel = "";
        let r = f.inspect();
        assert_eq!(status(&r, "panel-layout"), Status::MissingPackage);
        assert_eq!(r.missing_packages(), ["lxqt-panel"]);
        f.tools.retain(|t| *t != "rustc"); // cargo without its compiler cannot build
        let r = f.inspect();
        assert_eq!(status(&r, "rust-toolchain"), Status::MissingPackage);
        assert_eq!(r.missing_packages(), ["rust", "lxqt-panel"]);
    }

    #[test]
    fn compositor_and_stopped_network_are_notes() {
        let mut f = Fixture::new("notes");
        f.compositing = Some("true");
        f.nm = "not running";
        let r = f.inspect();
        assert_eq!((status(&r, "compositor"), status(&r, "network-service")), (Status::Warning, Status::Warning));
        assert!(r.ok() && r.to_text().contains("use_compositing -n -t bool -s false"));
        f.compositing = None; // the query failed: the cause is not known, so neither is the setting
        assert_eq!(status(&f.inspect(), "compositor"), Status::Unavailable);
        f.compositing = Some("false");
        f.wm = "Openbox";
        let r = f.inspect();
        let summary = &r.checks.iter().find(|c| c.id == "compositor").unwrap().summary;
        assert!(summary.starts_with("Saved Xfwm4 setting"), "with another window manager running this is only the saved preference: {summary}");
    }

    #[test]
    fn json_report() {
        let mut f = Fixture::new("json");
        f.wm = "odd \\ name";
        f.missing = vec!["ark"];
        let json = f.inspect().to_json();
        for part in ["\"ok\": false", "\"active_window_manager\": \"odd \\\\ name\"", "\"missing_packages\": [\"ark\"]", "\"id\": \"archive-actions\", \"status\": \"missing-package\"", "\"wired_adapters\": 1"] {
            assert!(json.contains(part), "{part} not in {json}");
        }
        assert_eq!(json_str("a\"b\\c\n\u{1}é"), "\"a\\\"b\\\\c\\u000a\\u0001é\"");
        assert_eq!(json.matches('{').count(), json.matches('}').count());
    }
}
