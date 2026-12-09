// SPDX-License-Identifier: GPL-2.0-or-later
//! doroshell-display query | apply JSON | scale PERCENT | restore | restore-dpi
//! `restore-dpi` only sets Xft.dpi: from the saved scale, or 96 when nothing is saved and the X server has
//! none. The session runs it before the window manager.
//! `apply` tests a refresh rate and/or NVIDIA VSync, waits 15 s for "keep\n" on stdin, and puts the
//! original back otherwise. Kept choices and the UI scale are saved and reapplied by `restore` at login.
mod saved;
mod state;

use serde_json::{json, Map, Value};
use state::{differences, named_output, options, outputs, parse, token, Error, State};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static STOPPED: AtomicBool = AtomicBool::new(false);
extern "C" fn cancel(_: libc::c_int) {
    STOPPED.store(true, Ordering::SeqCst);
}

fn write_message(message: Value) {
    let bytes = format!("{message}\n").into_bytes();
    let mut offset = 0;
    while offset < bytes.len() {
        // Raw write: a closed dialog pipe must never abort a rollback in progress.
        let n = unsafe { libc::write(1, bytes[offset..].as_ptr().cast(), bytes.len() - offset) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if n <= 0 {
            return;
        }
        offset += n as usize;
    }
}

#[derive(Default)]
struct Commands {
    /// While the user decides, no command may outlive the confirmation deadline.
    decision: std::cell::Cell<Option<Instant>>,
}
impl Commands {
    fn expired(&self) -> bool {
        self.decision.get().is_some_and(|deadline| Instant::now() >= deadline)
    }
    fn run(&self, program: &str, args: &[&str]) -> Result<Vec<u8>, Error> {
        let deadline_error = || Error::with("Confirmation deadline reached", "deadline", Vec::new());
        let mut timeout = Duration::from_millis(4000);
        if let Some(deadline) = self.decision.get() {
            timeout = timeout.min(deadline.saturating_duration_since(Instant::now()));
            if timeout.is_zero() {
                return Err(deadline_error());
            }
        }
        let limit = Instant::now() + timeout;
        let mut child = Command::new(program).args(args).env("LC_ALL", "C").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|_| Error::with(format!("{program} unavailable or timed out"), "command_unavailable", Vec::new()))?;
        // Drain both pipes on threads so a long answer cannot stall the child.
        let drain = |mut pipe: Box<dyn Read + Send>| {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                bytes
            })
        };
        let (out, err) = (drain(Box::new(child.stdout.take().unwrap())), drain(Box::new(child.stderr.take().unwrap())));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < limit => std::thread::sleep(Duration::from_millis(5)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(if self.expired() { deadline_error() } else { Error::with(format!("{program} unavailable or timed out"), "command_timeout", Vec::new()) });
                }
            }
        };
        let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
        let error = String::from_utf8_lossy(&err).trim().to_string();
        if !status.success() || error.contains("ERROR:") {
            return Err(Error::with(format!("{program}: {}", if error.is_empty() { "operation failed" } else { &error }), "command_failed", Vec::new()));
        }
        Ok(out)
    }
    fn snapshot(&self) -> Result<State, Error> {
        if std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "x11".into()) != "x11" {
            return Err(Error::new("These controls require an X11 session"));
        }
        let mut state = parse(&self.run("xrandr", &["--current", "--verbose"])?)?;
        let vsync = self.run("nvidia-settings", &["-t", "-q", "[screen:0]/SyncToVBlank"]).and_then(|reply| match String::from_utf8_lossy(&reply).trim() {
            "0" => Ok(0),
            "1" => Ok(1),
            _ => Err(Error::new("NVIDIA OpenGL SyncToVBlank unavailable on X screen 0")),
        });
        match vsync {
            Ok(value) => {
                state.values.insert("vsync".into(), json!(value));
                state.values.insert("vsync_reason".into(), json!(""));
            }
            Err(error) if error.reason == "deadline" => return Err(error),
            Err(_) => {
                state.values.insert("vsync".into(), Value::Null);
                state.values.insert("vsync_reason".into(), json!("NVIDIA OpenGL control unavailable. Intel/AMD: use application VSync settings."));
            }
        }
        Ok(state)
    }
    fn set_mode(&self, output: &str, id: &str) -> Result<(), Error> {
        self.run("xrandr", &["--output", output, "--mode", id]).map(drop)
    }
    fn set_vsync(&self, setting: &Value) -> Result<(), Error> {
        self.run("nvidia-settings", &["-a", &format!("[screen:0]/SyncToVBlank={}", setting.as_i64().unwrap_or(0))]).map(drop)
    }
}

fn phase<T>(name: &str, result: Result<T, Error>) -> Result<T, Error> {
    result.map_err(|mut error| {
        error.phase(name);
        error
    })
}

