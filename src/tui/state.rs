//! What the dashboard remembers between frames and what each key does. No drawing in here.

mod providers;

use super::data::{self, Check, ModelRow, Req, Session, Snapshot, WINDOWS};
use mmate::config::{Config, default_config_path};
use mmate::harness::State;
use mmate::mode::{self, Mode};
pub use providers::{Confirm, ConfirmIntent, Field, Form, Id, Intent, PRESETS, Popup};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::widgets::TableState;
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Live,
    Sessions,
    Models,
    Providers,
    Log,
    Setup,
    Health,
}

impl Tab {
    pub const ALL: [Tab; 7] = [
        Tab::Live,
        Tab::Sessions,
        Tab::Models,
        Tab::Providers,
        Tab::Log,
        Tab::Setup,
        Tab::Health,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Live => "Live",
            Tab::Sessions => "Sessions",
            Tab::Models => "Models",
            Tab::Providers => "Providers",
            Tab::Log => "Log",
            Tab::Setup => "Setup",
            Tab::Health => "Health",
        }
    }

    fn at(self, delta: isize) -> Tab {
        let i = Tab::ALL.iter().position(|t| *t == self).unwrap_or(0) as isize;
        Tab::ALL[(i + delta).rem_euclid(Tab::ALL.len() as isize) as usize]
    }
}

/// How many typed characters at once make a paste: no one types this many between two looks at the
/// keyboard, and no key or URL is shorter.
const PASTE_RUN: usize = 12;

