//! What the dashboard shows, read from the files the router and the commands already write: the audit
//! log, the config, the route files. No terminal in here, so every number is testable.

use mmate::auth::CredentialInfo;
use mmate::config::{Api, Config, default_audit_path, default_config_path};
use mmate::harness::{State, claude};
use mmate::mode::Mode;
use mmate::{router, usage};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::SystemTime;

/// The windows of requests the dashboard can count, in minutes (`w` cycles them).
pub const WINDOWS: [u64; 5] = [5, 15, 60, 360, 1440];

/// A request in the last part of the window is "live": its session is still going.
pub const LIVE_MS: u64 = 120_000;

/// How many requests the log tab and the sessions are built from at most.
const KEPT: usize = 4000;

pub fn window_name(minutes: u64) -> String {
    match minutes {
        m if m >= 60 && m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{m}m"),
    }
}

/// One line of the audit log.
#[derive(Clone, Debug)]
pub struct Req {
    pub at: u64,
    pub id: u64,
    pub session: Option<String>,
    pub harness: String,
    /// The model that answered: its handle, else the model the client asked for (Claude's own, when
    /// the target is Anthropic).
    pub model: String,
    pub asked: String,
    pub upstream: Option<String>,
    pub target: String,
    pub status: u64,
    pub ok: bool,
    pub total_ms: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub effort: Option<String>,
    pub error: Option<String>,
    pub raw: Value,
}

impl Req {
    /// `None` for a line that is not a request, and for the token estimates Claude Code asks for.
    pub fn parse(line: &str) -> Option<Req> {
        let v: Value = serde_json::from_str(line).ok()?;
        let at = v["at"].as_str().and_then(usage::parse_iso)?;
        if v["path"].as_str() == Some("/v1/messages/count_tokens") {
            return None;
        }
        let text = |k: &str| v[k].as_str().map(str::to_string);
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        let asked = text("model").unwrap_or_else(|| "?".into());
        let session = text("session");
        let harness = text("harness").unwrap_or_else(|| match v["path"].as_str() {
            Some("/v1/responses") => "codex".into(),
            // A chat program names its session too.
            Some("/v1/chat/completions") => "other".into(),
            // Lines written before the router recorded the harness: only Claude Code names a session.
            _ if session.is_some() => "claude".into(),
            _ => "other".into(),
        });
        let ok = usage::went_well(&v);
        let error = (!ok).then(|| {
            text("error").unwrap_or_else(|| format!("HTTP {}", v["status"].as_u64().unwrap_or(0)))
        });
        Some(Req {
            at,
            id: n("id"),
            session,
            harness,
            model: text("handle").unwrap_or_else(|| asked.clone()),
            asked,
            upstream: text("upstreamModel"),
            target: text("target").unwrap_or_else(|| "?".into()),
            status: n("status"),
            ok,
            total_ms: n("totalMs"),
            input: n("inputTokens"),
            output: n("outputTokens"),
            cache_read: n("cacheReadTokens"),
            effort: text("upstreamEffort").or_else(|| text("effort")),
            error,
            raw: v,
        })
    }
}

/// How one session used one model.
#[derive(Clone, Debug, Default)]
pub struct ModelUse {
    pub model: String,
    pub target: String,
    pub requests: u64,
    pub tokens: u64,
}

/// What one conversation did: one Claude Code or Codex session, or all the requests of a harness that
/// names none.
#[derive(Clone, Debug)]
pub struct Session {
    pub key: String,
    pub id: Option<String>,
    pub harness: String,
    pub first: u64,
    pub last: u64,
    pub requests: u64,
    pub failed: u64,
    pub input: u64,
    pub output: u64,
    pub models: Vec<ModelUse>,
    /// The latest request: where the session's model goes now.
    pub latest: Req,
    pub mode: Mode,
    /// The mode is the session's own choice, not its harness's.
    pub overridden: bool,
}

impl Session {
    pub fn live(&self, now: u64) -> bool {
        now.saturating_sub(self.last) < LIVE_MS
    }
}