struct Transaction<'a> {
    commands: &'a Commands,
    before: State,
    expected: State,
    target: Option<usize>,
    requested: String,
    original: String,
    output: String,
    mode_attempted: bool,
    vsync_attempted: bool,
    verified: bool,
}
impl<'a> Transaction<'a> {
    fn new(commands: &'a Commands, request: &Map<String, Value>) -> Result<Self, Error> {
        if request.keys().any(|key| !["token", "output", "mode", "vsync"].contains(&key.as_str())) {
            return Err(Error::new("Invalid display request"));
        }
        let before = commands.snapshot()?;
        if request.get("token").and_then(Value::as_str) != Some(token(&before).as_str()) {
            return Err(Error::new("Display settings changed. Reload before applying."));
        }
        let mut txn = Self { commands, expected: before.clone(), before, target: None, requested: String::new(), original: String::new(), output: String::new(), mode_attempted: false, vsync_attempted: false, verified: false };
        let (name, mode) = (request.get("output").unwrap_or(&Value::Null), request.get("mode").unwrap_or(&Value::Null));
        if !name.is_null() || !mode.is_null() {
            let allowed = options(&txn.before);
            let allowed = allowed["outputs"].as_array().unwrap();
            let valid = mode.is_string() && named_output(allowed, name).is_some_and(|index| allowed[index]["modes"].as_array().unwrap().iter().any(|m| &m["id"] == mode));
            if !valid {
                return Err(Error::new("Choose an advertised refresh mode at the current resolution"));
            }
            let mut list = outputs(&txn.expected).to_vec();
            let target = named_output(&list, name).ok_or_else(|| Error::new("Choose an advertised refresh mode at the current resolution"))?;
            txn.original = list[target]["current"].as_str().unwrap_or("").into();
            txn.requested = mode.as_str().unwrap_or("").into();
            txn.output = name.as_str().unwrap_or("").into();
            list[target]["current"] = mode.clone();
            txn.expected.values.insert("outputs".into(), Value::Array(list));
            txn.target = Some(target);
        }
        if let Some(vsync) = request.get("vsync") {
            let wanted = vsync.as_f64().filter(|v| *v == 0.0 || *v == 1.0);
            match (wanted, txn.before.values["vsync"].is_null()) {
                (Some(value), false) => txn.expected.values.insert("vsync".into(), json!(value as i64)),
                _ => return Err(Error::new("NVIDIA OpenGL VSync is unsupported or the value is invalid")),
            };
        }
        Ok(txn)
    }

    /// Until the first verified snapshot, accept the physical size the driver reports for the new mode.
    fn expected_outputs(&self, actual: &State) -> Vec<Value> {
        let mut list = outputs(&self.expected).to_vec();
        let Some(target) = self.target.filter(|_| self.mode_attempted && !self.verified) else { return list };
        if list[target].get("reported_mm").is_none() {
            return list;
        }
        let found = outputs(actual);
        if let Some(mm) = named_output(found, &json!(self.output)).and_then(|index| found[index].get("reported_mm")) {
            list[target]["reported_mm"] = mm.clone();
        }
        list
    }

    fn apply(&mut self) -> Result<(), Error> {
        if self.commands.snapshot()? != self.before {
            return Err(Error::with("Concurrent display edit; reload before applying", "external_change", Vec::new()));
        }
        if self.target.is_some() && self.requested != self.original {
            self.mode_attempted = true;
            self.commands.set_mode(&self.output, &self.requested)?;
        }
        if self.expected.values["vsync"] != self.before.values["vsync"] {
            self.vsync_attempted = true;
            self.commands.set_vsync(&self.expected.values["vsync"])?;
        }
        phase("apply_verification", (|| {
            let actual = self.commands.snapshot()?;
            let mut calibrated = self.expected.clone();
            calibrated.values.insert("outputs".into(), Value::Array(self.expected_outputs(&actual)));
            if actual != calibrated {
                return Err(Error::with("Driver did not apply the requested state exactly", "state_mismatch", differences(&calibrated, &actual)));
            }
            self.expected = calibrated;
            self.verified = true;
            Ok(())
        })())
    }

    fn verify(&self) -> Result<(), Error> {
        let actual = self.commands.snapshot()?;
        if actual != self.expected {
            return Err(Error::with("Display state changed; refusing Keep", "state_mismatch", differences(&self.expected, &actual)));
        }
        Ok(())
    }