/// What a worker thread sends back.
pub enum Msg {
    Snapshot(Box<Snapshot>),
    Checked(Vec<Value>),
    Refreshed(Result<String, String>),
    Doctored(Result<Vec<Check>, String>),
    /// What each connection's own check found.
    Setup(Vec<(&'static str, Vec<Check>)>),
    /// What an install, an uninstall or a settings change printed, last line.
    Changed(Result<String, String>),
}

/// What the Setup tab connects mmate to: `mmate install <target>`, and what it does.
pub const CONNECTIONS: [(&str, &str, &str); 6] = [
    (
        "desktop",
        "Claude Desktop",
        "Replaces Claude Code's binary in Claude Desktop with a shim that sends it to your models.",
    ),
    (
        "plugin",
        "Claude Code plugin",
        "Adds the mmate plugin to Claude Code: its band, its /mmate commands and its hooks.",
    ),
    (
        "vscode",
        "VS Code extension",
        "Your models in VS Code's chat, inline completions and next edit suggestions, in the editor and the Agents window.",
    ),
    (
        "claude-vscode",
        "Claude Code extension",
        "Replaces the Claude Code that Anthropic's VS Code extension runs with a shim that sends it to your models.",
    ),
    (
        "shims",
        "Shims on the PATH",
        "Makes claude, codex, copilot and agy in any terminal go through mmate.",
    ),
    (
        "antigravity",
        "Antigravity subagent",
        "Lets Claude Code, Codex and Copilot CLI hand a task to Antigravity CLI (agy). Off until the config says \"antigravitySubagent\": true.",
    ),
];

/// What the last one-token request to a model said.
#[derive(Clone, Debug)]
pub struct Probe {
    pub ok: bool,
    pub ms: u64,
    pub error: Option<String>,
}

impl Probe {
    /// Reachable, but the provider answered with a rate limit or an empty quota.
    pub fn throttled(&self) -> bool {
        self.ok && self.error.is_some()
    }
}

pub struct Toast {
    pub text: String,
    pub error: bool,
    at: Instant,
}

pub struct App {
    pub snap: Snapshot,
    pub tab: Tab,
    pub window: usize,
    pub help: bool,
    pub quit: bool,
    pub sel_session: Option<String>,
    pub sel_model: Option<String>,
    /// The key of the Providers row the cursor is on.
    pub sel_provider: Option<String>,
    /// The form, list or question over the dashboard; it takes every key while it is open.
    pub popup: Option<Popup>,
    /// What each connection's check found, once the Setup tab has asked.
    pub setup: BTreeMap<&'static str, Vec<Check>>,
    pub sel_setup: usize,
    /// The request the log's cursor is on; `None` follows the newest.
    pub sel_log: Option<(u64, u64)>,
    pub log_errors: bool,
    pub log_detail: bool,
    pub filter: String,
    pub filtering: bool,
    pub probes: BTreeMap<String, Probe>,
    pub busy: BTreeSet<&'static str>,
    pub toast: Option<Toast>,
    /// What a change left undone, such as a keychain entry that would not go.
    pub warning: Option<String>,
    pub started: Instant,
    /// Where each table's window of rows starts, so the view does not jump as the cursor moves.
    pub ts_sessions: RefCell<TableState>,
    pub ts_models: RefCell<TableState>,
    pub ts_providers: RefCell<TableState>,
    pub ts_log: RefCell<TableState>,
    tx: Sender<Msg>,
    config_path: std::path::PathBuf,
    credentials_path: std::path::PathBuf,
    /// When the dashboard last wrote the config or a key: a snapshot built before that is out of date.
    wrote_at: u64,
    /// A refresh was asked for while one was running: it goes again when that one is done.
    refresh_pending: bool,
    /// Whether work that needs a program of its own (a check, a reload of the lists) starts it.
    spawn: bool,
}

/// The key of the item `delta` places from the one named, kept inside the list.
fn step<T, K: Clone + PartialEq>(
    items: &[T],
    key: impl Fn(&T) -> K,
    current: &Option<K>,
    delta: isize,
) -> Option<K> {
    if items.is_empty() {
        return None;
    }
    let at = current
        .as_ref()
        .and_then(|c| items.iter().position(|i| &key(i) == c))
        .unwrap_or(0);
    let to = (at as isize)
        .saturating_add(delta)
        .clamp(0, items.len() as isize - 1);
    items.get(to as usize).map(key)
}

impl App {
    pub fn new(snap: Snapshot, tx: Sender<Msg>) -> App {
        let window = WINDOWS
            .iter()
            .position(|w| *w == snap.window_min)
            .unwrap_or(2);
        App {
            snap,
            tab: Tab::Live,
            window,
            help: false,
            quit: false,
            sel_session: None,
            sel_model: None,
            sel_provider: None,
            popup: None,
            setup: BTreeMap::new(),
            sel_setup: 0,
            sel_log: None,
            log_errors: false,
            log_detail: false,
            filter: String::new(),
            filtering: false,
            probes: BTreeMap::new(),
            busy: BTreeSet::new(),
            toast: None,
            warning: None,
            started: Instant::now(),
            ts_sessions: RefCell::default(),
            ts_models: RefCell::default(),
            ts_providers: RefCell::default(),
            ts_log: RefCell::default(),
            tx,
            config_path: default_config_path(),
            credentials_path: mmate::auth::path(),
            wrote_at: 0,
            refresh_pending: false,
            spawn: true,
        }
    }

    /// Reads and writes the config and the credentials in `dir`, and starts no program: for a test or a
    /// screenshot, which must not touch the user's own files.
    #[cfg(test)]
    pub fn in_folder(mut self, dir: &Path) -> App {
        self.config_path = dir.join("config.jsonc");
        self.credentials_path = dir.join("state").join("credentials.json");
        // These tests link the real keychain, also where `.cargo/config.toml` is not read.
        mmate::auth::set_keychain_at(&self.credentials_path, false).expect("keychain off");
        self.spawn = false;
        self
    }

    pub fn window_min(&self) -> u64 {
        WINDOWS[self.window]
    }

    pub fn say(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            error,
            at: Instant::now(),
        });
    }

    pub fn toast(&self) -> Option<&Toast> {
        self.toast
            .as_ref()
            .filter(|t| t.at.elapsed() < Duration::from_secs(6))
    }

    /// The session the cursor is on, else the latest.
    pub fn session(&self) -> Option<&Session> {
        let sessions = &self.snap.sessions;
        self.sel_session
            .as_ref()
            .and_then(|k| sessions.iter().find(|s| &s.key == k))
            .or_else(|| sessions.first())
    }