/// One model of the config, with what the window says about it.
#[derive(Clone, Debug)]
pub struct ModelRow {
    pub handle: String,
    pub name: String,
    pub provider: String,
    pub id: String,
    pub context: Option<u64>,
    /// `yours`, `provider` (found by a provider's model list), `opencode` or `codex`.
    pub source: &'static str,
    /// Why its provider has no key, when it has none.
    pub no_key: Option<String>,
    pub is_default: bool,
    /// The Claude Code aliases (`haiku`, `sonnet`, `opus`, `fable`) and ids that go to it.
    pub slots: Vec<String>,
    pub requests: u64,
    pub failed: u64,
    pub tokens: u64,
}

/// What one model did in the window, whichever model name the clients asked for.
#[derive(Clone, Debug, Default)]
pub struct ModelStat {
    pub model: String,
    pub target: String,
    pub requests: u64,
    pub failed: u64,
    pub p50_ms: u64,
    pub tokens_per_sec: Option<f64>,
    pub input: u64,
    pub cache_read: u64,
    pub last: u64,
    pub last_ok: bool,
}

/// A model's counts, and the times and speeds its median is taken from.
type Tally = (ModelStat, Vec<u64>, Vec<f64>);

fn stats(reqs: &[Req]) -> Vec<ModelStat> {
    let mut by: BTreeMap<(&str, &str), Tally> = BTreeMap::new();
    for r in reqs {
        let (m, times, speeds) = by.entry((&r.target, &r.model)).or_default();
        m.requests += 1;
        m.failed += u64::from(!r.ok);
        m.input += r.input;
        m.cache_read += r.cache_read;
        times.push(r.total_ms);
        speeds.extend(r.raw["tokensPerSec"].as_f64());
        if r.at >= m.last {
            (m.last, m.last_ok) = (r.at, r.ok);
        }
    }
    let mut out: Vec<ModelStat> = by
        .into_iter()
        .map(|((target, model), (mut m, times, mut speeds))| {
            speeds.sort_by(f64::total_cmp);
            m.p50_ms = p50(times);
            m.tokens_per_sec = speeds.get(speeds.len() / 2).copied();
            (m.model, m.target) = (model.to_string(), target.to_string());
            m
        })
        .collect();
    out.sort_by_key(|m| std::cmp::Reverse(m.last));
    out
}

#[derive(Clone, Debug, Default)]
pub struct Totals {
    pub requests: u64,
    pub failed: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    /// Requests mmate sent to other providers than Claude.
    pub other: u64,
    pub saved_usd: f64,
    pub p50_ms: u64,
}

#[derive(Clone, Debug)]
pub struct Check {
    pub state: State,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub at: u64,
    pub window_min: u64,
    pub config: Result<Config, String>,
    /// The router's address and pid, when it answers.
    pub router: Option<(String, u32)>,
    /// What a harness gets by default.
    pub routes: Vec<(&'static str, Mode)>,
    pub reqs: Vec<Req>,
    /// Per model that answered in the window, the latest first.
    pub stats: Vec<ModelStat>,
    pub totals: Totals,
    /// Requests and failures per slice of the window, oldest first.
    pub buckets: Vec<(u64, u64)>,
    pub sessions: Vec<Session>,
    pub models: Vec<ModelRow>,
    pub providers: Vec<ProviderRow>,
    /// Why the stored credentials could not be read, when they could not.
    pub credentials_error: Option<String>,
    pub checks: Vec<Check>,
    pub checked_at: Option<u64>,
}

impl Snapshot {
    pub fn problems(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.state == State::Fail)
            .count()
    }
}

pub const BUCKETS: usize = 60;

fn p50(mut v: Vec<u64>) -> u64 {
    v.sort_unstable();
    v.get(v.len() / 2).copied().unwrap_or(0)
}

/// Everything the dashboard shows, from the pieces read off disk. `log` holds the audit lines of the
/// window.
pub struct Inputs<'a> {
    pub config: Result<Config, String>,
    pub log: &'a str,
    pub now: u64,
    pub window_min: u64,
    pub router: Option<(String, u32)>,
    pub no_key: &'a dyn Fn(&Config, &str) -> Option<String>,
    pub files: Files,
    pub checks: Vec<Check>,
    pub checked_at: Option<u64>,
}