    fn revert(&self) -> Result<(), Error> {
        let current = self.commands.snapshot()?;
        let (mut errors, mut evidence): (Vec<String>, Vec<Value>) = (Vec::new(), Vec::new());
        fn note(errors: &mut Vec<String>, evidence: &mut Vec<Value>, mut error: Error) {
            errors.push(error.message.clone());
            error.phase("recovery");
            for event in error.diagnostics {
                if evidence.len() < 3 {
                    evidence.push(event);
                }
            }
        }
        macro_rules! record {
            ($error:expr) => {
                note(&mut errors, &mut evidence, $error)
            };
        }
        if self.vsync_attempted && current.values["vsync"] != self.before.values["vsync"] {
            if current.values["vsync"] == self.expected.values["vsync"] {
                if let Err(error) = self.commands.set_vsync(&self.before.values["vsync"]) {
                    record!(error);
                }
            } else {
                record!(Error::with("NVIDIA setting changed elsewhere; left untouched", "external_change", differences(&self.before, &current)));
            }
        }
        if self.mode_attempted {
            let list = outputs(&current);
            let still_ours = named_output(list, &json!(self.output)).is_some_and(|index| list[index]["current"] == json!(self.original));
            if !still_ours {
                if current.values["layout"] == self.before.values["layout"] && list == self.expected_outputs(&current).as_slice() {
                    if let Err(error) = self.commands.set_mode(&self.output, &self.original) {
                        record!(error);
                    }
                } else {
                    record!(Error::with("Display disconnected or layout changed; no forced reconnect or overwrite", "external_change", differences(&self.before, &current)));
                }
            }
        }
        if errors.is_empty() {
            let restored = self.commands.snapshot()?;
            if restored != self.before {
                record!(Error::with("Original state not restored exactly; reload and inspect display settings", "state_mismatch", differences(&self.before, &restored)));
            }
        }
        if errors.is_empty() {
            return Ok(());
        }
        let mut error = Error::with(errors.join("; "), "operation_failed", differences(&self.before, &current));
        error.diagnostics = evidence;
        Err(error)
    }

    /// Save what was kept so `restore` can reapply it at the next login.
    fn remember(&self) -> Result<(), String> {
        let list = outputs(&self.expected);
        let mode = self.target.filter(|_| self.mode_attempted).and_then(|target| list[target]["modes"].as_array()?.iter().find(|m| m["id"] == json!(self.requested)));
        saved::remember(self.vsync_attempted.then(|| &self.expected.values["vsync"]), mode.map(|mode| (self.output.as_str(), mode)))
    }
}

fn guard(request: &Map<String, Value>) -> Result<(), Error> {
    let commands = Commands::default();
    let (mut kept, mut failure, mut expired): (bool, Option<Error>, Option<Error>) = (false, None, None);
    let mut txn = Transaction::new(&commands, request)?;
    let outcome = (|| -> Result<(), Error> {
        phase("apply", txn.apply())?;
        write_message(json!({"pending": true, "seconds": 15}));
        let deadline = Instant::now() + Duration::from_secs(15);
        commands.decision.set(Some(deadline));
        while Instant::now() < deadline && !STOPPED.load(Ordering::SeqCst) {
            let mut input = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
            let wait = deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(250)).as_millis() as libc::c_int;
            let count = unsafe { libc::poll(&mut input, 1, wait) };
            if count < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(Error::new("Cannot wait for display confirmation"));
            }
            if count > 0 {
                let mut data = [0u8; 64];
                let n = unsafe { libc::read(0, data.as_mut_ptr().cast(), data.len()) };
                // Only an exact "keep" keeps; anything else, including a closed pipe, reverts.
                if n == 5 && &data[..5] == b"keep\n" && Instant::now() < deadline {
                    phase("keep_verification", txn.verify())?;
                    kept = !STOPPED.load(Ordering::SeqCst) && Instant::now() < deadline;
                }
                break;
            }
            phase("periodic_verification", txn.verify())?;
        }
        Ok(())
    })();
    commands.decision.set(None);
    if let Err(error) = outcome {
        if error.reason == "deadline" {
            expired = Some(error);
        } else {
            failure = Some(error);
        }
    }
    if !kept {
        if let Err(mut recovery) = phase("recovery", txn.revert()) {
            if let Some(mut earlier) = failure.clone().or(expired) {
                for event in &recovery.diagnostics {
                    if earlier.diagnostics.len() < 3 {
                        earlier.diagnostics.push(event.clone());
                    }
                }
                if failure.is_some() {
                    let mut changes = earlier.changes.clone();
                    for change in &recovery.changes {
                        if changes.len() < 32 {
                            changes.push(change.clone());
                        }
                    }
                    let mut merged = Error::with(format!("{}; recovery failed: {}", earlier.message, recovery.message), "operation_failed", Vec::new());
                    merged.changes = changes;
                    merged.diagnostics = earlier.diagnostics;
                    return Err(merged);
                }
                recovery.diagnostics = earlier.diagnostics;
            }
            return Err(recovery);
        }
    }
    if let Some(failure) = failure {
        return Err(failure);
    }
    let stored = kept && txn.remember().map_err(|error| eprintln!("doroshell-display: {error}")).is_ok();
    write_message(json!({"done": true, "kept": kept, "saved": stored}));
    Ok(())
}