    /// The models the filter lets through.
    pub fn models(&self) -> Vec<&ModelRow> {
        let words: Vec<String> = self
            .filter
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        self.snap
            .models
            .iter()
            .filter(|m| {
                let hay = format!(
                    "{} {} {} {} {}",
                    m.handle, m.name, m.provider, m.id, m.source
                )
                .to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect()
    }

    pub fn model(&self) -> Option<&ModelRow> {
        let models = self.models();
        self.sel_model
            .as_ref()
            .and_then(|h| models.iter().copied().find(|m| &m.handle == h))
            .or_else(|| models.first().copied())
    }

    /// The requests the log lists, newest first.
    pub fn log(&self) -> Vec<&Req> {
        self.snap
            .reqs
            .iter()
            .rev()
            .filter(|r| !self.log_errors || !r.ok)
            .collect()
    }

    pub fn logged(&self) -> Option<&Req> {
        let log = self.log();
        self.sel_log
            .and_then(|k| log.iter().copied().find(|r| (r.at, r.id) == k))
            .or_else(|| log.first().copied())
    }

    pub fn msg(&mut self, msg: Msg) {
        match msg {
            // One the loader began before a write would show the old config for a second, or mix it
            // with the new files.
            Msg::Snapshot(s) => {
                if s.at >= self.wrote_at {
                    self.snap = *s;
                }
            }
            Msg::Checked(results) => {
                self.busy.remove("check");
                let (mut ok, mut throttled, mut failed) = (0, 0, 0);
                for r in results {
                    let handle = r["handle"].as_str().unwrap_or_default().to_string();
                    let probe = Probe {
                        ok: r["ok"] == true,
                        ms: r["ms"].as_u64().unwrap_or(0),
                        error: r["error"].as_str().map(str::to_string),
                    };
                    if probe.throttled() {
                        throttled += 1;
                    } else if probe.ok {
                        ok += 1;
                    } else {
                        failed += 1;
                    }
                    self.probes.insert(handle, probe);
                }
                if failed == 0 && throttled == 0 {
                    self.say(format!("{ok} answered"), false);
                } else if failed == 0 {
                    self.say(format!("{ok} answered, {throttled} throttled"), false);
                } else {
                    self.say(
                        format!("{failed} did not answer: see the model's details"),
                        true,
                    );
                }
            }
            Msg::Refreshed(r) => {
                self.busy.remove("refresh");
                // The lists it found are in the config now.
                self.reload();
                if std::mem::take(&mut self.refresh_pending) {
                    self.refresh();
                }
                match r {
                    Ok(text) => self.say(text, false),
                    Err(e) => self.say(e, true),
                }
            }
            Msg::Setup(found) => {
                self.busy.remove("setup");
                self.setup = found.into_iter().collect();
            }
            Msg::Changed(r) => {
                self.busy.remove("change");
                match r {
                    Ok(text) => self.say(text, false),
                    Err(e) => self.say(e, true),
                }
                self.setup.clear();
                self.load_setup();
            }
            Msg::Doctored(r) => {
                self.busy.remove("doctor");
                match r {
                    Ok(checks) => {
                        let failed = checks.iter().filter(|c| c.state == State::Fail).count();
                        self.snap.checks = checks;
                        self.snap.checked_at = Some(mmate::router::now_ms());
                        if failed == 0 {
                            self.say("everything checks out", false);
                        } else {
                            self.say(format!("{failed} to fix"), true);
                        }
                    }
                    Err(e) => self.say(e, true),
                }
            }
        }
    }

    /// Keys that arrived together. A long run of typed characters with no form open is text pasted into a
    /// terminal that cannot mark a paste (a Windows console): read as keys it would open forms and answer
    /// their questions, so it is dropped, and the way to paste is said.
    pub fn keys(&mut self, keys: Vec<KeyEvent>) {
        let typed = keys
            .iter()
            .filter(|k| matches!(k.code, KeyCode::Char(_)))
            .count();
        if typed >= PASTE_RUN && self.popup.is_none() && !self.filtering {
            self.say(
                "paste ignored: open a form first (a or s), then paste",
                true,
            );
            return;
        }
        for key in keys {
            self.key(key);
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        // The spinner covers a warning, so only a key pressed without one has seen it.
        if self.busy.is_empty() {
            self.warning = None;
        }
        if self.popup.is_some() {
            return self.popup_key(key);
        }
        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.filtering = false;
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                }
                KeyCode::Char(c) if !ctrl => self.filter.push(c),
                _ => {}
            }
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        if self.log_detail {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q')) {
                self.log_detail = false;
            }
            return;
        }
        let page = 10;
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc if self.tab == Tab::Models && !self.filter.is_empty() => {
                self.filter.clear();
            }
            KeyCode::Esc => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Char(c @ '1'..='7') => self.tab = Tab::ALL[c as usize - '1' as usize],
            KeyCode::Tab | KeyCode::Right => self.tab = self.tab.at(1),
            KeyCode::BackTab | KeyCode::Left => self.tab = self.tab.at(-1),
            KeyCode::Char('w') => {
                self.window = (self.window + 1) % WINDOWS.len();
                self.say(
                    format!("counting the last {}", data::window_name(self.window_min())),
                    false,
                );
            }
            KeyCode::Down | KeyCode::Char('j') => self.go(1),
            KeyCode::Up | KeyCode::Char('k') => self.go(-1),
            KeyCode::PageDown => self.go(page),
            KeyCode::PageUp => self.go(-page),
            KeyCode::Home | KeyCode::Char('g') => self.go(isize::MIN / 2),
            KeyCode::End | KeyCode::Char('G') => self.go(isize::MAX / 2),
            code => match self.tab {
                Tab::Live => self.live_key(code),
                Tab::Sessions => self.sessions_key(code),
                Tab::Models => self.models_key(code),
                Tab::Providers => self.providers_key(code),
                Tab::Log => self.log_key(code),
                Tab::Setup => self.setup_key(code),
                Tab::Health => self.health_key(code),
            },
        }
        if self.tab == Tab::Setup && self.setup.is_empty() {
            self.load_setup();
        }
    }

    /// Moves the cursor of the tab.
    fn go(&mut self, delta: isize) {
        match self.tab {
            Tab::Sessions => {
                self.sel_session = step(
                    &self.snap.sessions,
                    |s| s.key.clone(),
                    &self.session().map(|s| s.key.clone()),
                    delta,
                );
            }
            Tab::Models => {
                let models = self.models();
                let next = step(
                    &models,
                    |m| m.handle.clone(),
                    &self.model().map(|m| m.handle.clone()),
                    delta,
                );
                self.sel_model = next;
            }
            Tab::Providers => {
                self.sel_provider = step(
                    &self.snap.providers,
                    |r| r.key.clone(),
                    &self.provider().map(|r| r.key.clone()),
                    delta,
                );
            }
            Tab::Log => {
                let log = self.log();
                let at = self.logged().map(|r| (r.at, r.id));
                let next = step(&log, |r| (r.at, r.id), &at, delta);
                // Back on the newest request, the log follows new ones again.
                self.sel_log = next.filter(|k| Some(*k) != log.first().map(|r| (r.at, r.id)));
            }
            Tab::Setup => {
                self.sel_setup = (self.sel_setup as isize)
                    .saturating_add(delta)
                    .clamp(0, CONNECTIONS.len() as isize - 1)
                    as usize;
            }
            _ => {}
        }
    }

    fn live_key(&mut self, code: KeyCode) {
        if let KeyCode::Char('m') = code {
            let next = match self.snap.routes.first().map(|r| r.1) {
                Some(Mode::On) => Mode::Native,
                Some(Mode::Native) => Mode::Off,
                _ => Mode::On,
            };
            match mode::set(Some(next), None, None) {
                Ok(()) => self.say(
                    format!(
                        "route {} for every harness that has not chosen its own",
                        next.name()
                    ),
                    false,
                ),
                Err(e) => self.say(e, true),
            }
            for r in &mut self.snap.routes {
                r.1 = mode::effective(r.0, None);
            }
        }
    }

    fn sessions_key(&mut self, code: KeyCode) {
        let chosen = match code {
            KeyCode::Char('o') => Some(Some(Mode::On)),
            KeyCode::Char('n') => Some(Some(Mode::Native)),
            KeyCode::Char('x') => Some(Some(Mode::Off)),
            KeyCode::Char('c') => Some(None),
            _ => None,
        };
        let Some(chosen) = chosen else { return };
        let Some(session) = self.session() else {
            return;
        };
        let Some(id) = session.id.clone() else {
            self.say(
                "this harness names no session, so its route is set for the whole harness: Live, m",
                true,
            );
            return;
        };
        let line = match chosen {
            Some(m) => format!("session {} goes {}", short(&id), m.name()),
            None => format!("session {} follows its harness again", short(&id)),
        };
        match mode::set(chosen, None, Some(&id)) {
            Ok(()) => self.say(line, false),
            Err(e) => self.say(e, true),
        }
        // The next snapshot reads it; show it at once.
        let harness = data::route_harness(self.session().map_or("", |s| s.harness.as_str()));
        if let Some(s) = self
            .snap
            .sessions
            .iter_mut()
            .find(|s| s.id.as_deref() == Some(&id))
        {
            s.mode = mode::effective(harness, Some(&id));
            s.overridden = s.mode != mode::effective(harness, None);
        }
    }

    fn models_key(&mut self, code: KeyCode) {
        let Some(model) = self.model().map(|m| m.handle.clone()) else {
            if code == KeyCode::Char('/') {
                self.filtering = true;
            }
            return;
        };
        match code {
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Char('d') | KeyCode::Enter => {
                self.set_config(
                    &["defaultModel"],
                    &model,
                    &format!("{model} is the default model"),
                );
            }
            KeyCode::Char(c @ ('H' | 'S' | 'O' | 'F')) => {
                let slot = match c {
                    'H' => "haiku",
                    'S' => "sonnet",
                    'O' => "opus",
                    _ => "fable",
                };
                self.set_config(
                    &["harnesses", "claude", "models", slot],
                    &model,
                    &format!("Claude Code's {slot} goes to {model}"),
                );
            }
            KeyCode::Char('c') => self.check(vec![model]),
            KeyCode::Char('C') => self.check(vec![]),
            KeyCode::Char('r') => self.refresh(),
            _ => {}
        }
    }

    fn log_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('e') => {
                self.log_errors = !self.log_errors;
                self.sel_log = None;
            }
            KeyCode::Enter if self.logged().is_some() => self.log_detail = true,
            _ => {}
        }
    }

    fn setup_key(&mut self, code: KeyCode) {
        let target = CONNECTIONS[self.sel_setup].0;
        let args: Vec<&str> = match code {
            KeyCode::Char('i') | KeyCode::Enter => vec!["install", target],
            KeyCode::Char('u') => vec!["uninstall", target],
            KeyCode::Char('a') if target == "vscode" => vec!["vscode", "settings", "--apply"],
            KeyCode::Char('r') => {
                self.setup.clear();
                return self.load_setup();
            }
            _ => return,
        };
        if !self.busy.insert("change") || !self.spawn {
            return;
        }
        let args: Vec<String> = args.into_iter().map(str::to_string).collect();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Changed(run_self_text(&args)));
        });
    }

    /// Asks each connection's own check, which reads files and the PATH and takes a moment.
    fn load_setup(&mut self) {
        if !self.busy.insert("setup") {
            return;
        }
        let config = self.snap.config.clone().ok();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let found = CONNECTIONS
                .iter()
                .map(|(target, _, _)| {
                    // Its doctor leaves out whether it is routed, which `doctor` and `status` ask apart.
                    let routed = (*target == "claude-vscode")
                        .then(mmate::harness::claude::extension::checks);
                    let checks = routed
                        .into_iter()
                        .flatten()
                        .chain(
                            mmate::harness::named(target)
                                .map(|h| h.doctor(config.as_ref()))
                                .unwrap_or_default(),
                        )
                        .map(|c| Check {
                            state: c.state,
                            text: c.text,
                        })
                        .collect();
                    (*target, checks)
                })
                .collect();
            let _ = tx.send(Msg::Setup(found));
        });
    }

    fn health_key(&mut self, code: KeyCode) {
        if code == KeyCode::Char('r') && self.busy.insert("doctor") && self.spawn {
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Msg::Doctored(doctor()));
            });
        }
    }

    /// Writes one setting into the config file, which a running router picks up by itself.
    fn set_config(&mut self, path: &[&str], value: &str, done: &str) {
        match edit_config(&self.config_path, path, value) {
            Ok(()) => {
                self.say(format!("{done} (written to the config)"), false);
                self.wrote_at = mmate::router::now_ms();
                self.reload();
            }
            Err(e) => self.say(e, true),
        }
    }

    /// One-token requests: to these models, or to the ones the config points at when none is named.
    fn check(&mut self, handles: Vec<String>) {
        if !self.busy.insert("check") || !self.spawn {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let mut args = vec!["check", "--json"];
            args.extend(handles.iter().map(String::as_str));
            let results = match run_self(&args) {
                Ok(Value::Array(a)) => a,
                Ok(_) | Err(_) => vec![],
            };
            let _ = tx.send(Msg::Checked(results));
        });
    }

    fn refresh(&mut self) {
        if !self.busy.insert("refresh") {
            self.refresh_pending = true;
            return;
        }
        if !self.spawn {
            return;
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let done = run_self(&["refresh", "--json"]).map(|v| {
                let providers = v["providers"].as_array().map_or(0, Vec::len);
                let failed: Vec<&str> = v["providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| !p["error"].is_null())
                    .filter_map(|p| p["provider"].as_str())
                    .collect();
                if failed.is_empty() {
                    format!("model lists reloaded ({providers} providers)")
                } else {
                    format!("could not list the models of {}", failed.join(", "))
                }
            });
            let _ = tx.send(Msg::Refreshed(done));
        });
    }
}