pub fn build(i: Inputs) -> Snapshot {
    let window = i.window_min * 60_000;
    let start = i.now.saturating_sub(window);
    let mut reqs: Vec<Req> = i
        .log
        .lines()
        .filter_map(Req::parse)
        .filter(|r| r.at >= start)
        .collect();
    reqs.sort_by_key(|r| (r.at, r.id));
    if reqs.len() > KEPT {
        reqs.drain(..reqs.len() - KEPT);
    }

    // The price of what Claude would have charged is `status`'s, so the two agree.
    let mut rows = usage::rows(i.log, i.now, window, None);
    let cfg = i.config.as_ref().ok();
    let delegates: Value = cfg
        .map(|cfg| {
            claude::settings::DELEGATE_IDS
                .iter()
                .map(|(alias, _)| {
                    (
                        alias.to_string(),
                        claude::route::explain(cfg, alias, None, None),
                    )
                })
                .collect::<serde_json::Map<_, _>>()
                .into()
        })
        .unwrap_or_default();
    usage::mark_replaced(&mut rows, &delegates, &claude::settings::DELEGATE_IDS);

    let mut totals = Totals {
        requests: reqs.len() as u64,
        saved_usd: usage::saved(&rows),
        p50_ms: p50(reqs.iter().map(|r| r.total_ms).collect()),
        ..Default::default()
    };
    let mut buckets = vec![(0, 0); BUCKETS];
    for r in &reqs {
        totals.failed += u64::from(!r.ok);
        totals.input += r.input;
        totals.output += r.output;
        totals.cache_read += r.cache_read;
        totals.other += u64::from(r.target != "anthropic");
        let slot = ((r.at - start) as u128 * BUCKETS as u128 / window.max(1) as u128) as usize;
        let b = &mut buckets[slot.min(BUCKETS - 1)];
        b.0 += 1;
        b.1 += u64::from(!r.ok);
    }

    let routes: Vec<(&'static str, Mode)> = ["claude", "codex", "copilot", "agy"]
        .into_iter()
        .map(|h| (h, mmate::mode::effective(h, None)))
        .collect();
    let sessions = sessions(&reqs);
    let models = i
        .config
        .as_ref()
        .map(|cfg| models(cfg, &reqs, i.no_key))
        .unwrap_or_default();
    let providers = i
        .config
        .as_ref()
        .map(|cfg| providers(cfg, &i.files, i.no_key))
        .unwrap_or_default();
    Snapshot {
        at: i.now,
        window_min: i.window_min,
        config: i.config,
        router: i.router,
        routes,
        stats: stats(&reqs),
        reqs,
        totals,
        buckets,
        sessions,
        models,
        providers,
        credentials_error: i.files.credentials_error,
        checks: i.checks,
        checked_at: i.checked_at,
    }
}

/// The conversations in `reqs` (oldest first), the latest one first.
fn sessions(reqs: &[Req]) -> Vec<Session> {
    let mut by: BTreeMap<String, Session> = BTreeMap::new();
    for r in reqs {
        // A harness that names no session is one row, so its requests are not lost.
        let key = r
            .session
            .clone()
            .unwrap_or_else(|| format!("({})", r.harness));
        let s = by.entry(key.clone()).or_insert_with(|| Session {
            key,
            id: r.session.clone(),
            harness: r.harness.clone(),
            first: r.at,
            last: r.at,
            requests: 0,
            failed: 0,
            input: 0,
            output: 0,
            models: vec![],
            latest: r.clone(),
            mode: Mode::On,
            overridden: false,
        });
        s.last = r.at;
        s.requests += 1;
        s.failed += u64::from(!r.ok);
        s.input += r.input;
        s.output += r.output;
        s.latest = r.clone();
        let tokens = r.input + r.output;
        match s
            .models
            .iter_mut()
            .find(|m| m.model == r.model && m.target == r.target)
        {
            Some(m) => {
                m.requests += 1;
                m.tokens += tokens;
            }
            None => s.models.push(ModelUse {
                model: r.model.clone(),
                target: r.target.clone(),
                requests: 1,
                tokens,
            }),
        }
    }
    let mut out: Vec<Session> = by.into_values().collect();
    for s in &mut out {
        // Which harness's route files apply: those that have one, else Claude Code's.
        let harness = if matches!(s.harness.as_str(), "codex" | "copilot" | "agy") {
            s.harness.as_str()
        } else {
            "claude"
        };
        s.mode = mmate::mode::effective(harness, s.id.as_deref());
        s.overridden = s.mode != mmate::mode::effective(harness, None);
        s.models.sort_by_key(|m| std::cmp::Reverse(m.requests));
    }
    out.sort_by_key(|s| std::cmp::Reverse(s.last));
    out
}

pub fn models(
    cfg: &Config,
    reqs: &[Req],
    no_key: &dyn Fn(&Config, &str) -> Option<String>,
) -> Vec<ModelRow> {
    let default = cfg.default_for(None);
    let mut keys: BTreeMap<&str, Option<String>> = BTreeMap::new();
    let mut out: Vec<ModelRow> = cfg
        .models
        .iter()
        .map(|(handle, m)| {
            let used = || reqs.iter().filter(|r| &r.model == handle);
            ModelRow {
                handle: handle.clone(),
                name: m.display_name().to_string(),
                provider: m.provider.clone(),
                id: m.id.clone(),
                context: m.context,
                source: source_of(handle),
                no_key: keys
                    .entry(m.provider.as_str())
                    .or_insert_with(|| no_key(cfg, &m.provider))
                    .clone(),
                is_default: default == Some(handle.as_str()),
                slots: cfg
                    .harnesses
                    .claude
                    .models
                    .iter()
                    .filter(|(_, to)| *to == handle)
                    .map(|(from, _)| from.clone())
                    .collect(),
                requests: used().count() as u64,
                failed: used().filter(|r| !r.ok).count() as u64,
                tokens: used().map(|r| r.input + r.output).sum(),
            }
        })
        .collect();
    // Yours first, then what providers list, then the sources'.
    let rank = |s: &str| {
        ["yours", "provider", "opencode", "codex"]
            .iter()
            .position(|x| *x == s)
    };
    out.sort_by(|a, b| (rank(a.source), &a.handle).cmp(&(rank(b.source), &b.handle)));
    out
}

/// What the Providers tab reads off disk besides the config: which providers the config file defines
/// itself, and the names of the stored credentials (never their keys).
#[derive(Clone, Debug, Default)]
pub struct Files {
    pub own_providers: BTreeSet<String>,
    pub credentials: Vec<CredentialInfo>,
    pub credentials_error: Option<String>,
    /// Why a provider's last request for its model list failed, by provider.
    pub list_errors: BTreeMap<String, String>,
}

/// Why the model lists of the providers in `cfg` could not be read, from what the last refresh found.
pub fn list_errors(cfg: &Config) -> BTreeMap<String, String> {
    cfg.providers
        .iter()
        .filter_map(|(name, p)| Some((name.clone(), mmate::discover::last_error(name, p)?)))
        .collect()
}

/// The providers the config file defines, read from its text.
pub fn own_providers(config: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(config)
        .map(|text| mmate::config::own_provider_names(&text))
        .unwrap_or_default()
}

impl Files {
    pub fn read(config: &Path, credentials: &Path) -> Files {
        Files::new(own_providers(config), credentials)
    }

    pub fn new(own_providers: BTreeSet<String>, credentials: &Path) -> Files {
        let (credentials, credentials_error) = match mmate::auth::list_at(credentials) {
            Ok(list) => (list, None),
            Err(e) => (vec![], Some(e)),
        };
        Files {
            own_providers,
            credentials,
            credentials_error,
            list_errors: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowKind {
    /// Defined in `config.jsonc`: it can be edited and removed.
    Yours,
    /// Brought by something else (opencode, the Codex login): changed there.
    Brought(&'static str),
    /// A stored key that no provider names.
    KeyOnly,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum KeyState {
    /// The key is stored under the credential the provider names.
    Stored,
    /// Read from this environment variable of the router.
    Env(String),
    /// The login of Claude Code, Codex or opencode.
    Login,
    /// The provider names no key.
    NotNeeded,
    Missing(String),
}

/// One row of the Providers tab: a provider, or a stored key that no provider uses.
#[derive(Clone, Debug)]
pub struct ProviderRow {
    /// Tells rows of the same name apart: a credential may be named like a provider.
    pub key: String,
    pub name: String,
    pub kind: RowKind,
    pub api: &'static str,
    pub base_url: String,
    /// `auth.credential`, or for a key-only row its own name.
    pub credential: Option<String>,
    pub state: KeyState,
    /// What is stored under `credential`.
    pub stored: Option<CredentialInfo>,
    pub models: usize,
    /// The environment variable `auth.env` names, which the router reads before the stored key.
    pub env: Option<String>,
    /// Why its last request for the model list failed.
    pub list_error: Option<String>,
    /// The providers that name `credential`, this one included.
    pub users: Vec<String>,
}

pub fn api_name(api: Api) -> &'static str {
    match api {
        Api::Messages => "messages",
        Api::Chat => "chat",
        Api::Responses => "responses",
        Api::Gemini => "gemini",
    }
}

/// Every provider of the config, then the stored keys no provider names.
pub fn providers(
    cfg: &Config,
    files: &Files,
    no_key: &dyn Fn(&Config, &str) -> Option<String>,
) -> Vec<ProviderRow> {
    let stored = |name: &str| files.credentials.iter().find(|c| c.name == name);
    let users = |credential: &str| -> Vec<String> {
        cfg.providers
            .iter()
            .filter(|(_, p)| p.auth.credential.as_deref() == Some(credential))
            .map(|(n, _)| n.clone())
            .collect()
    };
    let mut rows: Vec<ProviderRow> = cfg
        .providers
        .iter()
        .map(|(name, p)| {
            let credential = p.auth.credential.clone();
            let info = credential.as_deref().and_then(stored).cloned();
            let state = if let Some(why) = no_key(cfg, name) {
                KeyState::Missing(why)
            } else if info.as_ref().is_some_and(|c| c.has_key) {
                KeyState::Stored
            } else if credential.as_deref().is_some_and(mmate::auth::reserved) {
                KeyState::Login
            } else if let Some(var) = &p.auth.env {
                KeyState::Env(var.clone())
            } else {
                KeyState::NotNeeded
            };
            ProviderRow {
                key: format!("provider:{name}"),
                name: name.clone(),
                kind: if files.own_providers.contains(name) {
                    RowKind::Yours
                } else if ["codex", "codex-api"].contains(&name.as_str()) {
                    RowKind::Brought("the Codex login")
                } else {
                    RowKind::Brought("opencode")
                },
                api: api_name(p.api),
                base_url: p.base_url.clone(),
                users: credential.as_deref().map(users).unwrap_or_default(),
                credential,
                state,
                stored: info,
                models: cfg.models.values().filter(|m| &m.provider == name).count(),
                env: p.auth.env.clone(),
                list_error: files.list_errors.get(name).cloned(),
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        let rank = |r: &ProviderRow| u8::from(r.kind != RowKind::Yours);
        (rank(a), &a.name).cmp(&(rank(b), &b.name))
    });
    let named: BTreeSet<&str> = cfg
        .providers
        .values()
        .filter_map(|p| p.auth.credential.as_deref())
        .collect();
    rows.extend(
        files
            .credentials
            .iter()
            .filter(|c| !named.contains(c.name.as_str()) && !mmate::auth::reserved(&c.name))
            .map(|c| ProviderRow {
                key: format!("key:{}", c.name),
                name: c.name.clone(),
                kind: RowKind::KeyOnly,
                api: "",
                base_url: String::new(),
                credential: Some(c.name.clone()),
                state: if c.has_key {
                    KeyState::Stored
                } else {
                    KeyState::Missing("the entry holds no key".into())
                },
                stored: Some(c.clone()),
                models: 0,
                env: None,
                list_error: None,
                users: vec![],
            }),
    );
    rows
}

pub fn source_of(handle: &str) -> &'static str {
    match handle.split('/').next() {
        Some("opencode") => "opencode",
        Some("codex") => "codex",
        Some("provider") => "provider",
        _ => "yours",
    }
}

/// The checks that need no program started: the config and its keys, Desktop's binaries, and what
/// the last `mmate doctor` found.
pub fn quick_checks(config: &Result<Config, String>) -> (Vec<Check>, Option<u64>) {
    let mut checks: Vec<Check> = crate::inspect::config_checks(config)
        .into_iter()
        .map(|c| Check {
            state: c.state,
            text: c.text,
        })
        .collect();
    let binaries = claude::desktop_checks()
        .into_iter()
        .chain(claude::extension::checks());
    checks.extend(binaries.map(|c| Check {
        state: c.state,
        text: c.text,
    }));
    let cache = crate::inspect::read_cache();
    for p in cache.iter().flat_map(|(_, p)| p) {
        if !checks.iter().any(|c| &c.text == p) {
            checks.push(Check {
                state: State::Fail,
                text: p.clone(),
            });
        }
    }
    (checks, cache.map(|c| c.0))
}

/// What one load reads again only when it changed.
#[derive(Default)]
pub struct Loader {
    config: Option<(Stamp, Result<Config, String>)>,
    /// The providers the config file defines, read when the config was: the two must agree.
    own: BTreeSet<String>,
    /// Why each provider's last model list failed, read when the config was.
    list_errors: BTreeMap<String, String>,
    log: Option<(Signature, u64, String)>,
    checks: Option<(u64, Vec<Check>, Option<u64>)>,
    router: Option<(u64, Option<(String, u32)>)>,
}

type Signature = (u64, Option<SystemTime>);

/// When the config and the model lists a refresh writes last changed: either one makes the config
/// that is loaded out of date, so a list a refresh just found shows without waiting for the next look.
type Stamp = (SystemTime, SystemTime);

impl Loader {
    /// A new snapshot for `window_min`. Reading the files is cheap when nothing changed.
    pub fn load(&mut self, window_min: u64) -> Snapshot {
        let now = router::now_ms();
        let config_path = default_config_path();
        let modified_at = |path: &std::path::Path| {
            std::fs::metadata(path)
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH)
        };
        let modified = (
            modified_at(&config_path),
            modified_at(&mmate::discover::cache_path()),
        );
        // The provider lists change under a running config too: look again now and then.
        let stale = self.config.as_ref().is_none_or(|(at, _)| {
            *at != modified || self.checks.as_ref().is_none_or(|c| now > c.0 + 10_000)
        });
        if stale {
            let config = Config::load(&config_path);
            self.own = own_providers(&config_path);
            self.list_errors = config.as_ref().ok().map(list_errors).unwrap_or_default();
            self.checks = Some({
                let (checks, at) = quick_checks(&config);
                (now, checks, at)
            });
            self.config = Some((modified, config));
        }
        let config = self.config.as_ref().expect("loaded above").1.clone();
        let (checks, checked_at) = self
            .checks
            .as_ref()
            .map(|c| (c.1.clone(), c.2))
            .unwrap_or_default();

        let audit = config
            .as_ref()
            .ok()
            .and_then(|c| c.audit_path())
            .unwrap_or_else(default_audit_path);
        let meta = std::fs::metadata(&audit).ok();
        let signature = (
            meta.as_ref().map_or(0, |m| m.len()),
            meta.and_then(|m| m.modified().ok()),
        );
        let (address, host_port) = config
            .as_ref()
            .map(|c| (format!("{}:{}", c.listen.host, c.listen.port), true))
            .unwrap_or_else(|_| (String::new(), false));
        // A connect to the router's port, every few seconds.
        if host_port && self.router.as_ref().is_none_or(|(at, _)| now > at + 3000) {
            let found = claude::shim::router_pid(&address).map(|pid| (address.clone(), pid));
            self.router = Some((now, found));
        }
        let router = self.router.as_ref().and_then(|r| r.1.clone());

        // Re-read the log when it grew, the window changed, or the clock moved the window by a few seconds.
        let again = match &self.log {
            Some((sig, w, _)) => *sig != signature || *w != window_min,
            None => true,
        };
        if again {
            let text = usage::recent(&audit, now, window_min * 60_000);
            self.log = Some((signature, window_min, text));
        }
        let log = &self.log.as_ref().expect("read above").2;
        let mut files = Files::new(self.own.clone(), &mmate::auth::path());
        files.list_errors = self.list_errors.clone();
        build(Inputs {
            config,
            log,
            now,
            window_min,
            router,
            no_key: &|cfg, provider| crate::inspect::missing_key(cfg, provider),
            files,
            checks,
            checked_at,
        })
    }
}

/// Which harnesses a Claude-style route file can be written for.
pub fn route_harness(harness: &str) -> &'static str {
    match harness {
        "codex" => "codex",
        "copilot" => "copilot",
        "agy" => "agy",
        _ => "claude",
    }
}

/// The audit line of a request, as the detail view shows it.
pub fn pretty(r: &Req) -> String {
    serde_json::to_string_pretty(&r.raw).unwrap_or_else(|_| json!(null).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-08T20:00:00.000Z";

    fn line(at: &str, session: &str, harness: &str, handle: &str, status: u32) -> String {
        format!(
            r#"{{"at":"{at}","id":1,"path":"/v1/messages","model":"claude-haiku-5-5","handle":"{handle}","target":"gw","upstreamModel":"u","session":"{session}","harness":"{harness}","status":{status},"totalMs":2000,"error":null,"inputTokens":100,"outputTokens":10}}"#
        )
    }

    fn cfg() -> Result<Config, String> {
        Config::parse(
            r#"{ "defaultModel": "a", "sources": { "codex": false, "opencode": false },
                "providers": { "p": { "api": "chat", "baseUrl": "http://x/v1" } },
                "models": { "a": { "provider": "p", "id": "vendor/a" }, "b": { "provider": "p", "id": "vendor/b" } },
                "harnesses": { "claude": { "models": { "opus": "b" } } } }"#,
        )
    }

    fn snapshot(log: &str, window_min: u64) -> Snapshot {
        build(Inputs {
            config: cfg(),
            log,
            now: usage::parse_iso(NOW).unwrap(),
            window_min,
            router: None,
            no_key: &|_, p| (p == "p").then(|| "no key".into()),
            files: Files::default(),
            checks: vec![],
            checked_at: None,
        })
    }

    #[test]
    fn it_follows_which_model_each_session_used() {
        let log = [
            line("2026-12-08T19:50:00.000Z", "s1", "claude", "a", 200),
            line("2026-12-08T19:51:00.000Z", "s1", "claude", "b", 200),
            line("2026-12-08T19:52:00.000Z", "s1", "claude", "b", 500),
            line("2026-12-08T19:59:30.000Z", "s2", "codex", "a", 200),
            r#"{"at":"2026-12-08T19:59:40.000Z","path":"/v1/messages/count_tokens","model":"x","status":200}"#.into(),
            "not json".into(),
        ]
        .join("\n");
        let s = snapshot(&log, 60);
        assert_eq!(
            s.totals.requests, 4,
            "count_tokens and noise are not requests"
        );
        assert_eq!(s.totals.failed, 1);
        assert_eq!(s.sessions.len(), 2);
        // The latest conversation first.
        let (codex, claude) = (&s.sessions[0], &s.sessions[1]);
        assert_eq!(
            (codex.key.as_str(), codex.harness.as_str()),
            ("s2", "codex")
        );
        assert!(codex.live(s.at));
        assert_eq!((claude.requests, claude.failed), (3, 1));
        assert_eq!(claude.latest.model, "b");
        assert_eq!(claude.models[0].model, "b");
        assert_eq!(claude.models[0].requests, 2);
        assert!(!claude.live(s.at));
    }

    #[test]
    fn requests_that_name_no_session_are_one_row_per_harness_and_old_lines_get_a_harness() {
        let log = [
            r#"{"at":"2026-12-08T19:50:00.000Z","path":"/v1/responses","model":"m","target":"t","status":200,"totalMs":1,"error":null}"#,
            r#"{"at":"2026-12-08T19:51:00.000Z","path":"/v1/messages","model":"m","target":"t","status":200,"totalMs":1,"error":null,"session":"abc"}"#,
            r#"{"at":"2026-12-08T19:52:00.000Z","path":"/v1/messages","model":"m","target":"t","status":200,"totalMs":1,"error":null}"#,
        ]
        .join("\n");
        let s = snapshot(&log, 60);
        let keys: Vec<(&str, &str)> = s
            .sessions
            .iter()
            .map(|s| (s.key.as_str(), s.harness.as_str()))
            .collect();
        assert_eq!(
            keys,
            [
                ("(other)", "other"),
                ("abc", "claude"),
                ("(codex)", "codex")
            ]
        );
        assert!(s.sessions[0].id.is_none());
    }

    #[test]
    fn a_chat_programs_session_is_not_claude_codes() {
        let log = r#"{"at":"2026-12-08T19:59:00.000Z","path":"/v1/chat/completions","model":"a","session":"s","status":200}"#;
        assert_eq!(snapshot(log, 60).sessions[0].harness, "other");
    }

    #[test]
    fn requests_fall_into_slices_of_the_window_and_old_ones_are_left_out() {
        let log = [
            line("2026-12-08T18:00:00.000Z", "old", "claude", "a", 200),
            line("2026-12-08T19:55:30.000Z", "s", "claude", "a", 200),
            line("2026-12-08T19:55:40.000Z", "s", "claude", "a", 429),
            line("2026-12-08T19:59:59.000Z", "s", "claude", "a", 200),
        ]
        .join("\n");
        let s = snapshot(&log, 5);
        assert_eq!(s.totals.requests, 3);
        assert_eq!(s.buckets.len(), BUCKETS);
        assert_eq!(s.buckets.iter().map(|b| b.0).sum::<u64>(), 3);
        assert_eq!(s.buckets.iter().map(|b| b.1).sum::<u64>(), 1);
        assert_eq!(
            s.buckets[BUCKETS - 1].0,
            1,
            "the newest request is in the last slice"
        );
        assert_eq!(s.totals.input, 300);
    }

    #[test]
    fn models_say_where_they_come_from_what_they_cost_in_keys_and_what_points_at_them() {
        let log = line("2026-12-08T19:59:00.000Z", "s", "claude", "b", 200);
        let s = snapshot(&log, 60);
        let a = &s.models[0];
        assert_eq!(
            (a.handle.as_str(), a.source, a.is_default),
            ("a", "yours", true)
        );
        assert_eq!(a.no_key.as_deref(), Some("no key"));
        let b = &s.models[1];
        assert_eq!(b.slots, ["opus"]);
        assert_eq!((b.requests, b.tokens), (1, 110));
        assert_eq!(source_of("provider/x/y"), "provider");
        assert_eq!(source_of("codex/gpt"), "codex");
    }

    #[test]
    fn providers_say_what_their_key_is_and_stored_keys_no_provider_names_are_rows_of_their_own() {
        let cfg = Config::parse(
            r#"{ "sources": { "codex": false, "opencode": false },
                "providers": {
                    "or": { "api": "chat", "baseUrl": "http://x/v1", "auth": { "credential": "or" } },
                    "or2": { "api": "chat", "baseUrl": "http://y/v1", "auth": { "credential": "or" } },
                    "gw": { "api": "messages", "baseUrl": "http://z", "auth": { "env": "GW_KEY" }, "discover": false },
                    "local": { "api": "chat", "baseUrl": "http://localhost:11434/v1", "discover": false },
                    "cc": { "api": "messages", "baseUrl": "http://c", "auth": { "credential": "claude-code" }, "discover": false },
                    "brought": { "api": "chat", "baseUrl": "http://b/v1", "auth": { "credential": "b" }, "discover": false } },
                "models": { "m": { "provider": "or", "id": "x" } } }"#,
        )
        .unwrap();
        let stored = |name: &str| CredentialInfo {
            name: name.into(),
            organization: None,
            created_at: 7,
            has_key: true,
        };
        let files = Files {
            own_providers: ["or", "or2", "gw", "local", "cc"].map(String::from).into(),
            credentials: vec![stored("or"), stored("old"), stored("codex")],
            credentials_error: None,
            list_errors: [("or2".to_string(), "HTTP 401".to_string())].into(),
        };
        let rows = providers(&cfg, &files, &|_, p| {
            (p == "brought").then(|| "no key".to_string())
        });
        let row = |n: &str| rows.iter().find(|r| r.name == n).unwrap();
        assert_eq!(row("or").state, KeyState::Stored);
        assert_eq!(row("or").users, ["or", "or2"], "two providers share a key");
        assert_eq!(row("or").models, 1);
        assert_eq!(row("or2").list_error.as_deref(), Some("HTTP 401"));
        assert_eq!(row("gw").state, KeyState::Env("GW_KEY".into()));
        assert_eq!(row("local").state, KeyState::NotNeeded);
        assert_eq!(row("cc").state, KeyState::Login);
        assert_eq!(row("brought").state, KeyState::Missing("no key".into()));
        assert_eq!(row("brought").kind, RowKind::Brought("opencode"));
        // Yours first, then what others bring, then the keys nobody names; a login's name is no key of ours.
        let order: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(order, ["cc", "gw", "local", "or", "or2", "brought", "old"]);
        assert_eq!(row("old").kind, RowKind::KeyOnly);
        assert!(!format!("{rows:?}").contains("api_key"));
    }

    #[test]
    fn a_window_has_a_short_name() {
        assert_eq!(WINDOWS.map(window_name), ["5m", "15m", "1h", "6h", "24h"]);
    }
}