/// One confirmation at a time, held through a lock file in the private runtime directory.
fn runtime_lock() -> Result<std::fs::File, Error> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::os::unix::io::AsRawFd;
    let uid = unsafe { libc::getuid() };
    let directory = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| format!("/run/user/{uid}").into());
    let private = directory.symlink_metadata().is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0);
    if !private {
        return Err(Error::new("A private user runtime directory is required"));
    }
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(directory.join("doroshell-display.lock")).map_err(|_| Error::new("Cannot open private display lock"))?;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(Error::new("Another display confirmation is pending"));
    }
    Ok(file)
}

/// Reapply saved choices at login. Unguarded, so it only picks modes the output advertises now.
fn restore() -> i32 {
    let saved = saved::load();
    let mut code = 0;
    let mut note = |problem: String| {
        eprintln!("doroshell-display: {problem}");
        code = 1;
    };
    let scale = saved::scale();
    // Variables an earlier release wrote are brought up to date for the next login.
    if let Err(error) = saved::write_environment(scale) {
        note(error);
    }
    if scale != 100 {
        if let Err(error) = saved::set_xft_dpi(96 * scale / 100) {
            note(error);
        }
    }
    // Title bars drawn by an earlier release or at another scale are brought to the saved one; a matching frame is left alone.
    for problem in [saved::redraw_frame(), saved::scale_title_font(scale)].into_iter().filter_map(Result::err) {
        note(problem);
    }
    if saved.get("vsync").is_none() && saved.get("rates").is_none() {
        return code;
    }
    let commands = Commands::default();
    let state = match commands.snapshot() {
        Ok(state) => state,
        Err(error) => {
            note(error.message);
            return code;
        }
    };
    if let Some(wanted) = saved.get("vsync").filter(|wanted| wanted.as_i64().is_some_and(|v| v == 0 || v == 1)) {
        if !state.values["vsync"].is_null() && &state.values["vsync"] != wanted {
            if let Err(error) = commands.set_vsync(wanted) {
                note(error.message);
            }
        }
    }
    let allowed = options(&state);
    for (name, wanted) in saved.get("rates").and_then(Value::as_object).into_iter().flatten() {
        let Some(output) = allowed["outputs"].as_array().unwrap().iter().find(|output| output["name"] == json!(name)) else { continue };
        let mode = output["modes"].as_array().unwrap().iter().find(|m| ["width", "height", "hz"].iter().all(|key| m[*key] == wanted[*key]));
        if let Some(id) = mode.and_then(|m| m["id"].as_str()).filter(|id| json!(id) != output["current"]) {
            if let Err(error) = commands.set_mode(name, id) {
                note(error.message);
            }
        }
    }
    code
}

fn start(args: &[String]) -> Result<i32, Error> {
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["query"] => {
            let mut answer = options(&Commands::default().snapshot()?);
            answer["scale"] = json!(saved::scale());
            answer["scales"] = json!(saved::SCALES);
            write_message(answer);
        }
        ["restore"] => return Ok(restore()),
        ["restore-dpi"] => match saved::explicit_scale(&saved::load()) {
            Some(percent) => saved::set_xft_dpi(96 * percent / 100).map_err(Error::new)?,
            // Unset or invalid: the user's own Xft.dpi resource stays as it is. Without one, 96 dpi
            // (100%) is set, so winit windows do not guess a scale from the monitor's physical size.
            None => {
                saved::default_xft_dpi(96).map_err(Error::new)?;
            }
        },
        ["scale", percent] => {
            let percent = percent.parse().map_err(|_| Error::new("Expected a scale percentage"))?;
            saved::set_scale(percent).map_err(Error::new)?;
            write_message(json!({"done": true, "scale": percent}));
        }
        ["apply", request] => {
            let _lock = runtime_lock()?;
            let handler = cancel as extern "C" fn(libc::c_int) as libc::sighandler_t;
            unsafe {
                libc::signal(libc::SIGTERM, handler);
                libc::signal(libc::SIGINT, handler);
            }
            let request: Value = serde_json::from_str(request).map_err(|_| Error::new("Invalid display request"))?;
            guard(request.as_object().ok_or_else(|| Error::new("Invalid display request"))?)?;
        }
        _ => return Err(Error::new("Expected query, apply JSON, scale PERCENT, restore or restore-dpi")),
    }
    Ok(0)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(match start(&args) {
        Ok(code) => code,
        Err(mut error) => {
            error.phase("preflight");
            write_message(json!({"error": error.message, "differences": error.changes, "diagnostics": error.diagnostics}));
            1
        }
    })
}