pub fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

/// A config change that was tried and is not yet in place: the new text sits beside the file, and
/// went through `Config::load`. Dropping it unused takes the copy away, so a refused change leaves
/// nothing behind.
pub struct Staged {
    tmp: std::path::PathBuf,
    path: std::path::PathBuf,
    done: bool,
}

impl Staged {
    pub fn commit(mut self) -> Result<(), String> {
        std::fs::rename(&self.tmp, &self.path)
            .map_err(|e| format!("cannot write {}: {e}", self.path.display()))?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

/// Applies `change` to the text of the config file (comments kept; `{}` when there is none yet) and tries
/// the result on a copy beside the file: a config that would not load, a model that does not exist
/// or a provider a model still names, is refused. `None` when the change leaves the text as it is.
pub fn stage_config(
    path: &Path,
    change: impl FnOnce(&str) -> Result<String, String>,
) -> Result<Option<Staged>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let new = change(&text)?;
    if new == text {
        return Ok(None);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot write {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("jsonc.tmp");
    std::fs::write(&tmp, &new).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    let staged = Staged {
        tmp,
        path: path.to_path_buf(),
        done: false,
    };
    Config::load(&staged.tmp)
        .map_err(|e| format!("not written, the config would not load: {e}"))?;
    Ok(Some(staged))
}

/// Sets one string in the config file, comments kept, unless the config would not load.
pub fn edit_config(path: &Path, keys: &[&str], value: &str) -> Result<(), String> {
    match stage_config(path, |text| mmate::config::set_string(text, keys, value))? {
        Some(staged) => staged.commit(),
        None => Ok(()),
    }
}

/// `mmate <args>` as a hidden child that, like the dashboard, never asks to unlock the keychain.
fn child<S: AsRef<std::ffi::OsStr>>(args: &[S]) -> Result<std::process::Command, String> {
    let exe = mmate::process::exe_path().map_err(|e| e.to_string())?;
    let mut command = mmate::process::hidden(std::process::Command::new(exe));
    command
        .args(args)
        .env(mmate::keychain::NEVER_PROMPT_ENV, "1")
        .stdin(std::process::Stdio::null());
    Ok(command)
}

/// Runs `mmate <args>` as a hidden child and reads the JSON it prints. A command that exits 1 because
/// something is wrong (`check`, `doctor`) still prints its JSON.
fn run_self(args: &[&str]) -> Result<Value, String> {
    let out = child(args)?.output().map_err(|e| e.to_string())?;
    serde_json::from_slice(&out.stdout).map_err(|_| {
        let err = String::from_utf8_lossy(&out.stderr);
        err.lines().next().map_or_else(
            || "no answer".to_string(),
            |l| l.trim_start_matches("mmate: ").to_string(),
        )
    })
}

/// Runs `mmate <args>` as a hidden child and returns the last line it printed, or why it failed.
fn run_self_text(args: &[String]) -> Result<String, String> {
    let out = child(args)?.output().map_err(|e| e.to_string())?;
    let last = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .lines()
            .map(|l| l.trim_start_matches("mmate: ").trim().to_string())
            .rfind(|l| !l.is_empty())
    };
    if out.status.success() {
        Ok(last(&out.stdout).unwrap_or_else(|| format!("mmate {} done", args.join(" "))))
    } else {
        Err(last(&out.stderr)
            .or_else(|| last(&out.stdout))
            .unwrap_or_else(|| format!("mmate {} failed", args.join(" "))))
    }
}

/// The checks of a full `mmate doctor`.
fn doctor() -> Result<Vec<Check>, String> {
    let v = run_self(&["doctor", "--json"])?;
    Ok(v["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| Check {
            state: match c["state"].as_str() {
                Some("ok") => State::Ok,
                Some("fail") => State::Fail,
                _ => State::Info,
            },
            text: c["text"].as_str().unwrap_or_default().to_string(),
        })
        .collect())
}

#[cfg(test)]
pub mod tests_support {
    use super::*;
    use crate::tui::data::{Inputs, build};
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    pub fn press(code: KeyCode) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: KeyModifiers::NONE,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    pub fn app(log: &str) -> App {
        let config = Config::parse(
            r#"{ "sources": { "codex": false, "opencode": false },
                "providers": { "p": { "api": "chat", "baseUrl": "http://x/v1" } },
                "models": { "a": { "provider": "p", "id": "vendor/a" }, "b": { "provider": "p", "id": "vendor/b" } } }"#,
        );
        let snap = build(Inputs {
            config,
            log,
            now: mmate::usage::parse_iso("2026-12-08T20:00:00.000Z").unwrap(),
            window_min: 60,
            router: None,
            no_key: &|_, _| None,
            files: Default::default(),
            checks: vec![],
            checked_at: None,
        });
        App::new(snap, std::sync::mpsc::channel().0).in_folder(&sandbox())
    }

    /// A folder of its own for each app, and the state folder (route files, caches) of the whole test run
    /// pointed at another: a key pressed in a test must never reach the files of whoever runs it.
    pub fn sandbox() -> std::path::PathBuf {
        use std::sync::OnceLock;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ROOT: OnceLock<std::path::PathBuf> = OnceLock::new();
        static N: AtomicUsize = AtomicUsize::new(0);
        let root = ROOT.get_or_init(|| {
            // What earlier runs left behind, which nothing else removes.
            for old in std::fs::read_dir(std::env::temp_dir())
                .into_iter()
                .flatten()
                .flatten()
            {
                let stale = old.metadata().and_then(|m| m.modified()).is_ok_and(|t| {
                    t.elapsed()
                        .is_ok_and(|age| age > std::time::Duration::from_secs(86_400))
                });
                if stale
                    && old
                        .file_name()
                        .to_string_lossy()
                        .starts_with("mmate-tui-test-")
                {
                    let _ = std::fs::remove_dir_all(old.path());
                }
            }
            let root = std::env::temp_dir().join(format!("mmate-tui-test-{}", std::process::id()));
            // A process id comes back, and an earlier run's `credentials.json` with it.
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("state")).unwrap();
            // Set before any test reads the folders: `mode::set` and the route files live there.
            unsafe {
                std::env::set_var("MMATE_STATE", root.join("state"));
                std::env::set_var("MMATE_CONFIG", root.join("config.jsonc"));
                // A config loaded in a test merges the Codex login: not the one of whoever runs it.
                std::env::set_var("CODEX_HOME", root.join("codex"));
                std::env::set_var("CLAUDE_CONFIG_DIR", root.join("claude"));
            }
            root
        });
        let dir = root.join(N.fetch_add(1, Ordering::Relaxed).to_string());
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::{app, press};
    use super::*;

    #[test]
    fn the_commands_the_dashboard_runs_never_ask_to_unlock_the_keychain() {
        let command = child(&["refresh", "--json"]).unwrap();
        assert!(
            command
                .get_envs()
                .any(|(k, v)| k == mmate::keychain::NEVER_PROMPT_ENV && v.is_some())
        );
    }

    #[test]
    fn digits_and_tab_move_between_tabs_and_q_leaves() {
        let mut a = app("");
        a.key(press(KeyCode::Char('3')));
        assert_eq!(a.tab, Tab::Models);
        a.key(press(KeyCode::Tab));
        assert_eq!(a.tab, Tab::Providers);
        a.key(press(KeyCode::BackTab));
        a.key(press(KeyCode::BackTab));
        assert_eq!(a.tab, Tab::Sessions);
        a.key(press(KeyCode::Left));
        a.key(press(KeyCode::Left));
        assert_eq!(a.tab, Tab::Health, "the tabs go round");
        a.key(press(KeyCode::Char('q')));
        assert!(a.quit);
    }

    #[test]
    fn the_filter_narrows_the_models_and_the_cursor_falls_back_to_the_first_that_is_left() {
        let mut a = app("");
        a.key(press(KeyCode::Char('3')));
        a.key(press(KeyCode::Down));
        assert_eq!(a.model().unwrap().handle, "b");
        a.key(press(KeyCode::Char('/')));
        assert!(a.filtering);
        // Typed into the filter, not taken as keys: `q` does not leave.
        for c in "vendor/a".chars() {
            a.key(press(KeyCode::Char(c)));
        }
        assert!(!a.quit);
        assert_eq!(a.models().len(), 1);
        assert_eq!(a.model().unwrap().handle, "a");
        a.key(press(KeyCode::Enter));
        assert!(!a.filtering && a.filter == "vendor/a");
        a.key(press(KeyCode::Esc));
        assert!(
            a.filter.is_empty(),
            "Esc clears the filter before it leaves"
        );
        assert_eq!(a.models().len(), 2);
        a.key(press(KeyCode::Esc));
        assert!(a.quit);
    }

    #[test]
    fn the_log_cursor_follows_the_newest_until_it_moves_and_errors_can_be_isolated() {
        let line = |at: &str, id: u32, status: u32| {
            format!(
                r#"{{"at":"2026-12-08T19:{at}.000Z","id":{id},"model":"m","target":"t","status":{status},"totalMs":1,"error":null}}"#
            )
        };
        let log = [
            line("50:00", 1, 200),
            line("51:00", 2, 500),
            line("52:00", 3, 200),
        ]
        .join("\n");
        let mut a = app(&log);
        a.key(press(KeyCode::Char('5')));
        assert_eq!(a.logged().unwrap().id, 3);
        a.key(press(KeyCode::Down));
        assert_eq!(a.logged().unwrap().id, 2);
        a.key(press(KeyCode::Char('e')));
        assert_eq!(a.log().len(), 1);
        assert_eq!(a.logged().unwrap().id, 2);
        a.key(press(KeyCode::Enter));
        assert!(a.log_detail);
        a.key(press(KeyCode::Esc));
        assert!(!a.log_detail && !a.quit);
    }

    #[test]
    fn a_config_that_would_not_load_is_not_written_and_a_good_one_keeps_its_comments() {
        let dir = std::env::temp_dir().join(format!("mmate-tui-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.jsonc");
        let text = r#"{
  // mine
  "sources": { "codex": false, "opencode": false },
  "providers": { "p": { "api": "chat", "baseUrl": "http://x/v1" } },
  "models": { "a": { "provider": "p", "id": "vendor/a" } }
}"#;
        std::fs::write(&path, text).unwrap();
        let e = edit_config(&path, &["defaultModel"], "nope").unwrap_err();
        assert!(e.contains("not written"), "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(!path.with_extension("jsonc.tmp").exists());
        edit_config(&path, &["defaultModel"], "a").unwrap();
        let new = std::fs::read_to_string(&path).unwrap();
        assert!(
            new.contains("// mine") && new.contains("\"defaultModel\""),
            "{new}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
