use crate::config::{Api, Config, CountTokens, Profile, Resolved};
use crate::harness::claude::claims;
use crate::harness::claude::profile::{PROFILE_HEADER, SINCE_HEADER};
use crate::harness::claude::route::{mode_of, users_model};
use crate::harness::claude::settings::Classifier;
use crate::harness::claude::{Route, route};
use crate::harness::claude::{classifier, stuck};
use crate::mode::{self, Mode};
use crate::threads::Threads;
use crate::translate::Gaps;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::request::Parts;
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode, Uri};
use bytes::Bytes;
use futures_util::Stream;
use hyper_util::client::proxy::matcher::{Intercept, Matcher};
use serde_json::{Value, json};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod limit;
mod switch;
mod verdicts;

/// Headers that describe one connection, not the message.
const HOP_BY_HOP: [&str; 9] = [
    "host",
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "upgrade",
];

const MAX_BODY: usize = 512 * 1024 * 1024;

pub struct App {
    cfg: std::sync::RwLock<Arc<Config>>,
    client: reqwest::Client,
    /// The user's own proxy and `NO_PROXY`, read when the router starts (`proxy_in_env`), which the tunnels are opened
    /// through: Claude Code is told to use the router as its proxy, so the router stands in for theirs (ADR 0031).
    /// `client` finds a proxy for what it sends in its own way, and on Windows and macOS in the system's settings too.
    proxy: Matcher,
    audit: Option<Mutex<Audit>>,
    seq: AtomicU64,
    /// Live session registrations: the shim of every running session holds one open, and the
    /// shared router exits when this drops to zero.
    pub clients: Arc<AtomicUsize>,
    /// Retiring the router closes every registration so sessions re-register with its successor
    /// instead of pinning a process that no longer accepts requests.
    pub retire: tokio::sync::watch::Sender<()>,
    /// Finished inline completions (`/__complete`).
    completions: crate::complete::Cache,
    /// Models that answered "no temperature": newer ones refuse the setting, so it is left out for them from then on.
    no_temperature: Mutex<std::collections::HashSet<String>>,
    /// What the user asked for in each session, for the Auto mode judge: compaction drops the early
    /// messages from the conversation, not from here. In memory only, never written anywhere.
    requests: Mutex<std::collections::HashMap<String, Vec<String>>>,
    /// The sessions a model of the user's with `claude` in its id has answered. In memory only.
    claude_ids: Mutex<std::collections::HashSet<String>>,
    /// What `harnesses.claude.stuck` remembers of each session.
    stuck: Arc<stuck::Tracker>,
    /// The prompts each session's agents left for later, for the Auto mode judge. In memory only.
    scheduled: Arc<classifier::Scheduled>,
    /// For the claim check: the conversations behind the latest replies, since a message thread's next request
    /// holds only what is new. In memory only, and added to only while `claimCheck` is set.
    threads: Mutex<Threads>,
    /// The Claude usage limits reached (`harnesses.claude.onUsageLimit`).
    limits: limit::Limits,
    /// The models requests skip for their fallback (`cooldownSeconds`): until when, and what they answered. In memory
    /// only.
    cooling: Mutex<std::collections::HashMap<String, (Instant, StatusCode)>>,
}

/// `cooldownSeconds` when unset, and the longest a `retry-after` is honoured.
const COOLDOWN: u64 = 60;
const MAX_COOLDOWN: u64 = 3600;

/// The conversations kept for the claim check: the sessions and subagents at work at once.
const KEPT_THREADS: usize = 32;

/// The size at which the audit log starts over: the full file becomes `<name>.1`, replacing the
/// one before, so the log never holds much more than twice this.
pub const AUDIT_MAX: u64 = 10 * 1024 * 1024;

/// The audit log the router appends to.
struct Audit {
    path: PathBuf,
    file: std::fs::File,
}

fn append_to(path: &Path) -> Option<std::fs::File> {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

impl Audit {
    fn write(&mut self, line: &str) {
        if self.file.metadata().is_ok_and(|m| m.len() >= AUDIT_MAX) {
            let old = PathBuf::from(format!("{}.1", self.path.display()));
            // Windows renames a file this process holds open, since Rust opens it sharing delete.
            if std::fs::rename(&self.path, old).is_ok()
                && let Some(file) = append_to(&self.path)
            {
                self.file = file;
            }
        }
        // In one write: two verdicts appended at once must not share a line.
        let _ = self.file.write_all(format!("{line}\n").as_bytes());
    }
}

/// Appends a line to a log beside the audit log, which starts over at the same size.
pub(crate) fn append_line(path: &Path, line: &str) {
    if let Some(file) = append_to(path) {
        let path = path.to_path_buf();
        Audit { path, file }.write(line);
    }
}

/// Decrements the registration count when the connection it guards goes away.
struct Unregister(Arc<AtomicUsize>);
impl Drop for Unregister {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Where debugging output goes: beside the audit log, or in the state folder when that is off.
pub fn debug_dir(cfg: &Config) -> PathBuf {
    cfg.audit_path()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(crate::config::state_dir)
}

/// The directory to write debugging output to, only while `mmate debug on` has been run.
fn debug_dir_when_on(app: &App) -> Option<PathBuf> {
    let dir = debug_dir(&app.cfg());
    dir.join("debug").exists().then_some(dir)
}

// `mmate debug replay` reads a whole session back.
const KEPT_DUMPS: usize = 200;

/// While debugging is on, write what is sent to a provider (URL, headers without credentials, and the
/// whole body) to `dumps/` and point the audit line at it: when a provider rejects a request,
/// this is the request to look at. `asked` is the request as the harness sent it, when the provider got
/// a translation of it: `mmate debug replay` asks that one of another model.
fn dump_request(
    app: &App,
    record: &mut Record,
    provider: Option<&crate::config::Provider>,
    url: &str,
    headers: &HeaderMap,
    body: &[u8],
    asked: Option<(&Value, &HeaderMap)>,
) {
    let Some(dir) = debug_dir_when_on(app).map(|d| d.join("dumps")) else {
        return;
    };
    // The provider's own key header, and any header filled in from the environment, can hold a
    // secret as well as the usual ones.
    let from_env = |name: &str| {
        provider.iter().flat_map(|p| &p.headers).any(|(n, v)| {
            n.eq_ignore_ascii_case(name)
                && matches!(v, Some(crate::config::HeaderSetting::Value(v)) if v.contains("${"))
        })
    };
    let shown: serde_json::Map<String, Value> = headers
        .iter()
        .map(|(k, v)| {
            let secret = match provider {
                // Claude Code can add headers of the user's own, a gateway's token among them: of its request
                // to Claude, only the headers known to hold no secret are shown.
                None => !matches!(
                    k.as_str(),
                    "anthropic-beta" | "anthropic-version" | "content-type" | "user-agent"
                ),
                Some(p) => {
                    matches!(
                        k.as_str(),
                        "authorization"
                            | "x-api-key"
                            | "x-goog-api-key"
                            | "cookie"
                            | "proxy-authorization"
                    ) || p
                        .auth
                        .header
                        .as_deref()
                        .is_some_and(|h| h.eq_ignore_ascii_case(k.as_str()))
                        || from_env(k.as_str())
                }
            };
            let value = if secret {
                "<redacted>"
            } else {
                v.to_str().unwrap_or("<binary>")
            };
            (k.to_string(), json!(value))
        })
        .collect();
    let body = serde_json::from_slice::<Value>(body)
        .unwrap_or_else(|_| json!(String::from_utf8_lossy(body)));
    // The client chooses the session id: only its first letters, digits and dashes name the file.
    let session: String = record
        .session
        .as_deref()
        .unwrap_or("none")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(8)
        .collect();
    // A fallback to Claude sends the same request a second time: the provider's stays on disk.
    let again = if record.dump.is_some() {
        "-fallback"
    } else {
        ""
    };
    let name = format!(
        "{}-{:04}-{session}{again}.json",
        iso(record.started_ms).replace([':', '.'], "-"),
        record.id,
    );
    let mut dump = json!({
        "at": iso(record.started_ms), "id": record.id, "session": record.session,
        "handle": record.handle, "url": crate::upstream::redacted(url), "headers": shown, "body": body,
    });
    // Of the harness's headers only the betas change what its request may hold, and they hold no secret.
    if let Some((body, headers)) = asked {
        let beta = headers.get("anthropic-beta").and_then(|v| v.to_str().ok());
        dump["asked"] = json!({ "body": body, "beta": beta });
    }
    let path = dir.join(name);
    if std::fs::create_dir_all(&dir).is_err()
        || std::fs::write(&path, serde_json::to_vec_pretty(&dump).unwrap_or_default()).is_err()
    {
        return;
    }
    record.dump = Some(path.display().to_string());
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    files.sort();
    for old in files.iter().take(files.len().saturating_sub(KEPT_DUMPS)) {
        let _ = std::fs::remove_file(old);
    }
}

/// While debugging is on (`mmate debug on`), append the tail shape of every
/// request to `debug.log` beside it: the shape Claude Code sends is the router's contract,
/// and this is how to see it live.
fn debug_tail(app: &App, request: &Value) {
    let Some(dir) = debug_dir_when_on(app) else {
        return;
    };
    fn any_image(v: &Value) -> bool {
        match v {
            Value::Array(items) => items.iter().any(any_image),
            Value::Object(map) => {
                map.get("type") == Some(&json!("image")) || map.values().any(any_image)
            }
            _ => false,
        }
    }
    let messages = request["messages"].as_array();
    let last = messages.and_then(|m| m.last());
    let tail: Vec<Value> = messages
        .map(|m| {
            m.iter()
                .skip(m.len().saturating_sub(3))
                .map(|msg| {
                    let types = match &msg["content"] {
                        Value::Array(blocks) => blocks
                            .iter()
                            .map(|b| b["type"].as_str().unwrap_or("?"))
                            .collect::<Vec<_>>(),
                        _ => vec!["string"],
                    };
                    json!({ "role": msg["role"], "types": types })
                })
                .collect()
        })
        .unwrap_or_default();
    let line = json!({
        "at": iso(now_ms()),
        "model": request["model"],
        "imageInLast": last.is_some_and(any_image),
        "imageAnywhere": messages.is_some_and(|m| m.iter().any(any_image)),
        "safeguards": request["safeguards"].as_array().is_some_and(|a| !a.is_empty()),
        "tail": tail,
    });
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("debug.log"))
        .and_then(|mut f| writeln!(f, "{line}"));
}

/// UTC timestamp as `2026-12-08T13:46:34.256Z`.
pub fn iso(ms: u64) -> String {
    let (secs, millis) = (ms / 1000, ms % 1000);
    let (days, rem) = ((secs / 86400) as i64, secs % 86400);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// A request's `safeguards` ask, kept for the reply: the classifier that judges the tool calls,
/// the context Claude Code compiled (rules, working directory, mode) and what the user asked for.
struct Guard {
    classifier: Classifier,
    context: Value,
    texts: Vec<String>,
}

/// The `safeguards` entries of a request, when the classifier is configured to answer them.
/// Absent when Claude Code asks for no review, or when no classifier would answer: the reply
/// then carries no results and Claude Code falls back to its own classifier requests.
/// `key` is where what the user said is remembered: [`stuck::key`], so a subagent's prompt, which the
/// agent wrote, never joins it. The system prompt cannot tell them apart: it opens with a line that
/// changes on every request. The prompts left for later are the whole `session`'s: any agent's fires in the main one.
fn guard_for(
    app: &App,
    parsed: &Value,
    key: Option<String>,
    session: Option<&str>,
) -> Option<Guard> {
    let entry = parsed["safeguards"]
        .as_array()?
        .iter()
        .find(|g| g["type"] == "dangerous_tool_use")?;
    let classifier = app.cfg().harnesses.claude.auto_mode.clone()?;
    let context = entry["classifier_context"].clone();
    // Before the lock below: it reads the project's disk.
    let scheduled = session.map_or_else(Vec::new, |session| {
        if let Some(project) = context["trusted_directories"]["primary"]["path"].as_str() {
            app.scheduled.read_file(session, project);
        }
        app.scheduled.calls(session)
    });
    let mut none = Vec::new();
    let mut requests = app.requests.lock().unwrap();
    if requests.len() > 256 {
        // Subagents' go first: what the user forbade is in their session's.
        requests.retain(|k, _| !k.contains('/'));
    }
    if requests.len() > 256 {
        requests.clear();
    }
    let memory = match &key {
        Some(k) => requests.entry(k.clone()).or_default(),
        None => &mut none,
    };
    Some(Guard {
        classifier,
        context,
        texts: classifier::transcript(&parsed["messages"], memory, &scheduled),
    })
}

fn error_response(status: StatusCode, message: &str) -> Response<Body> {
    let body = json!({ "type": "error", "error": { "type": "api_error", "message": format!("mmate: {message}") } });
    json_response(status, &body)
}

fn json_response(status: StatusCode, body: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .expect("static response")
}

fn passthrough_headers(client: &HeaderMap) -> HeaderMap {
    let mut out = client.clone();
    for name in HOP_BY_HOP {
        out.remove(name);
    }
    out.remove("content-length");
    // The audit reads usage out of the reply, which it cannot do through gzip or brotli.
    out.remove("accept-encoding");
    out
}

/// What one request looked like, written as a JSON line when its response ends.
struct Record {
    app: Arc<App>,
    id: u64,
    started: Instant,
    started_ms: u64,
    method: String,
    path: String,
    model: Option<String>,
    target: String,
    upstream_model: Option<String>,
    handle: Option<String>,
    status: u16,
    /// Milliseconds until the first token (a content or thinking delta), not the first byte: a provider that
    /// keeps the connection alive with comments, as OpenRouter does while it waits, sends bytes long before.
    ttfb_ms: Option<u128>,
    /// The host that served the reply, when a router in front of the model says (OpenRouter's `provider`).
    host: Option<String>,
    bytes: u64,
    error: Option<String>,
    session: Option<String>,
    /// The harness that sent it, as far as the request says (see [`harness_of`]).
    harness: Option<&'static str>,
    effort: Option<String>,
    upstream_effort: Option<String>,
    /// The file `mmate debug` wrote this request to, while debugging is on.
    dump: Option<String>,
    /// The reply as the client got it, to be added to `dump`: a thread's next request holds only what is new, so
    /// `mmate debug replay` cannot rebuild the conversation without it.
    reply: Vec<u8>,
    usage: crate::usage::Tokens,
    /// Features of the request the provider's API cannot take, which were left out.
    dropped: Vec<&'static str>,
    /// What was left out of a request sent again: it joins `dropped` if the provider takes it so.
    dropped_if_accepted: Vec<&'static str>,
    /// The status and kind of the refusal of a request that was then sent again without its files.
    refusal: Option<String>,
    /// A refusal of it for the plan's usage limit moves the session to `onUsageLimit`.
    moves: bool,
    /// It was refused so, and moved: not a failure.
    plan_limit: bool,
    /// The tool calls of the reply that the Auto mode judge gave no verdict for, each with why.
    judge: Vec<String>,
    /// `harnesses.claude.stuck` moved this request to the stronger model.
    stuck: Option<&'static str>,
    /// Reads the reply for the commands and the thread `harnesses.claude.stuck` follows.
    watch: Option<stuck::Watch>,
    /// The `timeoutSeconds` of the model this request goes to, when it sets one: it replaces its provider's.
    timeout: Option<u64>,
    /// Set when `claimCheck` is on and the reply may end a turn: checked once it has ended.
    claim: Option<claims::Watch>,
}

impl Record {
    fn new(app: &Arc<App>, method: &Method, path: &str, model: Option<String>) -> Record {
        Record {
            app: app.clone(),
            id: app.seq.fetch_add(1, Ordering::SeqCst) + 1,
            started: Instant::now(),
            started_ms: now_ms(),
            method: method.to_string(),
            path: path.to_string(),
            model,
            target: "anthropic".into(),
            upstream_model: None,
            handle: None,
            status: 0,
            ttfb_ms: None,
            host: None,
            bytes: 0,
            error: None,
            session: None,
            harness: None,
            effort: None,
            upstream_effort: None,
            dump: None,
            reply: Vec::new(),
            usage: Default::default(),
            dropped: vec![],
            dropped_if_accepted: vec![],
            refusal: None,
            moves: false,
            plan_limit: false,
            judge: vec![],
            stuck: None,
            watch: None,
            timeout: None,
            claim: None,
        }
    }
}

/// The harness that sent a request, from what it says about itself: a Responses call is Codex's, Claude
/// Code names its session in a header, and the others by their user agent. `None` when it does not say.
fn harness_of(headers: &HeaderMap, responses: bool) -> Option<&'static str> {
    if responses {
        return Some("codex");
    }
    let agent = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    // Codex's calls to a Messages model come back through here with a session header of the router's own.
    if agent.contains("codex") {
        Some("codex")
    } else if agent.starts_with("mmate-vscode") {
        // The extension names itself: chat, completions and next edit suggestions.
        Some("vscode")
    } else if headers.contains_key("x-claude-code-session-id") || agent.starts_with("claude-cli") {
        Some("claude")
    } else if agent.contains("copilot") {
        Some("copilot")
    } else {
        None
    }
}

/// Generation speed of one reply: output tokens over the time after the first token. `None` for a reply too
/// short to measure (a few tokens in a few milliseconds says nothing) or with no usage.
fn tokens_per_sec(output: u64, ttfb_ms: Option<u128>, total_ms: u128) -> Option<f64> {
    let generating = total_ms.saturating_sub(ttfb_ms.unwrap_or(0));
    (output >= 20 && generating >= 200)
        .then(|| (output as f64 / (generating as f64 / 1000.0) * 10.0).round() / 10.0)
}

/// Adds the reply to a saved request.
fn save_reply(dump: &str, reply: &[u8]) {
    let Some(mut saved) = std::fs::read(dump)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    else {
        return;
    };
    saved["reply"] = json!(String::from_utf8_lossy(reply));
    let _ = std::fs::write(dump, serde_json::to_vec_pretty(&saved).unwrap_or_default());
}

impl Drop for Record {
    fn drop(&mut self) {
        if let Some(watch) = self.claim.take() {
            claims::finish(
                self.app.cfg(),
                &self.app.threads,
                self.session.clone(),
                watch,
                &self.reply,
            );
        }
        if let Some(dump) = &self.dump
            && !self.reply.is_empty()
        {
            save_reply(dump, &self.reply);
        }
        let Some(file) = &self.app.audit else { return };
        if (200..300).contains(&self.status) {
            self.dropped.append(&mut self.dropped_if_accepted);
        }
        let total = self.started.elapsed().as_millis();
        let line = json!({
            "tokensPerSec": tokens_per_sec(self.usage.output, self.ttfb_ms, total),
            "at": iso(self.started_ms), "id": self.id, "method": self.method, "path": self.path,
            "model": self.model, "target": self.target, "upstreamModel": self.upstream_model, "handle": self.handle,
            "status": self.status, "ttfbMs": self.ttfb_ms, "totalMs": total as u64, "host": self.host,
            "bytes": self.bytes, "error": self.error.as_deref().or((self.status == 0).then_some("the client left before the reply started")),
            "session": self.session, "harness": self.harness, "effort": self.effort, "upstreamEffort": self.upstream_effort,
            "stuck": self.stuck, "dump": self.dump, "dropped": (!self.dropped.is_empty()).then_some(&self.dropped), "judge": (!self.judge.is_empty()).then_some(&self.judge),
            "refusal": self.refusal,
            "planLimit": self.plan_limit.then_some(true),
            "inputTokens": self.usage.input, "outputTokens": self.usage.output, "cacheReadTokens": self.usage.cache_read, "cacheWriteTokens": self.usage.cache_write,
        });
        if let Ok(mut audit) = file.lock() {
            audit.write(&line.to_string());
        }
    }
}

use crate::translate::chat::LEAKED_TOOL_CALL as LEAKED;

/// The events that carry the first token of a reply: Anthropic's, and Responses' (what Codex gets from a
/// provider that speaks it, passed through as it is).
const TOKEN_EVENTS: [&str; 7] = [
    "content_block_delta",
    "response.output_text.delta",
    "response.reasoning_text.delta",
    "response.reasoning_summary_text.delta",
    "response.function_call_arguments.delta",
    "response.custom_tool_call_input.delta",
    "response.refusal.delta",
];

fn carries_token(chunk: &[u8]) -> bool {
    TOKEN_EVENTS
        .iter()
        .any(|event| chunk.windows(event.len()).any(|w| w == event.as_bytes()))
}

/// The error a stream began with, when the provider failed before its first token: nothing has gone to the
/// client yet, so it can still be an error status, which a `fallback` takes over.
fn failed_before_a_token(held: &[Bytes]) -> Option<Value> {
    let text: String = held.iter().map(|b| String::from_utf8_lossy(b)).collect();
    let data = text.split("event: error\ndata: ").nth(1)?;
    serde_json::from_str(data.lines().next()?).ok()
}

/// Streams a response body through unchanged while counting it for the audit record.
struct Tracked {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>>,
    record: Record,
    scan: crate::usage::Scan,
    /// What the Auto mode judge failed on, written by the tail of the stream and moved into the audit line at its end.
    judge: Arc<Mutex<Vec<String>>>,
    /// When an error's body must be in: a front that translates reads it whole, with a `fallback` waiting on it.
    late: Option<Pin<Box<tokio::time::Sleep>>>,
}

/// What the audit line says of an error whose body was given up on.
const STALLED: &str = "the error's body did not arrive in time";

/// An error's body, or nothing when it stalls past `deadline`: the request must not hang on it, and the status, its
/// `retry-after` and the `fallback` do not need it.
async fn error_body(
    res: reqwest::Response,
    deadline: tokio::time::Instant,
    record: &mut Record,
) -> Bytes {
    match tokio::time::timeout_at(deadline, res.bytes()).await {
        Ok(bytes) => bytes.unwrap_or_default(),
        Err(_) => {
            record.error = Some(STALLED.into());
            Bytes::new()
        }
    }
}

/// Usage is taken here, not at the end of the body: a client that leaves mid-stream has used tokens too.
impl Drop for Tracked {
    fn drop(&mut self) {
        self.record.usage = self.scan.finish();
    }
}

impl Stream for Tracked {
    type Item = Result<Bytes, reqwest::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let polled = match self.inner.as_mut().poll_next(cx) {
            Poll::Pending
                if self
                    .late
                    .as_mut()
                    .is_some_and(|t| t.as_mut().poll(cx).is_ready()) =>
            {
                self.record.error = Some(match self.record.error.take() {
                    Some(said) => format!("{said} ({STALLED})"),
                    None => STALLED.into(),
                });
                Poll::Ready(None)
            }
            polled => polled,
        };
        match &polled {
            Poll::Ready(Some(Ok(chunk))) => {
                let first = self.record.bytes == 0 && !chunk.is_empty();
                self.record.bytes += chunk.len() as u64;
                if self.record.dump.is_some() || self.record.claim.is_some() {
                    self.record.reply.extend_from_slice(chunk);
                }
                self.scan.feed(chunk);
                if let Some(watch) = &mut self.record.watch {
                    watch.feed(chunk);
                }
                if self.record.error.is_none()
                    && chunk.windows(LEAKED.len()).any(|w| w == LEAKED.as_bytes())
                {
                    self.record.error = Some(LEAKED.into());
                }
                if self.record.ttfb_ms.is_none() && carries_token(chunk) {
                    self.record.ttfb_ms = Some(self.record.started.elapsed().as_millis());
                }
                // A refusal carries its reason in the first chunk; the audit keeps it, after why it was sent there.
                if first && self.record.status >= 400 && !self.record.plan_limit {
                    let text = String::from_utf8_lossy(chunk);
                    let text: String = text.chars().take(400).collect();
                    self.record.error = Some(match self.record.error.take() {
                        Some(why) => format!("{why}: {text}"),
                        None => text,
                    });
                }
            }
            Poll::Ready(Some(Err(e))) => self.record.error = Some(crate::upstream::why(e)),
            Poll::Ready(None) => {
                let failed = std::mem::take(&mut *self.judge.lock().unwrap());
                self.record.judge = failed;
                // A reply that is not a stream (or ends before a token) has its first token at its end.
                if self.record.ttfb_ms.is_none() && self.record.bytes > 0 {
                    self.record.ttfb_ms = Some(self.record.started.elapsed().as_millis());
                }
            }
            _ => {}
        }
        polled
    }
}

/// Reads a streamed reply until it says something, or gives up, so that a provider that fails or stalls before that
/// can still be fallen back from. OpenRouter answers at once and keeps the connection alive with comments while it
/// waits for a host, so the headers say nothing. Gives what was read, and whether a token is in it; `None` when the
/// deadline passed first.
async fn until_first_token<S>(
    chunks: &mut S,
    deadline: tokio::time::Instant,
    token: impl Fn(&[u8]) -> bool,
    failed: impl Fn(&[u8]) -> bool,
) -> Option<Result<(Vec<Bytes>, bool), reqwest::Error>>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
{
    use futures_util::StreamExt;
    let mut held = vec![];
    loop {
        match tokio::time::timeout_at(deadline, chunks.next()).await {
            Err(_) => return None,
            Ok(None) => return Some(Ok((held, false))),
            Ok(Some(Err(e))) => return Some(Err(e)),
            Ok(Some(Ok(bytes))) => {
                let said = token(&bytes);
                let over = failed(&bytes);
                if !bytes.is_empty() {
                    held.push(bytes);
                }
                if said || over {
                    return Some(Ok((held, said)));
                }
            }
        }
    }
}

/// Takes out the headers that describe one connection, and the framing hyper does itself.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
    headers.remove("transfer-encoding");
}

fn relay(res: reqwest::Response, mut record: Record) -> Response<Body> {
    let mut headers = res.headers().clone();
    strip_hop_by_hop(&mut headers);
    // With a length hyper stops at the last byte, so the body never reaches the end that `Tracked` waits for.
    // A `HEAD` reply has no body to read, and its length is all it says of one.
    if record.method != "HEAD" {
        headers.remove("content-length");
    }
    record.status = res.status().as_u16();
    let status = res.status();
    if record.moves && limit::reached_until(status, res.headers(), now_ms() / 1000).is_some() {
        record.plan_limit = true;
        record.error = Some("Claude's usage limit is reached".into());
    }
    let late = (!status.is_success()).then(|| {
        let limit = record.app.first_byte_limit(&record.target, record.timeout);
        Box::pin(tokio::time::sleep(limit))
    });
    let body = Body::from_stream(Tracked {
        inner: Box::pin(res.bytes_stream()),
        late,
        record,
        scan: Default::default(),
        judge: Default::default(),
    });
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

impl App {
    /// The config as it is now. A request takes one snapshot and uses it throughout, so a reload
    /// never changes the model or provider under a request already routed.
    pub fn cfg(&self) -> Arc<Config> {
        self.cfg.read().unwrap().clone()
    }

    /// Swaps in a reloaded config. What was bound at start (the address, the audit file) stays.
    pub fn reload(&self, mut cfg: Config) {
        let current = self.cfg();
        cfg.listen.host.clone_from(&current.listen.host);
        cfg.listen.port = current.listen.port;
        cfg.audit_log = current.audit_log.clone();
        *self.cfg.write().unwrap() = Arc::new(cfg);
        // The change may be the fix for what a model was skipped for.
        self.cooling.lock().unwrap().clear();
    }

    /// How long a model may take to start answering: its own `timeoutSeconds`, else its provider's.
    fn first_byte_limit(&self, provider: &str, model: Option<u64>) -> Duration {
        Duration::from_secs(model.unwrap_or_else(|| {
            self.cfg()
                .providers
                .get(provider)
                .map_or(300, |p| p.timeout_seconds)
        }))
    }

    pub fn new(cfg: Config) -> App {
        App::behind(cfg, matcher_from_env())
    }

    fn behind(cfg: Config, proxy: Matcher) -> App {
        let audit = cfg.audit_path().and_then(|path| {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let file = append_to(&path)?;
            Some(Mutex::new(Audit { path, file }))
        });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("http client");
        App {
            cfg: std::sync::RwLock::new(Arc::new(cfg)),
            client,
            proxy,
            audit,
            seq: AtomicU64::new(0),
            clients: Arc::new(AtomicUsize::new(0)),
            retire: tokio::sync::watch::channel(()).0,
            completions: crate::complete::Cache::new(),
            no_temperature: Mutex::new(Default::default()),
            requests: Mutex::new(Default::default()),
            claude_ids: Mutex::new(Default::default()),
            stuck: Default::default(),
            scheduled: Default::default(),
            threads: Mutex::new(Threads::new(KEPT_THREADS)),
            limits: Default::default(),
            cooling: Mutex::new(Default::default()),
        }
    }

    /// What `handle` answered, while requests still skip it for that.
    fn cooling(&self, handle: &str) -> Option<StatusCode> {
        let (until, status) = *self.cooling.lock().unwrap().get(handle)?;
        (Instant::now() < until).then_some(status)
    }

    /// Why the harness's own vendor answers at once for `models`: requests skip every one of them, and the last one's
    /// failure is one the vendor answers for. A rate limit is not, so it never spends the user's plan.
    fn all_cooling(&self, cfg: &Config, models: &[String], body: &Value) -> Option<String> {
        let cooling = |m: &String| self.cooling(&answering(cfg, m, body));
        let last = models.last()?;
        let status = cooling(last).filter(StatusCode::is_server_error)?;
        models
            .iter()
            .all(|m| cooling(m).is_some())
            .then(|| format!("{last} is cooling down after {}", status.as_u16()))
    }

    /// Notes an answer of `handle`, a model with something to skip to.
    fn heard(&self, handle: &str, res: &Response<Body>) {
        let status = res.status();
        let default = self.cfg().cooldown_seconds.unwrap_or(COOLDOWN);
        let mut cooling = self.cooling.lock().unwrap();
        if status.is_success() {
            cooling.remove(handle);
        }
        if default == 0 || !worth_a_fallback(status) || res.extensions().get::<Slip>().is_some() {
            return;
        }
        let asked = res.headers().get("retry-after");
        let seconds = asked
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .unwrap_or(default)
            .min(MAX_COOLDOWN);
        let until = Instant::now() + Duration::from_secs(seconds);
        cooling.insert(handle.to_string(), (until, status));
    }

    async fn forward(
        self: &Arc<Self>,
        record: Record,
        url: String,
        method: Method,
        headers: HeaderMap,
        body: reqwest::Body,
    ) -> Response<Body> {
        let as_it_is = |res, record| std::future::ready(relay(res, record));
        self.forward_to(record, url, method, headers, body, as_it_is)
            .await
    }

    /// `forward`, with the provider's answer given to the client by `reply`.
    async fn forward_to<F: Future<Output = Response<Body>>>(
        self: &Arc<Self>,
        mut record: Record,
        url: String,
        method: Method,
        headers: HeaderMap,
        body: reqwest::Body,
        reply: impl FnOnce(reqwest::Response, Record) -> F,
    ) -> Response<Body> {
        let limit = self.first_byte_limit(&record.target, record.timeout);
        let sent = self
            .client
            .request(method, url)
            .headers(headers)
            .body(body)
            .send();
        match tokio::time::timeout(limit, sent).await {
            Ok(Ok(res)) => reply(res, record).await,
            Ok(Err(e)) => {
                let why = crate::upstream::why(&e);
                record.status = 502;
                record.error = Some(why.clone());
                error_response(
                    StatusCode::BAD_GATEWAY,
                    &format!("{} unreachable: {why}", record.target),
                )
            }
            Err(_) => timed_out(record, limit),
        }
    }
}

/// The reply of a provider that hung up before it said anything.
fn dropped_connection(mut record: Record, provider: &str, e: &reqwest::Error) -> Response<Body> {
    let why = crate::upstream::why(e);
    record.status = 502;
    record.error = Some(why.clone());
    error_response(
        StatusCode::BAD_GATEWAY,
        &format!("{provider} dropped the connection: {why}"),
    )
}

/// The reply of a provider that did not start answering in time.
fn timed_out(mut record: Record, limit: Duration) -> Response<Body> {
    let message = format!(
        "{} did not start to answer within {} s (timeoutSeconds of the model or its provider)",
        record.target,
        limit.as_secs()
    );
    record.status = 504;
    record.error = Some(message.clone());
    error_response(StatusCode::GATEWAY_TIMEOUT, &message)
}

/// Statuses that mean "this model cannot answer now": rate limited, out of quota, down.
fn worth_a_fallback(status: StatusCode) -> bool {
    matches!(status.as_u16(), 402 | 429 | 500..=599)
}

/// Statuses a gateway answers with when the vendor behind it failed: 424 Failed Dependency around the vendor's 503,
/// 425, 423, 421, and 499 for a vendor that hung up. Claude Code retries only 408, 409, 429 and 5xx and takes any other
/// status as the final answer (measured with Claude Code 2.1.349: all five end the turn, 503 is retried until it works).
const GATEWAY_FAILURES: [u16; 5] = [421, 423, 424, 425, 499];

/// A gateway failure told as a 503, so the harness retries it like any other outage and a `fallback` can take over.
/// The status the provider sent stays in the audit log and in `x-mmate-upstream-status`. A gateway that says its
/// vendor refused the request (`detail.vendor_status_code` 4xx, as in a 401 wrapped in a 424) is final: retrying
/// would only delay the error.
async fn retryable(res: Response<Body>) -> Response<Body> {
    let status = res.status().as_u16();
    if !GATEWAY_FAILURES.contains(&status) {
        return res;
    }
    let (mut head, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return error_response(StatusCode::BAD_GATEWAY, "cannot read the provider's error");
    };
    let refused = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v["detail"]["vendor_status_code"].as_u64())
        .is_some_and(|code| (400..500).contains(&code) && ![408, 409, 429].contains(&code));
    if !refused {
        head.status = StatusCode::SERVICE_UNAVAILABLE;
        head.headers
            .insert("x-mmate-upstream-status", HeaderValue::from(status));
    }
    Response::from_parts(head, Body::from(bytes))
}

/// Whether a request names another host in absolute form, as the client of an HTTP proxy sends it: the plain-HTTP
/// traffic of the tools a session runs, which its `HTTP_PROXY` sends here (ADR 0031). A request for the API's own
/// host is Claude Code's and a request for the router's own address is its own, so neither is.
fn is_for_another_host(cfg: &Config, uri: &Uri) -> bool {
    let (Some(_), Some(authority)) = (uri.scheme(), uri.authority()) else {
        return false;
    };
    let own = format!("{}:{}", cfg.listen.host, cfg.listen.port);
    !authority.host().eq_ignore_ascii_case("api.anthropic.com")
        && !authority.as_str().eq_ignore_ascii_case(&own)
}

/// The host a request names when it is neither this computer nor in `listen.allowedHosts`. A web page can point its own
/// domain name at 127.0.0.1 (DNS rebinding), is then same-origin with the router, and could call and read every route:
/// what gives it away is that its requests still name that domain. The port is not looked at: a forwarded one differs,
/// and neither `localhost` nor a loopback address can be rebound on any port. A request that names no host is not a
/// browser's.
fn foreign_host(allowed: &[String], req: &Request<Body>) -> Option<String> {
    // No web page can make a browser send the absolute form, and of those only the router's own requests and the ones
    // for Anthropic's API (ADR 0031) get this far (`is_for_another_host`). A plain `Host` naming the API is not taken:
    // whoever controls DNS could rebind it, and no caller sends one.
    if req.uri().scheme().is_some() {
        return None;
    }
    let named = String::from_utf8_lossy(req.headers().get("host")?.as_bytes()).into_owned();
    let ours = named.parse::<Authority>().is_ok_and(|authority| {
        let host = authority.host().trim_matches(['[', ']']);
        host.eq_ignore_ascii_case("localhost")
            || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
            || allowed.iter().any(|name| name.eq_ignore_ascii_case(host))
    });
    (!ours).then_some(named)
}

/// Whether a browser sends this for a web page. Such a page can post to 127.0.0.1 without asking first (a form,
/// `text/plain`) and spend the user's keys, unable as it is to read the reply, and the router has no pages, so none of
/// these is its own. A program sends no `Origin`, or one of its own scheme (an extension, a desktop app); a Tauri app
/// on Windows sends `tauri.localhost`, a name that stays on this machine. A page's plain `GET` (an image, a link) has
/// none either, but its `Sec-Fetch-Site` says that a site asked; VS Code's Electron `fetch` sends `none` (ADR 0039).
fn from_a_web_page(headers: &HeaderMap) -> bool {
    match headers.get("origin") {
        // `null` is a sandboxed frame or a local file.
        Some(origin) => match origin.as_bytes() {
            b"http://tauri.localhost" | b"https://tauri.localhost" => false,
            origin => {
                origin == b"null" || origin.starts_with(b"http:") || origin.starts_with(b"https:")
            }
        },
        None => headers
            .get("sec-fetch-site")
            .is_some_and(|site| site != "none"),
    }
}

/// What the router adds to a request it passes on for another host, and refuses when it comes back: a router that
/// started inside a session has that session's `HTTP_PROXY`, which is itself, so what it sends on would come back to it
/// for ever (6,620 connections in a few seconds, in a test).
const VIA: &str = "1.1 mmate";

/// Whether a request has been through this router already.
fn looped(headers: &HeaderMap) -> bool {
    headers
        .get_all("via")
        .iter()
        .any(|v| v.as_bytes().windows(VIA.len()).any(|w| w == VIA.as_bytes()))
}

/// Passes a request for another host on, as an HTTP proxy does. Not audited: it is not a model call. The router
/// listens on this computer only (the config refuses any other `listen.host`), so this is no open proxy.
async fn forward_to_host(app: Arc<App>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let host = parts.uri.host().unwrap_or_default().to_string();
    let mut headers = parts.headers;
    if looped(&headers) {
        return error_response(
            StatusCode::LOOP_DETECTED,
            &format!(
                "{host}: this request has been through the router already, so the router is its own proxy"
            ),
        );
    }
    let has_body = headers.get("content-length").is_some_and(|v| v != "0")
        || headers.contains_key("transfer-encoding");
    strip_hop_by_hop(&mut headers);
    headers.append("via", HeaderValue::from_static(VIA));
    let mut sent = app
        .client
        .request(parts.method, parts.uri.to_string())
        .headers(headers);
    if has_body {
        sent = sent.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    match sent.send().await {
        Ok(res) => {
            let status = res.status();
            let mut headers = res.headers().clone();
            strip_hop_by_hop(&mut headers);
            let mut response = Response::new(Body::from_stream(res.bytes_stream()));
            *response.status_mut() = status;
            *response.headers_mut() = headers;
            response
        }
        Err(e) => error_response(
            StatusCode::BAD_GATEWAY,
            &format!("{host} unreachable: {}", crate::upstream::why(&e)),
        ),
    }
}

/// The user's proxy in the environment, as Claude Code picks it: one for everything, `HTTPS_PROXY` before `HTTP_PROXY`
/// before `ALL_PROXY`, each in either case (2.1.353, measured with each alone and in pairs; a SOCKS `ALL_PROXY` is not
/// used). The name of the variable and its value.
pub fn proxy_in_env(env: impl Fn(&str) -> Option<String>) -> Option<(&'static str, String)> {
    [
        "https_proxy",
        "HTTPS_PROXY",
        "http_proxy",
        "HTTP_PROXY",
        "all_proxy",
        "ALL_PROXY",
    ]
    .into_iter()
    .find_map(|name| {
        let value = env(name)?;
        let value = value.trim();
        (!value.is_empty()).then(|| (name, value.to_string()))
    })
}

/// The proxy the tunnels use: `proxy_in_env` and the user's `NO_PROXY`.
fn matcher_from_env() -> Matcher {
    let env = |name: &str| std::env::var(name).ok();
    let mut builder = Matcher::builder();
    if let Some((_, proxy)) = proxy_in_env(env) {
        builder = builder.all(proxy);
    }
    let exempt = ["no_proxy", "NO_PROXY"]
        .into_iter()
        .find_map(env)
        .unwrap_or_default();
    builder.no(exempt).build()
}

/// How many `CONNECT` tunnels are open. The server counts a connection as finished once it is upgraded, so a router
/// that is stopping waits on this itself (`main`): what Claude Code has in flight over HTTPS ends, not cut.
static TUNNELS: AtomicUsize = AtomicUsize::new(0);

/// The number of open tunnels.
pub fn open_tunnels() -> usize {
    TUNNELS.load(Ordering::Relaxed)
}

/// One open tunnel, counted while it lives. It is dropped when the task that holds it ends, or is cancelled with its
/// runtime, which a count down at the end of the task would not see.
struct Open;

impl Open {
    fn new() -> Open {
        TUNNELS.fetch_add(1, Ordering::Relaxed);
        Open
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        TUNNELS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A `CONNECT`, which is how the client of an HTTP proxy opens an HTTPS connection: Claude Code sends all of its HTTPS
/// (sign-in, Remote Control, telemetry) this way once `HTTP_PROXY` is set (ADR 0031). The bytes go through as they
/// are, so the client still checks Anthropic's own certificate. Not audited: the router cannot read it. With a proxy of
/// the user's own for it, the connection is opened through that one, as Claude Code would have done by itself.
async fn tunnel(app: &App, req: Request<Body>) -> Response<Body> {
    let Some(target) = req.uri().authority().map(|a| a.to_string()) else {
        return error_response(StatusCode::BAD_REQUEST, "CONNECT needs a host and a port");
    };
    if looped(req.headers()) {
        return error_response(
            StatusCode::LOOP_DETECTED,
            &format!(
                "{target}: this request has been through the router already, so the router is its own proxy"
            ),
        );
    }
    let proxy = format!("https://{target}")
        .parse::<Uri>()
        .ok()
        .and_then(|uri| app.proxy.intercept(&uri));
    let opened = match &proxy {
        Some(proxy) => through_proxy(proxy, &target).await,
        None => connect(&target).await,
    };
    let mut upstream = match opened {
        Ok(stream) => stream,
        Err(why) => return error_response(StatusCode::BAD_GATEWAY, &why),
    };
    let upgrade = hyper::upgrade::on(req);
    let open = Open::new();
    tokio::spawn(async move {
        let _open = open;
        if let Ok(upgraded) = upgrade.await {
            let mut client = hyper_util::rt::TokioIo::new(upgraded);
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        }
    });
    Response::new(Body::empty())
}

/// A TCP connection to `host:port`. The addresses are tried one after the other, IPv4 first: a name with an IPv6
/// address and no IPv6 route would otherwise spend the whole wait on it, where the client that connects by itself
/// falls back to IPv4 within a moment.
async fn connect(target: &str) -> Result<tokio::net::TcpStream, String> {
    let mut addrs: Vec<SocketAddr> = tokio::net::lookup_host(target)
        .await
        .map_err(|e| format!("{target} unreachable: {e}"))?
        .collect();
    addrs.sort_by_key(|a| a.is_ipv6());
    let mut failed = format!("{target} has no address");
    for addr in addrs {
        match tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(addr))
            .await
        {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(e)) => failed = format!("{target} unreachable: {e}"),
            Err(_) => failed = format!("{target} did not answer within 5 s"),
        }
    }
    Err(failed)
}

/// A connection to `target` opened through the user's HTTP proxy: a `CONNECT` to it, with the credentials of its URL.
/// Only a plain `http://` proxy: a SOCKS one or one that is itself reached over TLS needs another handshake.
async fn through_proxy(proxy: &Intercept, target: &str) -> Result<tokio::net::TcpStream, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let uri = proxy.uri();
    let (Some("http"), Some(host)) = (uri.scheme_str(), uri.host()) else {
        return Err(format!(
            "the proxy is a {}:// one, and the router opens a tunnel through an http:// one only",
            uri.scheme_str().unwrap_or("?")
        ));
    };
    let at = format!("{host}:{}", uri.port_u16().unwrap_or(80));
    let mut stream = connect(&at).await?;
    let mut head = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nVia: {VIA}\r\n");
    if let Some(auth) = proxy.basic_auth() {
        head += &format!(
            "Proxy-Authorization: {}\r\n",
            auth.to_str().unwrap_or_default()
        );
    }
    head += "\r\n";
    let handshake = async {
        stream.write_all(head.as_bytes()).await?;
        // A byte at a time, so that nothing of the tunnel behind the reply is read.
        let mut reply = Vec::new();
        let mut byte = [0u8];
        while !reply.ends_with(b"\r\n\r\n") {
            if reply.len() > 8192 {
                return Err(std::io::Error::other("a reply head that does not end"));
            }
            stream.read_exact(&mut byte).await?;
            reply.push(byte[0]);
        }
        Ok(reply)
    };
    let reply = tokio::time::timeout(Duration::from_secs(10), handshake)
        .await
        .map_err(|_| format!("the proxy {at} did not answer within 10 s"))?
        .map_err(|e| format!("the proxy {at}: {e}"))?;
    let text = String::from_utf8_lossy(&reply);
    let status = text.lines().next().unwrap_or_default();
    if status.split(' ').nth(1) == Some("200") {
        Ok(stream)
    } else {
        Err(format!(
            "the proxy {at} answered \"{status}\" to CONNECT {target}"
        ))
    }
}

/// A model call with fallbacks: the model's `fallback` list is tried in order while it answers with a status
/// that says it cannot (the failed attempts are in the audit log), and the reply says which model answered.
/// When the request's session was started on its profile.
#[derive(Clone, Copy)]
struct Since(std::time::SystemTime);

async fn handle(State(app): State<Arc<App>>, mut req: Request<Body>) -> Response<Body> {
    // The session's profile, named by the headers `mmate run` adds. They never leave for a provider: they are
    // taken out of the request here, and the profile kept beside it.
    let since = req.headers_mut().remove(SINCE_HEADER);
    if let Some(name) = req.headers_mut().remove(PROFILE_HEADER) {
        let cfg = app.cfg();
        let name = String::from_utf8_lossy(name.as_bytes()).into_owned();
        match cfg.profiles.get(&name) {
            Some(profile) => {
                req.extensions_mut().insert(profile.clone());
                if let Some(ms) = since.and_then(|v| v.to_str().ok()?.parse().ok()) {
                    let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms);
                    req.extensions_mut().insert(Since(at));
                }
            }
            // Never answered by Claude instead: the session asked for a model of yours.
            None if is_model_call(req.method(), req.uri().path())
                && !is_for_another_host(&cfg, req.uri())
                && foreign_host(&cfg.listen.allowed_hosts, &req).is_none() =>
            {
                let mut record = Record::new(&app, req.method(), req.uri().path(), None);
                let message =
                    format!("no profile \"{name}\" in the config ('mmate run' lists them)");
                record.target = "-".into(); // nothing was sent to any provider
                record.status = 400;
                record.error = Some(message.clone());
                return error_response(StatusCode::BAD_REQUEST, &message);
            }
            None => {}
        }
    }
    if req.method() == Method::CONNECT {
        return tunnel(&app, req).await;
    }
    if is_for_another_host(&app.cfg(), req.uri()) {
        return forward_to_host(app, req).await;
    }
    // The checks below are for requests to the router itself. The two above forward to other hosts, as a proxy must:
    // a browser that a session drives through this one names the site under test as its `Origin`, and a page cannot make
    // a browser without that proxy setting send either form.
    if let Some(host) = foreign_host(&app.cfg().listen.allowed_hosts, &req) {
        return error_response(
            StatusCode::FORBIDDEN,
            &format!(
                "this router answers as 127.0.0.1 or localhost, not as {host}. To allow that name, add it without port or brackets to `listen.allowedHosts` in mmate's config"
            ),
        );
    }
    if from_a_web_page(req.headers()) {
        return error_response(
            StatusCode::FORBIDDEN,
            "this router takes no requests from a web page",
        );
    }
    if req.method() != Method::POST || !is_messages(req.uri().path()) {
        return serve(State(app), req, None).await;
    }
    let (mut parts, body) = req.into_parts();
    let Ok(mut bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return error_response(StatusCode::BAD_REQUEST, "cannot read the request body");
    };
    let cfg = app.cfg();
    let mut parsed = serde_json::from_slice::<Value>(&bytes).ok();
    // A mode chosen for this session before `mmate run` started it no longer holds.
    if let Some(Since(since)) = parts.extensions.get()
        && let Some(session) = parsed.as_ref().and_then(mode::session_of)
    {
        mode::forget_before(&session, *since);
    }
    // The Claude model `stuck` renamed this request to.
    let mut renamed = None;
    // Stuck on a failing command: decided once per request of Claude Code's, and not for one that
    // `serve` will have sent again with the whole conversation.
    if parts.extensions.get::<stuck::Decided>().is_none()
        && (cfg.harnesses.claude.stuck.is_some() || !app.stuck.is_empty())
        && let Some(body) = &mut parsed
        && harness_of(&parts.headers, false) == Some("claude")
        && let Some(key) = stuck::key(&parts.headers)
        && !threadless(&cfg, parts.uri.path(), body, parts.extensions.get())
    {
        let profile = parts.extensions.get::<Profile>().cloned();
        let profile = profile.as_ref();
        let native = mode_of(mode::session_of(body).as_deref(), profile) == Mode::Native;
        let rule = cfg.harnesses.claude.stuck.as_ref().filter(|rule| {
            let asked = body["model"].as_str().unwrap_or_default();
            !native
                // Not a session already on it, by name or through `models`.
                && asked != rule.model
                && users_model(&cfg, asked, profile).as_deref() != Some(&rule.model)
                // Not to a Claude model at its usage limit: `onUsageLimit` has just moved off it.
                && (cfg.resolve(&rule.model).is_some()
                    || !app.limits.reached(limit::login(&parts.headers), &rule.model, None, now_ms() / 1000))
        });
        let turn = app.stuck.turn(rule, &key, body);
        // Not audited: the resend is.
        if turn == stuck::Turn::Resend {
            return thread_not_found("mmate: this turn goes to another model");
        }
        let moved = rule.filter(|_| turn == stuck::Turn::Stronger);
        let decided = Arc::new(AtomicBool::new(moved.is_some()));
        parts.extensions.insert(stuck::Decided(decided));
        if let Some(rule) = moved {
            // Your `stuck` rule asked for this model, so a profile does not answer it with its own.
            if let Some(profile) = parts.extensions.get_mut::<Profile>() {
                profile.keep = Some(rule.model.clone());
            }
            // A model of the user's is a move like any other.
            if cfg.resolve(&rule.model).is_some() {
                return switch::to(app, &parts, body.take(), &rule.model).await;
            }
            // Claude's own goes on as a request for it would, its usage limit included. `turn` only
            // says `Stronger` for a request that is free to change model.
            body["model"] = json!(rule.model);
            bytes = Bytes::from(body.to_string());
            renamed = Some(rule.model.clone());
        }
    }
    // Opt-in: a request for a Claude model goes to Claude, or to the user's model while the plan's limit is reached.
    let mut res = if let Some(instead) = &cfg.harnesses.claude.on_usage_limit
        && let Some(body) = &parsed
        && let Some(claude) = limit::claude_model(
            &cfg,
            route(&cfg, body, parts.extensions.get()),
            body,
            parts.extensions.get(),
        ) {
        let body = parsed.take().expect("matched above");
        limit::answer(app, &parts, bytes, body, &claude, instead).await
    } else {
        with_fallbacks(app, &parts, bytes, parsed).await
    };
    if let Some(model) = renamed {
        switch::say(&mut res, &model);
    }
    res
}

/// Sends a model call where its route says, trying the model's `fallback` list in order while it answers
/// with a status that says it cannot.
async fn with_fallbacks(
    app: Arc<App>,
    parts: &Parts,
    bytes: Bytes,
    parsed: Option<Value>,
) -> Response<Body> {
    let cfg = app.cfg();
    let profile = parts.extensions.get();
    let route = parsed.as_ref().map(|p| route(&cfg, p, profile));
    // `fallbackToNative`: the Claude model that answers for an alias whose own model cannot. A continued thread
    // never gets there: `serve` answers it `thread_not_found` first, on the second pass too.
    let claude = match &route {
        Some(Route::Tap {
            handle,
            fallback: Some(claude),
        }) => cfg
            .resolve(handle)
            .map(|r| (r.handle.to_string(), claude.clone())),
        _ => None,
    };
    let chain: Vec<String> = match route {
        // The route names the model as the client sent it, which may be a bare name or the provider's id.
        Some(Route::Tap { handle, .. }) => cfg
            .resolve(&handle)
            .filter(|r| !r.model.fallback.is_empty())
            .map(|r| {
                std::iter::once(r.handle.to_string())
                    .chain(r.model.fallback.iter().cloned())
                    .collect()
            })
            .unwrap_or_default(),
        _ => vec![],
    };
    // A 404 stops a chain before its end, so only a model with no `fallback` list goes to Claude on one.
    let alone = chain.is_empty();
    // Every model there is to try is cooling down, and the last one's failure is one Claude answers for.
    if let Some((handle, model)) = &claude
        && let Some(body) = &parsed
    {
        let models = if alone {
            std::slice::from_ref(handle)
        } else {
            &chain
        };
        if let Some(why) = app.all_cooling(&cfg, models, body) {
            let why = format!("{why}, fell back to {model}");
            return ask_claude(app, parts, bytes, model.clone(), why).await;
        }
    }
    let asked_alone = claude.as_ref().filter(|_| alone);
    let asked_alone = asked_alone
        .zip(parsed.as_ref())
        .map(|((handle, _), body)| answering(&cfg, handle, body));
    let res = along(app.clone(), parts, bytes.clone(), parsed, chain).await;
    if let Some(who) = asked_alone {
        app.heard(&who, &res);
    }
    match claude {
        // Opt-in: a delegate whose provider is gone is answered by Claude instead.
        Some((handle, model))
            if res.status().is_server_error() || alone && res.status() == StatusCode::NOT_FOUND =>
        {
            // The model of the chain that answered last, which its reply names.
            let who = res.headers().get("x-mmate-model");
            let who = who.and_then(|v| v.to_str().ok()).unwrap_or(&handle);
            let why = format!(
                "{who} answered {}, fell back to {model}",
                res.status().as_u16()
            );
            // The failed attempt is over: its audit line must not wait for Claude's answer.
            drop(res);
            ask_claude(app, parts, bytes, model, why).await
        }
        _ => res,
    }
}

/// Sends the request to the Claude model that answers for one of the user's.
async fn ask_claude(
    app: Arc<App>,
    parts: &Parts,
    bytes: Bytes,
    model: String,
    why: String,
) -> Response<Body> {
    let mut request = switch::request(parts, bytes);
    request.extensions_mut().insert(ToClaude { model, why });
    retryable(serve(State(app), request, None).await).await
}

/// Marks an error that is the model's own slip (a tool call written as text, a malformed one): the router says
/// "overloaded" so the harness retries, and the provider is up, so it starts no cooldown.
#[derive(Clone)]
struct Slip;

/// Marks `res` when `error` is a slip: only a translator says "overloaded" of a reply that did arrive.
fn mark_slip(res: &mut Response<Body>, error: &Value) {
    if error["error"]["type"] == "overloaded_error" {
        res.extensions_mut().insert(Slip);
    }
}

/// The `imageModel` that answers instead of `r`, for a new image that `r` cannot see.
fn image_stand_in<'a>(cfg: &'a Config, r: &Resolved<'a>, body: &Value) -> Option<Resolved<'a>> {
    let other = r.model.image_model.as_deref().filter(|_| !r.model.vision)?;
    cfg.resolve(other)
        .filter(|_| crate::upstream::has_new_image(body))
}

/// The handle of the model that answers when `handle` is asked for `body`: a cooldown is that model's.
fn answering(cfg: &Config, handle: &str, body: &Value) -> String {
    let Some(r) = cfg.resolve(handle) else {
        return handle.to_string();
    };
    let r = image_stand_in(cfg, &r, body).unwrap_or(r);
    r.handle.to_string()
}

/// A Claude model to send this request to as it is, instead of where its route says, and why.
#[derive(Clone)]
struct ToClaude {
    model: String,
    why: String,
}

/// Tries the models of `chain` in order, or the request as it is when there is none.
async fn along(
    app: Arc<App>,
    parts: &Parts,
    bytes: Bytes,
    parsed: Option<Value>,
    chain: Vec<String>,
) -> Response<Body> {
    if chain.is_empty() {
        return retryable(serve(State(app), switch::request(parts, bytes), parsed).await).await;
    }
    let mut parsed = parsed.expect("a chain comes from a parsed body");
    let last = chain.len() - 1;
    for (i, handle) in chain.iter().enumerate() {
        // The last is tried however it is doing: there is nothing after it.
        let who = answering(&app.cfg(), handle, &parsed);
        if i < last && app.cooling(&who).is_some() {
            continue;
        }
        parsed["model"] = json!(handle);
        let request = switch::request(parts, Bytes::new());
        let mut res =
            retryable(serve(State(app.clone()), request, Some(parsed.clone())).await).await;
        app.heard(&who, &res);
        if i < last && worth_a_fallback(res.status()) {
            continue;
        }
        if let Ok(v) = HeaderValue::from_str(handle) {
            res.headers_mut().insert("x-mmate-model", v);
        }
        return res;
    }
    unreachable!("the last model's answer is returned above")
}

/// Asks the models of `chain` in order while one answers that it cannot: the loop of `along`, for a request that is not
/// an Anthropic one. `send` asks one of them, or the `imageModel` that answers for it the images of `seen`.
async fn in_turn<'a, F: Future<Output = Response<Body>>>(
    app: &App,
    cfg: &'a Config,
    chain: &[String],
    seen: &Value,
    send: impl Fn(Resolved<'a>) -> F,
) -> Response<Body> {
    let last = chain.len() - 1;
    for (i, handle) in chain.iter().enumerate() {
        let mut r = cfg.resolve(handle).expect("a fallback names a model");
        r = image_stand_in(cfg, &r, seen).unwrap_or(r);
        let who = r.handle.to_string();
        // The last is tried however it is doing: there is nothing after it.
        if i < last && app.cooling(&who).is_some() {
            continue;
        }
        let mut res = send(r).await;
        if last > 0 {
            app.heard(&who, &res);
        }
        if i < last && worth_a_fallback(res.status()) {
            continue;
        }
        if last > 0
            && let Ok(v) = HeaderValue::from_str(handle)
        {
            res.headers_mut().insert("x-mmate-model", v);
        }
        return res;
    }
    unreachable!("the last model's answer is returned above")
}

/// `first`, then the models of its `fallback` list.
fn chain_of(first: &Resolved) -> Vec<String> {
    std::iter::once(first.handle.to_string())
        .chain(first.model.fallback.iter().cloned())
        .collect()
}

/// What Anthropic answers for a thread it lost: Claude Code then sends the whole conversation.
fn thread_not_found(message: &str) -> Response<Body> {
    json_response(
        StatusCode::NOT_FOUND,
        &json!({ "type": "error", "error": {
            "type": "not_found_error",
            "message": message,
            "details": { "error_code": "thread_not_found" },
        } }),
    )
}

/// Whether a request goes to a model of the user's.
fn to_own_model(cfg: &Config, body: &Value, profile: Option<&Profile>) -> bool {
    matches!(route(cfg, body, profile), Route::Tap { handle, .. } if cfg.resolve(&handle).is_some())
}

/// Whether `path` is a message thread's own, `/v1/messages/threads/{id}/messages`: Claude Code 2.1.352 and later may
/// continue a thread there, and from January 5, 2027 does so behind any proxy (its changelog; the path is in its
/// binary).
fn is_thread_path(path: &str) -> bool {
    path.strip_prefix("/v1/messages/threads/")
        .and_then(|p| p.strip_suffix("/messages"))
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

/// Whether `path` asks a model for a reply in the Anthropic API.
pub(crate) fn is_messages(path: &str) -> bool {
    path == "/v1/messages" || is_thread_path(path)
}

/// Whether a request continues a thread that a model of the user's cannot have. One on a thread's path that names no
/// model counts too: it cannot be told whose it is, and the whole conversation then comes to `/v1/messages`.
fn threadless(cfg: &Config, path: &str, body: &Value, profile: Option<&Profile>) -> bool {
    if is_thread_path(path) {
        return !body["model"].is_string() || to_own_model(cfg, body, profile);
    }
    body["thread"]["type"] == "continue" && to_own_model(cfg, body, profile)
}

/// Whether a body posted beside the model calls is about a model of the user's. Its `model` is what the reply named,
/// for one of theirs mostly its upstream id. A body that cannot be read, or holds a conversation and names no model,
/// counts: it cannot be told whose it is.
fn of_a_users_model(
    app: &App,
    body: Option<&Value>,
    session: Option<&str>,
    profile: Option<&Profile>,
) -> bool {
    let Some(body) = body else {
        return true;
    };
    let Some(model) = body["model"].as_str() else {
        return !body["messages"].is_null();
    };
    let cfg = app.cfg();
    // A Claude id says nothing of who answered, in a session that also had it from a provider.
    session.is_some_and(|s| app.claude_ids.lock().unwrap().contains(s))
        || matches!(route(&cfg, body, profile), Route::Tap { handle, .. }
            if cfg.resolve(&handle).is_some() || !model.starts_with("claude-"))
}

fn claude_session(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-claude-code-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Whether a request asks a model for a reply, or to count its tokens.
fn is_model_call(method: &Method, path: &str) -> bool {
    *method == Method::POST && (is_messages(path) || path == "/v1/messages/count_tokens")
}

/// Whether a request is from a client of Anthropic's API.
fn from_anthropics_client(req: &Request<Body>) -> bool {
    req.uri().host() == Some("api.anthropic.com") || req.headers().contains_key("anthropic-version")
}

/// Codex's own model list, from the backend of its ChatGPT sign-in: only that one speaks this shape.
async fn codex_models(app: &Arc<App>, query: &str, client: &HeaderMap) -> Response<Body> {
    let cfg = app.cfg();
    let Some(plan) = cfg
        .providers
        .get("codex")
        .filter(|p| p.api == Api::Responses)
    else {
        return openai_error(
            StatusCode::NOT_FOUND,
            "mmate: no ChatGPT sign-in of Codex's to list models from (or `sources.codex` is off)",
        );
    };
    if let Some(message) = crate::auth::missing_key("codex", plan) {
        return openai_error(StatusCode::UNAUTHORIZED, &format!("mmate: {message}"));
    }
    let env = |n: &str| crate::auth::env(n);
    let credential = |n: &str| crate::auth::api_key(n);
    let headers = crate::upstream::headers(client, None, plan, &env, &credential);
    let mut record = Record::new(app, &Method::GET, "/v1/models", None);
    record.harness = Some("codex");
    record.target = "codex".into();
    app.forward(
        record,
        plan.url(&format!("/models?{query}")),
        Method::GET,
        headers,
        reqwest::Body::default(),
    )
    .await
}

/// The models as OpenAI lists them, or the one asked for.
fn chat_models(cfg: &Config, id: Option<&str>) -> Response<Body> {
    let object = |handle: &str, owner: &str| json!({ "id": handle, "object": "model", "created": 0, "owned_by": owner });
    let Some(id) = id else {
        let models: Vec<Value> = cfg
            .models
            .iter()
            .map(|(handle, m)| object(handle, &m.provider))
            .collect();
        return json_response(StatusCode::OK, &json!({ "object": "list", "data": models }));
    };
    // A client may encode the slashes of a handle.
    let id = id.replace("%2F", "/").replace("%2f", "/");
    match cfg.resolve(&id) {
        Some(r) => json_response(StatusCode::OK, &object(r.handle, r.provider_name)),
        None => openai_error(
            StatusCode::NOT_FOUND,
            &format!("mmate: {}", cfg.no_model(&id)),
        ),
    }
}

async fn read_body(body: Body) -> Result<Bytes, Response<Body>> {
    axum::body::to_bytes(body, MAX_BODY).await.map_err(|e| {
        error_response(
            StatusCode::BAD_REQUEST,
            &format!("cannot read request body: {e}"),
        )
    })
}

/// Answers a request. `parsed` is the body of a model call that was read already, and then `req`'s own is not: parsing
/// it again takes milliseconds on a long conversation.
async fn serve(
    State(app): State<Arc<App>>,
    req: Request<Body>,
    parsed: Option<Value>,
) -> Response<Body> {
    let path = req.uri().path().to_string();
    // A Responses client (Codex, the ChatGPT app) asks for a configured model.
    if req.method() == Method::POST && matches!(path.as_str(), "/v1/responses" | "/responses") {
        return responses_call(app, req).await;
    }
    // Through the proxy to api.anthropic.com, these are Anthropic's to answer.
    if req.uri().host() != Some("api.anthropic.com") {
        // Google's Gemini API, which `agy` speaks. All of it: passed on, the request would take its key to Anthropic.
        if path == "/v1beta" || path.starts_with("/v1beta/") {
            return gemini_call(app, req).await;
        }
        let bare = path.trim_end_matches('/');
        // Every method: a browser's preflight must not be passed on to Anthropic, which might allow it.
        if matches!(bare, "/v1/chat/completions" | "/chat/completions") {
            return completions_call(app, req).await;
        }
        // OpenAI's paths that Anthropic has none of: passed on, they would take the client's key there. By segment,
        // so that a doubled or trailing slash does not let one through.
        let mut segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        if segments.first() == Some(&"v1") {
            segments.remove(0);
        }
        if matches!(
            segments.first(),
            Some(
                &("embeddings" | "completions" | "moderations" | "audio" | "images" | "responses")
            )
        ) || segments.windows(2).any(|w| w == ["chat", "completions"])
        {
            return openai_error(
                StatusCode::NOT_FOUND,
                "mmate: not served here; POST /v1/chat/completions or /v1/responses",
            );
        }
    }
    // A chat client lists and reads the models. One that speaks to Anthropic (through the proxy, or with its
    // version header) gets Anthropic's, and Codex, which names its own version, its own catalog.
    if req.method() == Method::GET
        && !from_anthropics_client(&req)
        && let Some(rest) = path
            .strip_prefix("/v1/models")
            .or_else(|| path.strip_prefix("/models"))
        && (rest.is_empty() || rest.starts_with('/'))
    {
        return match req.uri().query() {
            // Asked for when mmate gave Codex no catalog, as in `native` mode. Passed on to Anthropic it failed, and
            // took any key Codex sent with it.
            Some(query) if rest.is_empty() && query.contains("client_version") => {
                codex_models(&app, query, req.headers()).await
            }
            _ => chat_models(&app.cfg(), rest.strip_prefix('/')),
        };
    }
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();

    match path.as_str() {
        "/__healthz" => {
            return json_response(
                StatusCode::OK,
                // `mmate run` asks for `profiles`: a source build's version says nothing about its age.
                &json!({ "ok": true, "pid": std::process::id(), "version": env!("CARGO_PKG_VERSION"), "profiles": true }),
            );
        }
        // For `mmate status`. Apart from the health check, whose reply must stay small: the shim
        // reads only 4 KiB of it.
        "/__limit" => {
            let query = req.uri().query().unwrap_or_default();
            return json_response(StatusCode::OK, &app.limits.status(query, now_ms() / 1000));
        }
        "/__register" => {
            // A session's shim holds this open for its lifetime: open registrations are live
            // sessions, and a crashed shim unregisters itself when the kernel closes the socket.
            let clients = app.clients.clone();
            clients.fetch_add(1, Ordering::SeqCst);
            let mut retired = app.retire.subscribe();
            let body = Body::from_stream(futures_util::stream::once(async move {
                let _unregister = Unregister(clients);
                let _ = retired.changed().await;
                // Abort, not end: a clean end-of-body leaves the keep-alive socket open and the
                // session's register thread blocked in read until this process exits, far past the
                // successor's idle exit. An aborted read makes it reconnect at once.
                Err::<Bytes, _>(std::io::Error::new(
                    std::io::ErrorKind::ConnectionAborted,
                    "router retiring",
                ))
            }));
            return Response::new(body);
        }
        // `POST` only: under a name in `listen.allowedHosts` a browser does not mark a page's image or link.
        "/__refresh" if req.method() == Method::POST => {
            // Reads opencode and every provider's model list now (the band's Refresh button, `mmate
            // refresh`), then answers with what was found. The file, not the loaded config: the
            // band may have just switched opencode on or off.
            let cfg = Config::load(&crate::config::default_config_path())
                .map(Arc::new)
                .unwrap_or_else(|_| app.cfg());
            app.reload((*cfg).clone());
            let mut opencode = false;
            let mut changed = false;
            if let Some(command) = crate::opencode::command(&cfg) {
                match crate::opencode::sync(&app, &command).await {
                    Ok(c) => {
                        opencode = true;
                        changed = c;
                    }
                    Err(e) => {
                        return json_response(
                            StatusCode::BAD_GATEWAY,
                            &json!({ "ok": false, "error": e }),
                        );
                    }
                }
            }
            let providers = crate::discover::sync(&app, true).await;
            changed |= providers.iter().any(|p| p.changed);
            return json_response(
                StatusCode::OK,
                &json!({
                    "ok": true,
                    "opencode": opencode,
                    "changed": changed,
                    "providers": providers.iter().map(|p| p.to_json()).collect::<Vec<_>>(),
                }),
            );
        }
        "/__models" => {
            let models: Vec<Value> = app
                .cfg()
                .models
                .iter()
                .map(|(handle, m)| crate::harness::vscode::describe(handle, m))
                .collect();
            return json_response(StatusCode::OK, &Value::Array(models));
        }
        // Which model suits which job in VS Code (completions, the Ask agent, subagents...): what the
        // extension's settings helper applies.
        "/__vscode/plan" => {
            let cfg = app.cfg();
            let plan = json!({
                "roles": crate::harness::vscode::roles(&cfg),
                "models": cfg.models.iter().map(|(h, m)| crate::harness::vscode::describe(h, m)).collect::<Vec<_>>(),
                "settings": crate::harness::vscode::settings(&cfg).iter().map(|s| json!({ "key": s.key, "label": s.label, "detail": s.detail, "value": s.value })).collect::<Vec<_>>(),
            });
            return json_response(StatusCode::OK, &plan);
        }
        "/__complete" if req.method() == Method::POST => return complete_call(app, req).await,
        "/__edit" if req.method() == Method::POST => return edit_call(app, req).await,
        _ => {}
    }

    let counting = path == "/v1/messages/count_tokens";
    let is_model_call = is_model_call(req.method(), &path);
    let (parts, body) = req.into_parts();
    let cfg = app.cfg();
    let anthropic_url = format!("{}{}{}", cfg.harnesses.claude.anthropic, path, query);

    if !is_model_call {
        // Claude Code posts conversations to other paths under `/v1/messages/` too: its review of a subagent's work
        // (`evaluate_safeguards`) holds all the subagent read and did. Anthropic gets those of Claude models only.
        let beside = parts.method == Method::POST && path.starts_with("/v1/messages/");
        let body = if beside {
            let bytes = match read_body(body).await {
                Ok(bytes) => bytes,
                Err(response) => return response,
            };
            let parsed = serde_json::from_slice::<Value>(&bytes).ok();
            let session = claude_session(&parts.headers);
            let profile = parts.extensions.get();
            if !bytes.is_empty()
                && of_a_users_model(&app, parsed.as_ref(), session.as_deref(), profile)
            {
                // Not audited: with no reply to show, it would count as a failed request in `mmate status`.
                return error_response(
                    StatusCode::NOT_FOUND,
                    "not a Claude model's, so not sent to Anthropic",
                );
            }
            reqwest::Body::from(bytes)
        } else {
            reqwest::Body::wrap_stream(body.into_data_stream())
        };
        let record = Record::new(&app, &parts.method, &path, None);
        return app
            .forward(
                record,
                anthropic_url,
                parts.method,
                passthrough_headers(&parts.headers),
                body,
            )
            .await;
    }

    let mut parsed: Value = match parsed {
        Some(parsed) => parsed,
        None => {
            let bytes = match read_body(body).await {
                Ok(b) => b,
                Err(response) => return response,
            };
            match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(_) => {
                    return error_response(StatusCode::BAD_REQUEST, "request body is not JSON");
                }
            }
        }
    };
    let model = parsed
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_string);
    // Claude Code may keep the conversation in a thread on Anthropic's side and send only the new
    // messages (`continue`). A model of the user's has no such thread, so this answers as Anthropic does
    // for one it lost, and Claude Code sends the whole conversation. Not audited: the resend is.
    let profile = parts.extensions.get::<Profile>();
    let own = to_own_model(&cfg, &parsed, profile);
    if !counting && threadless(&cfg, &path, &parsed, profile) {
        return thread_not_found("mmate: this model has no thread, send the whole conversation");
    }
    let mut record = Record::new(&app, &parts.method, &path, model.clone());
    record.harness = harness_of(&parts.headers, false);
    // `agy`'s own model name, which the request no longer holds.
    if let Some(FromGemini(asked)) = parts.extensions.get() {
        record.harness = Some("agy");
        record.model = Some(asked.clone());
    }
    record.moves = parts.extensions.get::<limit::Moves>().is_some();
    record.session = claude_session(&parts.headers);
    record.effort = parsed["output_config"]["effort"]
        .as_str()
        .map(str::to_string);
    let decided = parts.extensions.get::<stuck::Decided>();
    record.stuck = decided
        .is_some_and(|d| d.0.swap(false, Ordering::SeqCst))
        .then_some("stronger");
    // Every agent's requests count, judged or not: what one schedules fires in the main one.
    let judged = record
        .session
        .clone()
        .filter(|_| !counting && cfg.harnesses.claude.auto_mode.is_some());
    if let Some(session) = &judged {
        app.scheduled.read(session, &parsed["messages"]);
    }
    // Claude's replies name the threads and the calls the next requests only refer to.
    let asked = model.clone().unwrap_or_default();
    let stuck_key = cfg.harnesses.claude.stuck.as_ref().filter(|_| !counting);
    let stuck_key = stuck_key.and_then(|_| stuck::key(&parts.headers));
    // Not in `native` mode, which asks for Claude alone: nothing of the conversation goes to another model.
    if !counting
        && record.harness == Some("claude")
        && cfg.harnesses.claude.claim_check.is_some()
        && cfg.audit_path().is_some()
        && claims::classed_as_a_turn(&parts.headers)
        && mode_of(crate::mode::session_of(&parsed).as_deref(), profile)
            != crate::mode::Mode::Native
    {
        record.claim = claims::watch(&app.threads, &parsed, !own);
    }
    let to_claude = |mut record: Record, parsed: &mut Value| {
        record
            .dropped
            .extend(crate::translate::for_anthropic(parsed));
        record.watch = stuck::Watch::new(
            stuck_key
                .clone()
                .map(|key| (app.stuck.clone(), key, asked.clone())),
            judged.clone().map(|s| (app.scheduled.clone(), s)),
        );
        let bytes = Bytes::from(serde_json::to_vec(parsed).expect("json value"));
        let headers = passthrough_headers(&parts.headers);
        // Claude is a provider too: `mmate debug replay` needs the requests it answered.
        if !counting {
            dump_request(
                &app,
                &mut record,
                None,
                &anthropic_url,
                &headers,
                &bytes,
                None,
            );
        }
        app.forward(
            record,
            anthropic_url.clone(),
            parts.method.clone(),
            headers,
            reqwest::Body::from(bytes),
        )
    };

    // Sent here by `fallbackToNative`, after the alias's own model failed.
    if let Some(ToClaude { model, why }) = parts.extensions.get() {
        parsed["model"] = json!(model);
        record.model = Some(model.clone());
        record.error = Some(why.clone());
        return to_claude(record, &mut parsed).await;
    }
    // Delegate ids stand for a configured model, or for Claude when the session chose that.
    let handle = match route(&cfg, &parsed, profile) {
        Route::Native(claude) => {
            if let Some(claude) = claude {
                parsed["model"] = Value::String(claude.clone());
                record.model = Some(claude);
            }
            return to_claude(record, &mut parsed).await;
        }
        Route::Tap { handle, .. } => handle,
    };
    let Some(mut r) = cfg.resolve(&handle) else {
        // Claude's own models go to Claude; anything else is a model name with a typo in it, which
        // Anthropic would only answer with an unrelated auth error.
        if handle.is_empty() || handle.starts_with("claude-") {
            return to_claude(record, &mut parsed).await;
        }
        let message = cfg.no_model(&handle);
        record.target = "-".into(); // nothing was sent to any provider
        record.status = 404;
        record.error = Some(message.clone());
        return error_response(StatusCode::NOT_FOUND, &message);
    };
    let mut handle = handle;
    debug_tail(&app, &parsed);
    if let Some(other) = image_stand_in(&cfg, &r, &parsed) {
        handle = other.handle.to_string();
        r = other;
    }
    record.target = r.provider_name.to_string();
    record.upstream_model = Some(r.model.id.clone());
    record.timeout = r.model.timeout_seconds;
    record.handle = Some(handle.clone());
    if r.model.id.contains("claude")
        && let Some(session) = &record.session
    {
        app.claude_ids.lock().unwrap().insert(session.clone());
    }
    let env = |n: &str| crate::auth::env(n);
    let credential = |n: &str| crate::auth::api_key(n);
    // Asked without renewing a login: the key is read (and renewed if need be) once, below.
    if let Some(message) = crate::auth::missing_key(r.provider_name, r.provider) {
        record.status = 401;
        record.error = Some(message.clone());
        return error_response(StatusCode::UNAUTHORIZED, &message);
    }

    if !counting {
        let gaps = crate::translate::gaps(&parsed, r.provider.api, r.provider.cache_control);
        // What the translation of another API's request already left out, or refuses.
        let client = parts.extensions.get::<Gaps>().cloned().unwrap_or_default();
        if let Some(why) = client.refused.or(gaps.refused) {
            record.status = 400;
            record.error = Some(why.clone());
            return error_response(StatusCode::BAD_REQUEST, &why);
        }
        record.dropped = gaps.dropped;
        record.dropped.extend(client.dropped);
        if parts.extensions.get::<FromGemini>().is_some() && effort_lost(&parsed, &r) {
            record.dropped.push("reasoning_effort");
        }
    }
    // `agy` always asks for 65,536 tokens, which a provider may refuse when nothing says its model writes that many.
    if parts.extensions.get::<FromGemini>().is_some()
        && r.model.max_output.is_none()
        && parsed["max_tokens"].as_u64() > Some(DEFAULT_MAX_TOKENS)
    {
        parsed["max_tokens"] = json!(DEFAULT_MAX_TOKENS);
    }
    if crate::upstream::reads_as_claude(r.provider, r.model) {
        record
            .dropped
            .extend(crate::translate::for_anthropic(&mut parsed));
    }
    // A chat client's audio: a translated request carries it, the Messages API has no block for it.
    if r.provider.api == Api::Messages && crate::translate::drop_audio(&mut parsed) {
        record.dropped.push("audio");
    }
    if let Some(FromChat(Some(refusal))) = parts.extensions.get() {
        record.refusal = Some(refusal.clone());
        record.dropped_if_accepted.push("documents");
    }
    // After the check above: what the router marks was not the client's, so a provider that takes none logs nothing.
    // The VS Code extension marks nothing either. Its chats are streamed; its completions and next edits are not, and
    // would pay to write a cache that the next keystroke does not read.
    let vscode_chat = record.harness == Some("vscode") && parsed["stream"] == true;
    if vscode_chat || parts.extensions.get::<Unmarked>().is_some() {
        crate::upstream::mark_cache(&r, &mut parsed);
    }
    if counting && (r.provider.api.translated() || r.provider.count_tokens == CountTokens::Local) {
        let p = crate::upstream::prepare(&r, &parsed, &parts.headers, &env, &credential, true);
        record.status = 200;
        return json_response(
            StatusCode::OK,
            &json!({ "input_tokens": p.body.to_string().len().div_ceil(4) }),
        );
    }
    let p = crate::upstream::prepare(&r, &parsed, &parts.headers, &env, &credential, counting);
    record.upstream_effort = p.body["reasoning_effort"]
        .as_str()
        .or(p.body["output_config"]["effort"].as_str())
        .or(p.body["generationConfig"]["thinkingConfig"]["thinkingLevel"].as_str())
        .map(str::to_string);
    if p.api.translated() {
        // The chat path rebuilds the request, so `safeguards` never reaches the upstream:
        // the review happens here, in the reply.
        let session = record.session.as_deref();
        let guard = guard_for(&app, &parsed, stuck::key(&parts.headers), session);
        let chat = parts.extensions.get::<FromChat>().is_some();
        return chat_call(&app, record, &r, p, (&parsed, &parts.headers), guard, chat).await;
    }
    let mut p = p;
    // `none` goes to a Claude as `off`: with none to send, it runs at its default effort.
    if parsed["output_config"]["effort"] == "none"
        && crate::upstream::claude_version(&r.model.id).is_some()
        && r.model.reasoning.as_ref().is_none_or(|rs| rs.off.is_none())
    {
        record.dropped.push("reasoning_effort");
    }
    // Asked of the body as it goes, after the config's `body` and `drop`.
    if parts.extensions.get::<Summarized>().is_some()
        && !crate::upstream::show_thinking(&r, &parsed, &mut p.body)
    {
        record.dropped.push("reasoning summary");
    }
    let plain = serde_json::to_vec(&p.body).expect("json value");
    dump_request(
        &app,
        &mut record,
        Some(r.provider),
        &p.url,
        &p.headers,
        &plain,
        (!counting).then_some((&parsed, &parts.headers)),
    );
    // A provider that was not sent `safeguards` may not answer with verdicts, whatever it was asked (ADR 0050).
    let unasked = !verdicts::asked(&p);
    if unasked {
        // What the router has to read is asked for uncompressed.
        let identity = HeaderValue::from_static("identity");
        p.headers.insert("accept-encoding", identity);
    }
    let out = Bytes::from(crate::upstream::encode(r.provider, &mut p.headers, plain));

    if counting {
        let estimate = json!({ "input_tokens": out.len().div_ceil(4) });
        let auto = r.provider.count_tokens == CountTokens::Auto;
        let limit = app.first_byte_limit(r.provider_name, r.model.timeout_seconds);
        let sent = app.client.post(&p.url).headers(p.headers).body(out).send();
        return match tokio::time::timeout(limit, sent).await {
            Ok(Ok(res)) if auto && !res.status().is_success() => {
                record.status = 200;
                json_response(StatusCode::OK, &estimate)
            }
            Ok(Ok(res)) if unasked => verdicts::relay(app.clone(), res, record, None, false).await,
            Ok(Ok(res)) => relay(res, record),
            Ok(Err(e)) if auto => {
                record.status = 200;
                record.error = Some(crate::upstream::why(&e));
                json_response(StatusCode::OK, &estimate)
            }
            Ok(Err(e)) => {
                let why = crate::upstream::why(&e);
                record.status = 502;
                record.error = Some(why.clone());
                error_response(
                    StatusCode::BAD_GATEWAY,
                    &format!("{} unreachable: {why}", r.provider_name),
                )
            }
            Err(_) if auto => {
                record.status = 200;
                record.error = Some(format!("no count within {} s", limit.as_secs()));
                json_response(StatusCode::OK, &estimate)
            }
            Err(_) => timed_out(record, limit),
        };
    }
    if unasked {
        let session = record.session.as_deref();
        let guard = guard_for(&app, &parsed, stuck::key(&parts.headers), session);
        let streaming = parsed["stream"] == true;
        let to = app.clone();
        let reply = |res, record| verdicts::relay(to, res, record, guard, streaming);
        let body = reqwest::Body::from(out);
        return app
            .forward_to(record, p.url, parts.method, p.headers, body, reply)
            .await;
    }
    app.forward(
        record,
        p.url,
        parts.method,
        p.headers,
        reqwest::Body::from(out),
    )
    .await
}

fn openai_error(status: StatusCode, message: &str) -> Response<Body> {
    json_response(
        status,
        &json!({ "error": { "message": message, "type": "invalid_request_error", "code": status.as_u16().to_string() } }),
    )
}

/// What a model answers to a request in the Anthropic API, as text, through the router's own path (so credentials,
/// translation, fallbacks and the audit log apply). An error comes back as the response to give.
async fn model_text(
    app: &Arc<App>,
    headers: &HeaderMap,
    model: &str,
    mut body: Value,
) -> Result<String, Response<Body>> {
    let remembered = app.no_temperature.lock().is_ok_and(|s| s.contains(model));
    if remembered {
        body.as_object_mut().map(|o| o.remove("temperature"));
    }
    for attempt in 0..2 {
        let mut inner = Request::builder().method(Method::POST).uri("/v1/messages");
        for (k, v) in headers {
            if k != "host" && k != "content-length" && k != "content-type" {
                inner = inner.header(k, v);
            }
        }
        let inner = inner
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        let res = Box::pin(handle(State(app.clone()), inner)).await;
        let (head, out) = res.into_parts();
        let bytes = axum::body::to_bytes(out, MAX_BODY)
            .await
            .unwrap_or_default();
        let reply: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if head.status.is_success() {
            return Ok(reply["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect());
        }
        // The inner reply already says "mmate: ..."; `error_response` adds it once more.
        let message = reply["error"]["message"]
            .as_str()
            .map(|m| m.strip_prefix("mmate: ").unwrap_or(m))
            .unwrap_or("the model failed");
        // A model that refuses `temperature` is asked again without it, once, and remembered.
        if attempt == 0 && message.contains("temperature") && body.get("temperature").is_some() {
            if let Ok(mut set) = app.no_temperature.lock() {
                set.insert(model.to_string());
            }
            body.as_object_mut().map(|o| o.remove("temperature"));
            continue;
        }
        return Err(error_response(head.status, message));
    }
    unreachable!("the second attempt returns")
}

/// A next edit suggestion for an editor (`crate::edit`): the lines the model predicts the user will change next.
async fn edit_call(app: Arc<App>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                &format!("cannot read the request body: {e}"),
            );
        }
    };
    let ask: crate::edit::Request = match serde_json::from_slice(&bytes) {
        Ok(a) => a,
        Err(e) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                &format!("not an edit request: {e}"),
            );
        }
    };
    let cfg = app.cfg();
    let mut roles = crate::harness::vscode::roles(&cfg);
    let Some(model) = ask
        .model
        .clone()
        .and_then(|m| cfg.canonical(&m).map(str::to_string))
        .or_else(|| roles.remove("nextEdit"))
        .or_else(|| roles.remove("completions"))
    else {
        return error_response(
            StatusCode::NOT_FOUND,
            "no model to predict edits with: see `mmate models`",
        );
    };
    // The same request, as the editor sent it, is the same answer.
    let key = format!("edit|{model}|{}", String::from_utf8_lossy(&bytes));
    if let Some(cached) = app.completions.get(&key) {
        let edits: Value = serde_json::from_str(&cached).unwrap_or(Value::Null);
        return json_response(
            StatusCode::OK,
            &json!({ "edits": edits, "model": model, "cached": true }),
        );
    }
    let text = match model_text(
        &app,
        &parts.headers,
        &model,
        crate::edit::body(&ask, &model),
    )
    .await
    {
        Ok(t) => t,
        Err(res) => return res,
    };
    let edits = serde_json::to_value(crate::edit::edits(&text, &ask)).unwrap_or(Value::Null);
    app.completions.put(key, edits.to_string());
    json_response(
        StatusCode::OK,
        &json!({ "edits": edits, "model": model, "cached": false }),
    )
}

/// An inline completion for an editor (`crate::complete`): the model's answer to "what goes at the cursor".
async fn complete_call(app: Arc<App>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                &format!("cannot read the request body: {e}"),
            );
        }
    };
    let ask: crate::complete::Request = match serde_json::from_slice(&bytes) {
        Ok(a) => a,
        Err(e) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                &format!("not a completion request: {e}"),
            );
        }
    };
    let cfg = app.cfg();
    let Some(model) = ask
        .model
        .clone()
        .and_then(|m| cfg.canonical(&m).map(str::to_string))
        .or_else(|| crate::harness::vscode::roles(&cfg).remove("completions"))
    else {
        return error_response(
            StatusCode::NOT_FOUND,
            "no model to complete with: see `mmate models`",
        );
    };
    let key = crate::complete::Cache::key(&ask, &model);
    if let Some(text) = app.completions.get(&key) {
        return json_response(
            StatusCode::OK,
            &json!({ "text": text, "model": model, "cached": true }),
        );
    }
    let text = match model_text(
        &app,
        &parts.headers,
        &model,
        crate::complete::body(&ask, &model),
    )
    .await
    {
        Ok(t) => t,
        Err(res) => return res,
    };
    let text = crate::complete::clean(&text, &ask);
    app.completions.put(key, text.clone());
    json_response(
        StatusCode::OK,
        &json!({ "text": text, "model": model, "cached": false }),
    )
}

/// A request in the OpenAI Responses format, as Codex and the ChatGPT app send it. A provider that speaks
/// Responses gets it passed through with the config applied; any other gets it through the Anthropic path, and
/// the reply comes back as Responses events.
async fn responses_call(app: Arc<App>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                &format!("cannot read request body: {e}"),
            );
        }
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return openai_error(StatusCode::BAD_REQUEST, "request body is not JSON");
    };
    let cfg = app.cfg();
    let Some(asked) = parsed["model"].as_str().map(str::to_string) else {
        return openai_error(StatusCode::BAD_REQUEST, "the request names no model");
    };
    // In native mode Codex's own model goes to its own login: the ChatGPT plan's `codex/<model>`, or the
    // OpenAI API with the key it signed in with. Otherwise a model Codex chose for itself may stand
    // for one of yours (`harnesses.codex.models`).
    let native = crate::mode::effective(
        "codex",
        crate::upstream::session_of(&parts.headers, Some(&parsed)).as_deref(),
    ) == crate::mode::Mode::Native;
    let login = crate::chatgpt::Own::new(&asked);
    let own = || login.resolve(&cfg);
    if native {
        let Some(own) = own() else {
            let why = format!(
                "mmate: Codex is in native mode, which needs a 'codex login' that has '{asked}'"
            );
            return openai_error(StatusCode::NOT_FOUND, &why);
        };
        return responses_answer_either(&app, &parts, &parsed, &asked, &own, None).await;
    }
    let mapped = cfg.harnesses.codex.models.get(&asked);
    let model = mapped.unwrap_or(&asked);
    let Some(first) = cfg.resolve(model) else {
        let why = format!("mmate: {}", cfg.no_model(model));
        return openai_error(StatusCode::NOT_FOUND, &why);
    };
    let chain = chain_of(&first);
    // Images decide which model answers (`imageModel`): translated to be read only when a model here has one.
    let sees = |m: &String| {
        cfg.resolve(m)
            .is_some_and(|r| r.model.image_model.is_some())
    };
    let seen = match chain.iter().any(sees) {
        true => crate::translate::codex::request(&parsed),
        false => Value::Null,
    };
    // Opt-in (`fallbackToNative`): Codex's own model answers for the one that stands in for it, by the rules of
    // `with_fallbacks`. With no login that can, or when it is a model of the list, the failure is the answer.
    let own = (mapped.is_some() && cfg.harnesses.codex.fallback_to_native)
        .then(own)
        .flatten()
        .filter(|own| {
            // A `models` entry may move the plan's own handle: then the two share it and are not one model.
            let listed = chain.iter().any(|m| {
                cfg.resolve(&answering(&cfg, m, &seen))
                    .is_some_and(|r| (own.handle, own.provider_name) == (r.handle, r.provider_name))
            });
            !listed && crate::auth::missing_key(own.provider_name, own.provider).is_none()
        });
    let cooled = own.as_ref().zip(app.all_cooling(&cfg, &chain, &seen));
    let (own, why) = match cooled {
        Some(cooled) => cooled,
        None => {
            let (to, parts_of, body, name) = (&app, &parts, &parsed, &asked);
            let asked_first = answering(&cfg, &chain[0], &seen);
            let res = in_turn(to, &cfg, &chain, &seen, move |r| async move {
                responses_answer_either(to, parts_of, body, name, &r, None).await
            })
            .await;
            let Some(own) = &own else {
                return res;
            };
            // `in_turn` notes the models of a list.
            let alone = chain.len() == 1;
            if alone {
                app.heard(&asked_first, &res);
            }
            let status = res.status();
            if !status.is_server_error() && !(alone && status == StatusCode::NOT_FOUND) {
                return res;
            }
            let who = res.headers().get("x-mmate-model");
            let who = who.and_then(|v| v.to_str().ok()).unwrap_or(&asked_first);
            (own, format!("{who} answered {}", status.as_u16()))
        }
    };
    let why = format!("{why}, fell back to {}", own.handle);
    let mut res = responses_answer_either(&app, &parts, &parsed, &asked, own, Some(why)).await;
    switch::say(&mut res, own.handle);
    res
}

/// [`responses_answer`] in a conversation that another model may have answered before. No provider reads another's
/// encrypted reasoning, a request that holds it is a 400, and no item says whose it is: a request refused for that is
/// sent once more without any.
async fn responses_answer_either(
    app: &Arc<App>,
    parts: &Parts,
    parsed: &Value,
    asked: &str,
    r: &Resolved<'_>,
    why: Option<String>,
) -> Response<Body> {
    let send = |bare| responses_answer(app, parts, parsed.clone(), asked, r, why.clone(), bare);
    let res = send(false).await;
    let refused = r.provider.api == Api::Responses && res.status() == StatusCode::BAD_REQUEST;
    if !refused || !crate::translate::codex::has_encrypted_reasoning(parsed) {
        return res;
    }
    // Reading the refusal ends it: its audit line comes before the next attempt's.
    let (head, body) = res.into_parts();
    let error = axum::body::to_bytes(body, MAX_BODY)
        .await
        .unwrap_or_default();
    if crate::translate::codex::unreadable_reasoning(&error) {
        return send(true).await;
    }
    Response::from_parts(head, Body::from(error))
}

/// The answer of one model to a Responses request for `asked`. `why` says what sent the request here instead of to
/// the model that stands for it, and `bare` leaves out all reasoning a Responses provider would get.
async fn responses_answer(
    app: &Arc<App>,
    parts: &Parts,
    mut parsed: Value,
    asked: &str,
    r: &Resolved<'_>,
    why: Option<String>,
    bare: bool,
) -> Response<Body> {
    let model = r.handle;
    parsed["model"] = json!(model);
    let streaming = parsed["stream"] == true;
    if r.provider.api == Api::Responses {
        let mut record = Record::new(app, &parts.method, "/v1/responses", Some(asked.into()));
        record.harness = harness_of(&parts.headers, true);
        record.target = r.provider_name.to_string();
        record.upstream_model = Some(r.model.id.clone());
        record.timeout = r.model.timeout_seconds;
        record.handle = Some(model.into());
        record.error = why;
        record.dropped = crate::translate::codex::only_its_own(&mut parsed, bare);
        let env = |n: &str| crate::auth::env(n);
        let credential = |n: &str| crate::auth::api_key(n);
        if let Some(message) = crate::auth::missing_key(r.provider_name, r.provider) {
            record.status = 401;
            record.error = Some(message.clone());
            return openai_error(StatusCode::UNAUTHORIZED, &format!("mmate: {message}"));
        }
        record.session = crate::upstream::session_of(&parts.headers, Some(&parsed));
        record.effort = parsed["reasoning"]["effort"].as_str().map(str::to_string);
        let mut p =
            crate::upstream::prepare_responses(r, parsed, &parts.headers, &env, &credential);
        record.upstream_effort = p.body["reasoning"]["effort"].as_str().map(str::to_string);
        let body =
            crate::upstream::encode(r.provider, &mut p.headers, p.body.to_string().into_bytes());
        // A provider that answered 2xx is relayed as it is: the reply has started, so nothing takes it over.
        // shortcut: a `response.failed` inside that stream is not fallen back from; hold it to the first token, as
        // `completions_forward` does, if a provider is seen to fail that way.
        let res = app
            .forward(
                record,
                p.url,
                Method::POST,
                p.headers,
                reqwest::Body::from(body),
            )
            .await;
        return retryable(res).await;
    }
    let mut anthropic = crate::translate::codex::request(&parsed);
    anthropic["stream"] = json!(streaming);
    let mut inner = Request::builder().method(Method::POST).uri("/v1/messages");
    for (k, v) in &parts.headers {
        if k != "host" && k != "content-length" && k != "content-type" {
            inner = inner.header(k, v);
        }
    }
    // A client with no session header (some Codex versions) still names its conversation in the body.
    if !parts.headers.contains_key("x-claude-code-session-id")
        && let Some(id) = crate::upstream::session_of(&parts.headers, Some(&parsed))
    {
        inner = inner.header("x-claude-code-session-id", id);
    }
    // The translation carries no tool OpenAI runs itself.
    let target = match r.provider.api {
        Api::Chat => "chat",
        Api::Gemini => "gemini",
        _ => "messages",
    };
    let left = crate::translate::codex::gaps(&parsed, target);
    // The reply's calls go back under the client's own names.
    let names = crate::translate::codex::Names::of(&parsed);
    let inner = inner
        .header("content-type", "application/json")
        .extension(left)
        .extension(Unmarked);
    let inner = match crate::translate::codex::wants_summary(&parsed) {
        true => inner.extension(Summarized),
        false => inner,
    }
    .body(Body::from(anthropic.to_string()))
    .expect("request");
    // Not `handle`, which would follow this model's own `fallback` list inside the one being followed.
    let res = retryable(Box::pin(serve(State(app.clone()), inner, None)).await).await;
    let (head, body) = res.into_parts();
    if !head.status.is_success() {
        let bytes = axum::body::to_bytes(body, MAX_BODY)
            .await
            .unwrap_or_default();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let mut res = openai_error(
            head.status,
            v["error"]["message"].as_str().unwrap_or("the model failed"),
        );
        for name in ["retry-after", "x-mmate-model"] {
            if let Some(v) = head.headers.get(name) {
                res.headers_mut().insert(name, v.clone());
            }
        }
        if head.extensions.get::<Slip>().is_some() {
            res.extensions_mut().insert(Slip);
        }
        return res;
    }
    if !streaming {
        let bytes = axum::body::to_bytes(body, MAX_BODY)
            .await
            .unwrap_or_default();
        return match serde_json::from_slice::<Value>(&bytes) {
            Ok(m) => {
                let mut out = crate::translate::codex::message(&m, &names);
                out["model"] = json!(model);
                json_response(StatusCode::OK, &out)
            }
            Err(_) => openai_error(StatusCode::BAD_GATEWAY, "the model sent no JSON"),
        };
    }
    use futures_util::StreamExt;
    let translator = Arc::new(Mutex::new(crate::translate::codex::Stream::new(
        model, names,
    )));
    let last = translator.clone();
    let chunks = body
        .into_data_stream()
        .map(move |c| c.map(|b| Bytes::from(translator.lock().unwrap().feed(&b))));
    let tail = futures_util::stream::once(async move {
        Ok::<Bytes, axum::Error>(Bytes::from(last.lock().unwrap().finish()))
    });
    event_stream(Body::from_stream(chunks.chain(tail)))
}

/// A chat program's request, translated, with the refusal of the attempt that held its PDFs, when this one does not.
#[derive(Clone)]
struct FromChat(Option<String>);

/// A request translated for a client that cannot mark it for Anthropic's prompt cache: the router does.
#[derive(Clone)]
struct Unmarked;

/// A request whose client asked for a summary of the model's reasoning, which a Claude gives only when told to.
#[derive(Clone)]
struct Summarized;

/// The output limit asked for an `agy` request when nothing says what its model takes: what Claude Code asks for, and
/// what the Codex and chat fronts send when their client gives none.
const DEFAULT_MAX_TOKENS: u64 = 32_000;

/// A request translated from a Gemini one, with the model name it asked for.
#[derive(Clone)]
struct FromGemini(String);

/// A Gemini `generateContent` call, as `agy` makes it: it goes through the Messages path, whatever the model's
/// provider speaks, and the reply comes back as Gemini's (ADR 0051).
async fn gemini_call(app: Arc<App>, req: Request<Body>) -> Response<Body> {
    use crate::translate::generate_content as gemini;
    let (parts, body) = req.into_parts();
    let fail = |status: StatusCode, message: &str| {
        let message = format!("mmate: {message}");
        json_response(status, &gemini::error(status.as_u16(), &message))
    };
    let call = parts
        .uri
        .path()
        .strip_prefix("/v1beta/models/")
        .and_then(|p| p.rsplit_once(':'))
        .filter(|(_, action)| matches!(*action, "generateContent" | "streamGenerateContent"));
    let Some((asked, action)) = call.filter(|_| parts.method == Method::POST) else {
        return fail(
            StatusCode::NOT_FOUND,
            "not served here; POST /v1beta/models/<model>:generateContent or :streamGenerateContent",
        );
    };
    let asked = crate::auth::unescape(asked);
    let streaming = action == "streamGenerateContent";
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY).await else {
        return fail(StatusCode::BAD_REQUEST, "cannot read the request body");
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return fail(StatusCode::BAD_REQUEST, "request body is not JSON");
    };
    let cfg = app.cfg();
    let settings = &cfg.harnesses.agy;
    let model = settings
        .models
        .get(&asked)
        .map(String::as_str)
        // `agy` asks for Gemini models of its own: for a subagent, or with no `--model`. A provider's model with
        // the same upstream id does not take them: only a handle of that very name does.
        .or_else(|| match asked.starts_with("gemini-") {
            true => cfg
                .canonical(&asked)
                .or_else(|| cfg.default_for(settings.model.as_ref())),
            false => cfg.resolve(&asked).map(|r| r.handle),
        });
    let Some(r) = model.and_then(|m| cfg.resolve(m)) else {
        return fail(
            StatusCode::NOT_FOUND,
            &cfg.no_model(model.unwrap_or(&asked)),
        );
    };
    let (name, thoughts) = (r.handle.to_string(), gemini::wants_thoughts(&parsed));
    let (mut anthropic, left) = gemini::request(&parsed, r.provider.api);
    anthropic["model"] = json!(name);
    anthropic["stream"] = json!(streaming);
    let mut inner = Request::builder().method(Method::POST).uri("/v1/messages");
    for (k, v) in &parts.headers {
        // The client's key is this router's stand-in, not a provider's.
        if !matches!(
            k.as_str(),
            "host" | "content-length" | "content-type" | "x-goog-api-key" | "x-goog-api-client"
        ) {
            inner = inner.header(k, v);
        }
    }
    let inner = inner
        .header("content-type", "application/json")
        .extension(left)
        .extension(Unmarked)
        .extension(FromGemini(asked));
    let inner = match thoughts {
        true => inner.extension(Summarized),
        false => inner,
    }
    .body(Body::from(anthropic.to_string()))
    .expect("request");
    let res = Box::pin(handle(State(app.clone()), inner)).await;
    let (head, body) = res.into_parts();
    if !head.status.is_success() {
        let bytes = axum::body::to_bytes(body, MAX_BODY)
            .await
            .unwrap_or_default();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        // Google's clients retry a 503, not Anthropic's 529.
        let status = match head.status.as_u16() {
            529 => StatusCode::SERVICE_UNAVAILABLE,
            _ => head.status,
        };
        let message = v["error"]["message"].as_str().unwrap_or("the model failed");
        let mut res = json_response(status, &gemini::error(status.as_u16(), message));
        for name in ["retry-after", "x-mmate-model"] {
            if let Some(v) = head.headers.get(name) {
                res.headers_mut().insert(name, v.clone());
            }
        }
        return res;
    }
    if !streaming {
        let bytes = axum::body::to_bytes(body, MAX_BODY)
            .await
            .unwrap_or_default();
        return match serde_json::from_slice::<Value>(&bytes) {
            Ok(m) => json_response(StatusCode::OK, &gemini::message(&m, &name, thoughts)),
            Err(_) => fail(StatusCode::BAD_GATEWAY, "the model sent no JSON"),
        };
    }
    use futures_util::StreamExt;
    let translator = Arc::new(Mutex::new(gemini::Stream::new(&name, thoughts)));
    let last = translator.clone();
    // `agy` takes a stream that only stops for a whole answer: every end without `message_stop` is said.
    let chunks = body.into_data_stream().map(move |chunk| {
        let mut translator = translator.lock().unwrap();
        Ok::<Bytes, axum::Error>(Bytes::from(match chunk {
            Ok(bytes) => translator.feed(&bytes),
            Err(_) => translator.finish(),
        }))
    });
    let tail = futures_util::stream::once(async move {
        Ok::<Bytes, axum::Error>(Bytes::from(last.lock().unwrap().finish()))
    });
    event_stream(Body::from_stream(chunks.chain(tail)))
}

/// A chat client (Opensky and the like) asks for a configured model. A chat provider is sent the request as
/// it is, with the model's quirks; every other model answers through the Messages path (ADR 0037).
async fn completions_call(app: Arc<App>, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    if parts.method != Method::POST {
        return openai_error(
            StatusCode::METHOD_NOT_ALLOWED,
            "mmate: POST a chat completion here",
        );
    }
    // A web page is refused before this (ADR 0039). An extension without permissions is not, and can post `text/plain`
    // without asking first. JSON makes the browser ask, and the answer above is never yes.
    let json = parts
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if !json {
        return openai_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "mmate: send the request as application/json",
        );
    }
    let bytes = match axum::body::to_bytes(body, MAX_BODY).await {
        Ok(b) => b,
        Err(e) => {
            return openai_error(
                StatusCode::BAD_REQUEST,
                &format!("cannot read request body: {e}"),
            );
        }
    };
    let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
        return openai_error(StatusCode::BAD_REQUEST, "request body is not JSON");
    };
    let cfg = app.cfg();
    let Some(asked) = parsed["model"].as_str() else {
        return openai_error(StatusCode::BAD_REQUEST, "the request names no model");
    };
    let Some(first) = cfg.resolve(asked) else {
        let why = format!("mmate: {}", cfg.no_model(asked));
        return openai_error(StatusCode::NOT_FOUND, &why);
    };
    let (to, parts, body) = (&app, &parts, &parsed);
    in_turn(to, &cfg, &chain_of(&first), body, move |r| async move {
        if r.provider.api == Api::Chat {
            completions_forward(to, parts, &r, body, asked).await
        } else {
            completions_pivot(to, parts, &r, body).await
        }
    })
    .await
}

/// Whether a chunk of a chat stream says something: the first one often carries the role alone.
fn chat_token(chunk: &[u8]) -> bool {
    let said = |v: &Value| match v {
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => false,
    };
    String::from_utf8_lossy(chunk)
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
        .any(|v| {
            v["choices"].as_array().into_iter().flatten().any(|c| {
                c["delta"]
                    .as_object()
                    // MiniMax names the speaker in the chunk that carries the role.
                    .is_some_and(|d| {
                        d.iter()
                            .any(|(k, v)| !matches!(k.as_str(), "role" | "name") && said(v))
                    })
            })
        })
}

/// The error a chat reply carries in place of an answer: the whole body, or a `data:` line of a stream.
fn chat_failure(read: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(read);
    std::iter::once(&*text)
        .chain(text.lines().filter_map(|l| l.strip_prefix("data:")))
        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
        .find_map(|v| crate::translate::chat::failure(&v))
        .map(|e| {
            e["error"]["message"]
                .as_str()
                .unwrap_or("the model failed")
                .chars()
                .take(400)
                .collect()
        })
}

/// The request of a chat client, sent to a chat provider.
async fn completions_forward(
    app: &Arc<App>,
    parts: &Parts,
    r: &crate::config::Resolved<'_>,
    body: &Value,
    asked: &str,
) -> Response<Body> {
    let mut record = Record::new(
        app,
        &parts.method,
        "/v1/chat/completions",
        Some(asked.into()),
    );
    record.harness = harness_of(&parts.headers, false);
    record.target = r.provider_name.to_string();
    record.upstream_model = Some(r.model.id.clone());
    record.timeout = r.model.timeout_seconds;
    record.handle = Some(r.handle.to_string());
    record.effort = body["reasoning_effort"].as_str().map(str::to_string);
    record.session = crate::upstream::session_of(&parts.headers, Some(body));
    let env = |n: &str| crate::auth::env(n);
    let credential = |n: &str| crate::auth::api_key(n);
    if let Some(message) = crate::auth::missing_key(r.provider_name, r.provider) {
        record.status = 401;
        record.error = Some(message.clone());
        return openai_error(StatusCode::UNAUTHORIZED, &format!("mmate: {message}"));
    }
    let p = crate::upstream::prepare_chat(r, body, &parts.headers, &env, &credential);
    record.upstream_effort = p.body["reasoning_effort"].as_str().map(str::to_string);
    let mut plain = serde_json::to_vec(&p.body).expect("json value");
    dump_request(
        app,
        &mut record,
        Some(r.provider),
        &p.url,
        &p.headers,
        &plain,
        None,
    );
    let limit = app.first_byte_limit(r.provider_name, r.model.timeout_seconds);
    let deadline = tokio::time::Instant::now() + limit;
    // The program sends its history again every turn, so a provider that refuses audio or a file in it would refuse
    // every later turn too: the request goes again without them, the model told they were there.
    // shortcut: not remembered, so such a request is sent twice each turn (up to six times when it holds audio, PDFs
    // and other files); remember it per model if the audit log shows many.
    let mut ladder = Ladder::new();
    let mut left_out = vec![];
    let res = loop {
        let mut headers = p.headers.clone();
        let out = crate::upstream::encode(r.provider, &mut headers, std::mem::take(&mut plain));
        let sent = app.client.post(&p.url).headers(headers).body(out).send();
        let res = match tokio::time::timeout_at(deadline, sent).await {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => {
                let why = crate::upstream::why(&e);
                record.status = 502;
                record.error = Some(why.clone());
                return openai_error(
                    StatusCode::BAD_GATEWAY,
                    &format!("mmate: {} unreachable: {why}", r.provider_name),
                );
            }
            Err(_) => return timed_out(record, limit),
        };
        let status = res.status();
        if status.is_success() {
            // Only now is it known that what was left out is what the provider refused.
            record.dropped.extend(left_out);
            break res;
        }
        let headers = res.headers().clone();
        let bytes = error_body(res, deadline, &mut record).await;
        let said = String::from_utf8_lossy(&bytes);
        // Past the deadline a retry could only time out, and the refusal's status would be lost to a 504.
        let next = (tokio::time::Instant::now() < deadline)
            .then(|| ladder.next(status, &said, true, &p.body, crate::translate::drop_files))
            .flatten();
        // Read to be judged, any other error goes on as it came, so a fallback still takes a 500.
        let Some((without, lost)) = next else {
            let mut refusal = axum::http::Response::new(bytes);
            *refusal.status_mut() = status;
            *refusal.headers_mut() = headers;
            break reqwest::Response::from(refusal);
        };
        record.refusal = Some(refusal_of(status.as_u16(), &bytes));
        left_out = lost;
        plain = serde_json::to_vec(&without).expect("json value");
    };
    let status = res.status();
    if !status.is_success() {
        return retryable(relay(res, record)).await;
    }
    let mut headers = res.headers().clone();
    strip_hop_by_hop(&mut headers);
    // Without a length the reply is read to its end, as in `relay`.
    headers.remove("content-length");
    record.status = status.as_u16();
    // A provider can accept a request and then say it failed. Read until it says something, or for a reply that is
    // not streamed, all of it: nothing has gone to the client, so the failure can still be a status a fallback takes.
    use futures_util::StreamExt;
    let streaming = body["stream"] == true;
    let mut chunks = res.bytes_stream().boxed();
    let failed = |b: &[u8]| streaming && chat_failure(b).is_some();
    let token = |b: &[u8]| streaming && chat_token(b);
    let (held, said) = match until_first_token(&mut chunks, deadline, token, failed).await {
        None => return timed_out(record, limit),
        Some(Err(e)) => return dropped_connection(record, r.provider_name, &e),
        Some(Ok(read)) => read,
    };
    if said {
        record.ttfb_ms = Some(record.started.elapsed().as_millis());
    } else if let Some(why) = chat_failure(&held.concat()) {
        record.status = 502;
        record.error = Some(why.clone());
        return openai_error(StatusCode::BAD_GATEWAY, &why);
    }
    let mut response = Response::new(Body::from_stream(Tracked {
        late: None,
        inner: Box::pin(futures_util::stream::iter(held.into_iter().map(Ok)).chain(chunks)),
        record,
        scan: Default::default(),
        judge: Default::default(),
    }));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

/// Takes the sampling settings a refusal names out of a request, and says which.
fn strip_sampling(body: &mut Value, refusal: &str) -> Vec<&'static str> {
    ["temperature", "top_p", "top_k"]
        .into_iter()
        .filter(|k| {
            refusal.contains(k) && body.as_object_mut().is_some_and(|o| o.remove(*k).is_some())
        })
        .collect()
}

/// Whether the effort of a request translated from another API cannot reach `r`, so it is logged as dropped.
fn effort_lost(anthropic: &Value, r: &crate::config::Resolved) -> bool {
    match anthropic["output_config"]["effort"].as_str() {
        // No way to turn reasoning off.
        Some("off") => r.model.reasoning.as_ref().is_none_or(|rs| rs.off.is_none()),
        // With no reasoning setup, only the Messages API is sent one.
        Some(_) => r.provider.api != Api::Messages && r.model.reasoning.is_none(),
        None => false,
    }
}

/// The request of a chat client for a model on another API: asked of the router as an Anthropic one, and the
/// reply turned back into a chat completion.
async fn completions_pivot(
    app: &Arc<App>,
    parts: &Parts,
    r: &crate::config::Resolved<'_>,
    body: &Value,
) -> Response<Body> {
    let (mut anthropic, mut dropped) = match crate::translate::completions::request(body) {
        Ok(translated) => translated,
        Err(why) => return openai_error(StatusCode::BAD_REQUEST, &format!("mmate: {why}")),
    };
    anthropic["model"] = json!(r.handle);
    let streaming = body["stream"] == true;
    anthropic["stream"] = json!(streaming);
    if effort_lost(&anthropic, r) {
        dropped.push("reasoning_effort");
    }
    let mut headers = parts.headers.clone();
    headers.remove("content-length");
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    // A chat client may name its conversation in the body only, and providers route by session. Not as Claude
    // Code's header, which would make this request look like Claude Code's.
    if !headers.contains_key("x-session-id")
        && let Some(id) = crate::upstream::session_of(&parts.headers, Some(body))
        && let Ok(id) = HeaderValue::from_str(&id)
    {
        headers.insert("x-session-id", id);
    }
    let mut refused = None;
    let reply = loop {
        let mut inner = Request::builder()
            .method(Method::POST)
            .uri("/v1/messages")
            .extension(Gaps {
                dropped: dropped.clone(),
                ..Default::default()
            })
            .extension(Unmarked)
            .extension(FromChat(refused.clone()))
            .body(Body::from(anthropic.to_string()))
            .expect("request");
        *inner.headers_mut() = headers.clone();
        let res = retryable(Box::pin(serve(State(app.clone()), inner, None)).await).await;
        let (head, reply) = res.into_parts();
        if head.status.is_success() {
            break reply;
        }
        let bytes = axum::body::to_bytes(reply, MAX_BODY)
            .await
            .unwrap_or_default();
        // The provider's error whatever its shape, as `chat_call` reads it.
        let v = crate::translate::chat::error(head.status.as_u16(), &bytes);
        let message = v["error"]["message"]
            .as_str()
            .filter(|m| !m.is_empty())
            .unwrap_or("the model failed");
        // A sampling setting the model refuses is left off and the request sent again. Not remembered: the refusal
        // may be about this request's value (a `temperature` above 1, or one beside `top_p`).
        if head.status == StatusCode::BAD_REQUEST {
            let left = strip_sampling(&mut anthropic, message);
            if !left.is_empty() {
                dropped.extend(left);
                continue;
            }
        }
        // A `messages` provider is sent the PDF as it is, and one that takes none (DeepSeek's) would refuse every
        // later turn too: the request goes again with a note. The other APIs do this in `chat_call`.
        if r.provider.api == Api::Messages
            && may_refuse_attachments(head.status, &String::from_utf8_lossy(&bytes), true)
            && crate::translate::unfold_documents(&mut anthropic, Api::Messages, false)
                .contains(&"documents")
        {
            refused = Some(refusal_of(head.status.as_u16(), &bytes));
            continue;
        }
        let mut res = openai_error(head.status, message);
        if let Some(wait) = head.headers.get("retry-after") {
            res.headers_mut().insert("retry-after", wait.clone());
        }
        if head.extensions.get::<Slip>().is_some() {
            res.extensions_mut().insert(Slip);
        }
        return res;
    };
    let created = now_ms() / 1000;
    if !streaming {
        let bytes = axum::body::to_bytes(reply, MAX_BODY)
            .await
            .unwrap_or_default();
        return match serde_json::from_slice::<Value>(&bytes) {
            Ok(m) => json_response(
                StatusCode::OK,
                &crate::translate::completions::message(&m, r.handle, created),
            ),
            Err(_) => openai_error(StatusCode::BAD_GATEWAY, "the model sent no JSON"),
        };
    }
    use futures_util::StreamExt;
    let translator = Arc::new(Mutex::new(crate::translate::completions::Stream::new(
        r.handle,
        created,
        body["stream_options"]["include_usage"] == true,
    )));
    let last = translator.clone();
    let chunks = reply
        .into_data_stream()
        .map(move |c| c.map(|b| Bytes::from(translator.lock().unwrap().feed(&b))));
    let tail = futures_util::stream::once(async move {
        Ok::<Bytes, axum::Error>(Bytes::from(last.lock().unwrap().finish()))
    });
    event_stream(Body::from_stream(chunks.chain(tail)))
}

/// A reply of server-sent events that the router made.
fn event_stream(body: Body) -> Response<Body> {
    let mut response = Response::new(body);
    response.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-cache"));
    response
}

/// The reply stream of a translated model: chat completions, Responses or Gemini.
enum Translator {
    Chat(crate::translate::chat::Stream),
    Responses(crate::translate::responses::Stream),
    Gemini(crate::translate::gemini::Stream),
}

impl Translator {
    fn new(api: Api, model: &str, hold: bool, offered: Vec<Value>) -> Translator {
        match api {
            Api::Responses => Translator::Responses(
                crate::translate::responses::Stream::new(model, hold).offering(offered),
            ),
            Api::Gemini => Translator::Gemini(
                crate::translate::gemini::Stream::new(model, hold).offering(offered),
            ),
            _ => {
                Translator::Chat(crate::translate::chat::Stream::new(model, hold).offering(offered))
            }
        }
    }
    fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Translator::Chat(s) => s.feed(bytes),
            Translator::Responses(s) => s.feed(bytes),
            Translator::Gemini(s) => s.feed(bytes),
        }
    }
    fn host(&self) -> Option<String> {
        match self {
            Translator::Chat(s) => s.host(),
            Translator::Responses(_) | Translator::Gemini(_) => None,
        }
    }
    fn pending(&self) -> Vec<crate::translate::chat::PendingCall> {
        match self {
            Translator::Chat(s) => s.pending(),
            Translator::Responses(s) => s.pending(),
            Translator::Gemini(s) => s.pending(),
        }
    }
    fn finish(&mut self) -> Vec<u8> {
        match self {
            Translator::Chat(s) => s.finish(),
            Translator::Responses(s) => s.finish(),
            Translator::Gemini(s) => s.finish(),
        }
    }
    fn finish_with(&mut self, safeguards: &Value) -> Vec<u8> {
        match self {
            Translator::Chat(s) => s.finish_with(safeguards),
            Translator::Responses(s) => s.finish_with(safeguards),
            Translator::Gemini(s) => s.finish_with(safeguards),
        }
    }
}

/// Whether a refusal says the conversation is longer than the model takes, in words Claude Code 2.1.358 was seen to
/// compact on, or to ask for less output on. It goes to the harness as it came: Claude Code leaves the files out of the
/// summary request, and would never learn of it if they were left out here. Other words are not enough for it, even
/// about length: it only shows them, on every turn. Nor is Anthropic's "prompt is too long: N tokens > M": there it
/// keeps the files in the summary request, so a file that is too large would fail every turn. A `chat` program compacts
/// on more words.
fn overflowed(said: &str, chat: bool) -> bool {
    let said = said.to_ascii_lowercase();
    let claude_code = [
        "maximum context length",     // OpenAI's Chat Completions, vLLM, OpenRouter
        "exceeds the context window", // OpenAI's Responses
        "input token count",          // Gemini
        "available context size",     // llama.cpp
        "maximum prompt length",      // xAI
        "exceeded model token limit", // Moonshot
        "range of input length",      // Alibaba
        "reduce the length of the messages", // Groq
        "input is too long",          // Amazon Bedrock
        "exceed context limit",       // Anthropic, of the input and `max_tokens` together
        "context window exceeds limit", // MiniMax
        "prompt exceeds max length",  // z.ai
        "longer than the model's context length", // Novita
        "context_length_exceeded",    // OpenAI's code
    ];
    // In doubt a chat program gets the refusal as it came, as it mostly did before these retries. With the words above,
    // these cover the overflow wordings of opencode's `provider-error.ts`, but not its bare `exceeds the limit of N`: a
    // file that is too big can be told that too.
    let chat_programs = [
        "prompt is too long", // Anthropic
        "prompt too long",    // z.ai
        "prompt 超长",        // z.ai
        "prompt token count", // GitHub Copilot
        "context length",
        "context limit",
        "context size",
        "context window",
        "context_window",
        "input length",
        "input limit",
        "input tokens exceeds maximum length",
        "max_new_tokens",
        "more than max tokens allowed",
        "token limit",
        "too many tokens",
    ];
    claude_code
        .iter()
        .chain(chat_programs.iter().filter(|_| chat))
        .any(|words| said.contains(words))
}

/// Whether a refusal may be over the audio or a file a request holds, so it is worth sending without: a refusal of the
/// request itself, or a 404 or 500 that speaks of them. OpenRouter answers 404 ("No endpoints found that support input
/// audio", or "file input") and llama.cpp 500 for audio ("audio input is not supported"). Never one that says the
/// conversation is too long: that is the harness's to mend.
fn may_refuse_attachments(status: StatusCode, said: &str, chat: bool) -> bool {
    !overflowed(said, chat)
        && match status.as_u16() {
            400 | 413 | 415 | 422 => true,
            404 | 500 => said.to_ascii_lowercase().contains("audio") || speaks_of_files(said),
            _ => false,
        }
}

/// OpenRouter's words for a model with no endpoint that takes files.
fn speaks_of_files(said: &str) -> bool {
    said.to_ascii_lowercase().contains("file input")
}

/// What a refused request goes again without, in turn, so that none costs another where the provider takes it. Each
/// step is whether the audio goes, and which files: none, those that are no PDF (`Some(false)`), or all of them.
struct Ladder {
    steps: std::array::IntoIter<(bool, Option<bool>), 5>,
    files_may_go: bool,
}

impl Ladder {
    fn new() -> Ladder {
        Ladder {
            steps: [
                (true, None),
                (false, Some(false)),
                (false, Some(true)),
                (true, Some(false)),
                (true, Some(true)),
            ]
            .into_iter(),
            files_may_go: false,
        }
    }

    /// The next request to try after this refusal and what it leaves out, for the audit log. A step counts only when
    /// the request holds all it leaves out. None when the refusal is not over attachments, or no step is left.
    fn next(
        &mut self,
        status: StatusCode,
        said: &str,
        chat: bool,
        request: &Value,
        drop_files: impl Fn(&mut Value, bool) -> bool,
    ) -> Option<(Value, Vec<&'static str>)> {
        if !may_refuse_attachments(status, said, chat) {
            return None;
        }
        // A 404 or 500 counts for what it says, so one about audio alone never costs a file.
        self.files_may_go |= !matches!(status.as_u16(), 404 | 500) || speaks_of_files(said);
        let files_may_go = self.files_may_go;
        self.steps.find_map(|(audio, files)| {
            if files.is_some() && !files_may_go {
                return None;
            }
            let mut without = request.clone();
            let mut lost = vec![];
            if audio {
                crate::translate::drop_audio(&mut without).then(|| lost.push("audio"))?;
            }
            if let Some(all) = files {
                let other = drop_files(&mut without, false);
                if other {
                    lost.push("files");
                }
                // A step for all of them needs a PDF: without one it would repeat the step before.
                let pdfs = all && drop_files(&mut without, true);
                if pdfs {
                    lost.push("documents");
                }
                (if all { pdfs } else { other }).then_some(())?;
            }
            Some((without, lost))
        })
    }
}

/// What the audit log keeps of a refusal: its status and what kind of error it was. Never its message, which may quote
/// the conversation back, and the log holds none of that.
fn refusal_of(status: u16, body: &[u8]) -> String {
    let body: Value = serde_json::from_slice(body).unwrap_or_default();
    // vLLM's older errors have no `error` object around these.
    let error = body.get("error").filter(|e| e.is_object()).unwrap_or(&body);
    let mut out = status.to_string();
    for key in ["type", "status", "code", "param"] {
        let value = match &error[key] {
            Value::String(s) => s.chars().take(64).collect(),
            Value::Number(n) => n.to_string(),
            _ => continue,
        };
        out += &format!(" {key}={value}");
    }
    out
}

/// Takes out of a translated request the reasoning its provider's refusal says it cannot read. False when the
/// refusal is not that, or nothing was there to take out.
fn forget_reasoning(api: Api, request: &mut Value, refusal: &str) -> bool {
    use crate::translate::{codex, gemini};
    match api {
        Api::Responses => {
            codex::unreadable_reasoning(refusal.as_bytes())
                && !codex::only_its_own(request, true).is_empty()
        }
        Api::Gemini => gemini::unreadable_signature(refusal) && gemini::unsign(request),
        _ => false,
    }
}

/// A model served through a translated API: the request is translated on the way out and the
/// reply on the way back, so Claude Code sees an Anthropic upstream.
async fn chat_call(
    app: &Arc<App>,
    mut record: Record,
    r: &Resolved<'_>,
    p: crate::upstream::Prepared,
    asked: (&Value, &HeaderMap),
    guard: Option<Guard>,
    chat: bool,
) -> Response<Body> {
    let id = &r.model.id;
    let streaming = asked.0["stream"] == true;
    let offered = crate::translate::callable_tools(asked.0);
    // `dump_request` looks too, but a long conversation is not worth serializing for nothing.
    if debug_dir_when_on(app).is_some() {
        dump_request(
            app,
            &mut record,
            Some(r.provider),
            &p.url,
            &p.headers,
            p.body.to_string().as_bytes(),
            Some(asked),
        );
    }
    let mut request = p.body;
    // What not every chat provider takes, the likelier refusal first. On a 400 or 422 one is left out and the request
    // sent again: the one the refusal names (OpenAI's o-series names `parallel_tool_calls`), else the first still
    // there, since not every refusal says (Gemini speaks of a "response mime type").
    // shortcut: not remembered, so each such request is sent twice (up to six times with a PDF the provider refuses
    // too); remember it per model if the audit log shows many.
    const OPTIONAL: [(&str, &str); 2] = [
        ("response_format", "output_config.format"),
        ("parallel_tool_calls", "disable_parallel_tool_use"),
    ];
    let mut left_out = vec![];
    let mut ladder = Ladder::new();
    let limit = app.first_byte_limit(r.provider_name, r.model.timeout_seconds);
    let deadline = tokio::time::Instant::now() + limit;
    let res = loop {
        let mut headers = p.headers.clone();
        let body =
            crate::upstream::encode(r.provider, &mut headers, request.to_string().into_bytes());
        let sent = app.client.post(&p.url).headers(headers).body(body).send();
        let res = match tokio::time::timeout_at(deadline, sent).await {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => {
                let why = crate::upstream::why(&e);
                record.status = 502;
                record.error = Some(why.clone());
                return error_response(
                    StatusCode::BAD_GATEWAY,
                    &format!("{} unreachable: {why}", r.provider_name),
                );
            }
            Err(_) => return timed_out(record, limit),
        };
        let status = res.status();
        if status.is_success() {
            // Only now is it known that what was left out is what the provider refused.
            record.dropped.extend(left_out);
            break res;
        }
        let wait = res.headers().get("retry-after").cloned();
        let bytes = error_body(res, deadline, &mut record).await;
        let said = String::from_utf8_lossy(&bytes);
        // Reasoning another model, provider or account signed is unreadable here, and the history is sent again every
        // turn: the request goes without it. Not remembered, so each later turn is sent twice.
        // Past the deadline a retry could only time out, and the refusal's status would be lost to a 504.
        let again = tokio::time::Instant::now() < deadline;
        if again
            && status == StatusCode::BAD_REQUEST
            && forget_reasoning(p.api, &mut request, &said)
        {
            record.refusal = Some(refusal_of(status.as_u16(), &bytes));
            left_out.push("another model's thinking");
            continue;
        }
        // A conversation that is too long is not for mmate to mend: the harness shortens it.
        let long = overflowed(&said, chat);
        let optional = OPTIONAL
            .iter()
            .filter(|_| {
                again && p.api == Api::Chat && !long && matches!(status.as_u16(), 400 | 422)
            })
            .filter(|(f, _)| request.get(*f).is_some())
            .min_by_key(|(f, _)| !said.contains(f));
        // A provider that takes no files or audio would refuse every later turn too, since the history is sent again:
        // the request goes without them, the model told they were there. Its refusal may not name them (Ollama:
        // "invalid message format"), so any refusal of the request itself counts.
        if again
            && (optional.is_none() || said.contains("file"))
            && let Some((without, lost)) =
                ladder.next(status, &said, chat, asked.0, |body, pdfs| {
                    // Any other file is a note already.
                    pdfs && crate::translate::unfold_documents(body, p.api, false)
                        .contains(&"documents")
                })
        {
            let env = |n: &str| crate::auth::env(n);
            let credential = |n: &str| crate::auth::api_key(n);
            request = crate::upstream::prepare(r, &without, asked.1, &env, &credential, false).body;
            record.refusal = Some(refusal_of(status.as_u16(), &bytes));
            // What was left out before this may have been refused over the file, so it goes back in.
            left_out = lost;
            continue;
        }
        if let Some((field, name)) = optional
            && let Some(map) = request.as_object_mut()
        {
            map.remove(*field);
            left_out.push(*name);
            continue;
        }
        record.status = status.as_u16();
        // The refusal is what a dump is most often read for.
        if record.dump.is_some() {
            record.reply = bytes.to_vec();
        }
        let mut res = json_response(
            status,
            &crate::translate::chat::error(status.as_u16(), &bytes),
        );
        if let Some(wait) = wait {
            res.headers_mut().insert("retry-after", wait);
        }
        return res;
    };
    if !streaming {
        record.status = 200;
        // A reply that is not streamed has no first token to wait for: the whole of it has `timeoutSeconds`.
        let bytes = match tokio::time::timeout_at(deadline, res.bytes()).await {
            Ok(bytes) => bytes.unwrap_or_default(),
            Err(_) => return timed_out(record, limit),
        };
        record.bytes = bytes.len() as u64;
        // Why the model stopped: a call in its text is only made from a reply it finished.
        let mut finish = None;
        // The Responses API is always streamed upstream: the finished message is the stream's last event.
        let parsed = if p.api == Api::Gemini {
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(v) => match crate::translate::gemini::response(&v, id) {
                    Ok((message, said)) => {
                        record.usage = crate::usage::Tokens::of(&message);
                        finish = Some(said.to_string());
                        Ok(message)
                    }
                    Err(e) => {
                        let status = if e["error"]["type"] == "overloaded_error" {
                            529
                        } else {
                            502
                        };
                        record.status = status;
                        record.error = e["error"]["message"].as_str().map(str::to_string);
                        let status = StatusCode::from_u16(status).expect("a status");
                        let mut res = json_response(status, &e);
                        mark_slip(&mut res, &e);
                        return res;
                    }
                },
                Err(e) => Err(e),
            }
        } else if p.api == Api::Responses {
            match crate::translate::responses::completed(&String::from_utf8_lossy(&bytes)) {
                Ok(v) => {
                    record.usage = crate::usage::Tokens::of(&v);
                    finish = Some(crate::translate::responses::finish(&v).to_string());
                    Ok(crate::translate::responses::response(&v, id))
                }
                Err(e) => {
                    record.status = 502;
                    record.error = e["error"]["message"].as_str().map(str::to_string);
                    return json_response(StatusCode::BAD_GATEWAY, &e);
                }
            }
        } else {
            record.usage = crate::usage::Tokens::of_json(&bytes);
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(v) => match crate::translate::chat::failure(&v) {
                    Some(e) => {
                        record.status = 502;
                        record.error = e["error"]["message"].as_str().map(str::to_string);
                        return json_response(StatusCode::BAD_GATEWAY, &e);
                    }
                    None => {
                        record.host = crate::translate::chat::host_of(&v);
                        finish = v["choices"][0]["finish_reason"]
                            .as_str()
                            .filter(|f| !f.is_empty())
                            .map(str::to_string);
                        Ok(crate::translate::chat::response(&v, id))
                    }
                },
                Err(e) => Err(e),
            }
        };
        let parsed = parsed.map(|mut message| {
            crate::translate::textcall::recover(&mut message, &offered, finish.as_deref());
            crate::translate::restore_names(&mut message, &offered);
            message
        });
        return match parsed {
            Ok(message)
                if message["content"].as_array().is_some_and(|c| {
                    let text: String = c.iter().filter_map(|b| b["text"].as_str()).collect();
                    c.iter().all(|b| b["type"] != "tool_use")
                        && crate::translate::chat::left_a_call(&text, &offered)
                }) =>
            {
                // 529 is Anthropic's "overloaded": the harness retries it.
                record.status = 529;
                record.error = Some(LEAKED.into());
                let mut res = json_response(
                    StatusCode::from_u16(529).expect("a status"),
                    &json!({ "type": "error", "error": { "type": "overloaded_error", "message": LEAKED } }),
                );
                res.extensions_mut().insert(Slip);
                res
            }
            Ok(mut message) => {
                if let Some(g) = &guard {
                    let calls = crate::translate::chat::tool_uses_of(&message);
                    let (results, failed) =
                        classifier::review(&app.cfg(), &g.classifier, &g.context, &g.texts, &calls)
                            .await;
                    message["safeguard_results"] = results;
                    record.judge = failed;
                }
                // `mmate debug replay` and the claim check read the reply back; a streamed one is caught as it passes.
                if record.dump.is_some() || record.claim.is_some() {
                    record.reply = message.to_string().into_bytes();
                }
                json_response(StatusCode::OK, &message)
            }
            Err(e) => {
                let message = format!("{} sent no JSON: {e}", r.provider_name);
                record.status = 502;
                record.error = Some(message.clone());
                error_response(StatusCode::BAD_GATEWAY, &message)
            }
        };
    }
    use futures_util::StreamExt;
    let hold = guard.is_some();
    let translator = Arc::new(Mutex::new(Translator::new(p.api, id, hold, offered)));
    let (live, last) = (translator.clone(), translator.clone());
    let mut chunks = Box::pin(
        res.bytes_stream()
            .map(move |c| c.map(|b| Bytes::from(live.lock().unwrap().feed(&b)))),
    );
    // Held until its first token, so `timeoutSeconds` covers the wait for it. An error event ends the wait too:
    // nothing will come after it.
    let failed = |b: &[u8]| b.windows(12).any(|w| w == b"event: error");
    // A ping says a call written as text is streaming, held back until it is whole.
    let said = |b: &[u8]| carries_token(b) || b.windows(11).any(|w| w == b"event: ping");
    let (mut held, token) = match until_first_token(&mut chunks, deadline, said, failed).await {
        None => return timed_out(record, limit),
        Some(Err(e)) => return dropped_connection(record, r.provider_name, &e),
        Some(Ok(read)) => read,
    };
    record.host = translator.lock().unwrap().host();
    if !token {
        // No token came: the stream ended, or failed. What it ends with says which: an error is an error
        // status, nothing sent yet, which a `fallback` takes over.
        held.push(Bytes::from(translator.lock().unwrap().finish()));
        if let Some(e) = failed_before_a_token(&held) {
            record.status = 502;
            record.error = e["error"]["message"]
                .as_str()
                .map(|m| m.chars().take(400).collect());
            let mut res = json_response(StatusCode::BAD_GATEWAY, &e);
            mark_slip(&mut res, &e);
            return res;
        }
    }
    let chunks = futures_util::stream::iter(held.into_iter().map(Ok)).chain(chunks);
    // The two tails share one type only as boxed futures, which `Once` then streams either way.
    type Tail = futures_util::future::BoxFuture<'static, Result<Bytes, reqwest::Error>>;
    let judge: Arc<Mutex<Vec<String>>> = Default::default();
    let tail = match guard {
        // The tail waits for the verdicts: Claude Code reads them in the final `message_delta`.
        Some(g) => {
            let app = app.clone();
            let judge = judge.clone();
            let fut: Tail = Box::pin(async move {
                let calls = last.lock().unwrap().pending();
                let (results, failed) =
                    classifier::review(&app.cfg(), &g.classifier, &g.context, &g.texts, &calls)
                        .await;
                *judge.lock().unwrap() = failed;
                Ok(Bytes::from(last.lock().unwrap().finish_with(&results)))
            });
            futures_util::stream::once(fut)
        }
        None => {
            let fut: Tail = Box::pin(async move { Ok(Bytes::from(last.lock().unwrap().finish())) });
            futures_util::stream::once(fut)
        }
    };
    record.status = 200;
    let body = Body::from_stream(Tracked {
        late: None,
        inner: Box::pin(chunks.chain(tail)),
        record,
        scan: Default::default(),
        judge,
    });
    let mut response = Response::new(body);
    response.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-cache"));
    response
}

pub fn app(cfg: Config) -> (Router, Arc<App>) {
    serve_with(Arc::new(App::new(cfg)))
}

fn serve_with(state: Arc<App>) -> (Router, Arc<App>) {
    let handler =
        |state: State<Arc<App>>, req: Request<Body>| mode::once_per_request(handle(state, req));
    (
        Router::new().fallback(handler).with_state(state.clone()),
        state,
    )
}

/// Reloads the config whenever the file at `path` changes, or what it takes from Codex's files does: a sign-in, or
/// the account's model list (checked every `every`). A file that no longer parses is reported once and ignored: the
/// router keeps serving the config it has.
pub async fn watch_config(app: Arc<App>, path: std::path::PathBuf, every: Duration) {
    let [auth, models] = crate::chatgpt::files();
    let stamps = || {
        [&path, &auth, &models].map(|file| {
            std::fs::metadata(file)
                .ok()
                .map(|m| (m.modified().ok(), m.len()))
        })
    };
    let mut seen = stamps();
    let mut last = seen;
    let mut said = String::new();
    loop {
        tokio::time::sleep(every).await;
        let now = stamps();
        let writing = now[2] != last[2];
        last = now;
        let edited = now[0] != seen[0];
        // A model list caught half way says nothing yet: look again next time. One left that way holds up no edit
        // and no sign-out.
        if now == seen || (!crate::chatgpt::list_whole() && (writing || now[..2] == seen[..2])) {
            continue;
        }
        let loaded = Config::load(&path);
        // Written while it was read: read it again next time.
        if stamps() != now {
            continue;
        }
        seen = now;
        match loaded {
            // Codex also writes its files for a new token, and to note when it last asked for the list.
            // After an error, whatever loads is new: it may hold an edit that did not load before.
            Ok(cfg) if !edited && said.is_empty() && cfg.codex_login == app.cfg().codex_login => {}
            Ok(cfg) => {
                said.clear();
                app.reload(cfg);
                eprintln!("mmate: reloaded {}", path.display());
            }
            // Codex writing again does not repeat what an edit already said.
            Err(e) if edited || e != said => {
                eprintln!("mmate: keeping the previous config, {e}");
                said = e;
            }
            Err(_) => {}
        }
    }
}

/// Binds the configured address and serves in the background.
pub async fn spawn(cfg: Config) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    spawn_with(cfg, matcher_from_env()).await
}

#[doc(hidden)]
/// `spawn` for a router that uses `proxy` (a URL, with the credentials it needs) except for the hosts in `no_proxy`,
/// as if they were in its environment: a test cannot set a variable for one router among its neighbours.
pub async fn spawn_behind(
    cfg: Config,
    proxy: &str,
    no_proxy: &str,
) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let matcher = Matcher::builder().all(proxy).no(no_proxy).build();
    spawn_with(cfg, matcher).await
}

async fn spawn_with(
    cfg: Config,
    proxy: Matcher,
) -> std::io::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener =
        tokio::net::TcpListener::bind((cfg.listen.host.as_str(), cfg.listen.port)).await?;
    let addr = listener.local_addr()?;
    let mut cfg = cfg;
    // Port 0 asks the kernel for a free one: record what it picked, so the router can call itself.
    cfg.listen.port = addr.port();
    let (router, _state) = serve_with(Arc::new(App::behind(cfg, proxy)));
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Ok((addr, handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_too_long_is_told_apart_from_a_file_that_is_refused() {
        for said in [
            "This model's maximum context length is 128000 tokens. However, your messages resulted in 200000 tokens.",
            "Your input exceeds the context window of this model. Please adjust your input and try again.",
            "The input token count exceeds the maximum number of tokens allowed (1048576).",
            "request (5000 tokens) exceeds the available context size (4096 tokens), try increasing it",
            "This model's maximum prompt length is 131072 but the request contains 140000 tokens.",
            "Invalid request: Your request exceeded model token limit: 8192 (requested: 9000)",
            "Range of input length should be [1, 129024]",
            "Please reduce the length of the messages or completion.",
            "Input is too long for requested model.",
            "input length and `max_tokens` exceed context limit: 188000 + 32000 > 200000",
            "invalid params, context window exceeds limit (2013)",
            "Prompt exceeds max length",
            "The input (130000 tokens) is longer than the model's context length (128000 tokens).",
            r#"{"error":{"code":"context_length_exceeded"}}"#,
        ] {
            assert!(overflowed(said, false), "{said}");
        }
        // A chat program compacts on these, Claude Code only shows them.
        for said in [
            "prompt token count of 130000 exceeds the limit of 128000",
            "Prompt too long",
            "Prompt 超长",
            "which is greater than the context length",
            "context window exceeded",
            // Claude Code keeps the files when it compacts on this one.
            "prompt is too long: 214000 tokens > 200000 maximum",
            "too large for the model's configured input limit",
            "the input exceeds the model's context limit",
            "you exceeded this model context window limit",
            r#"{"error":{"code":"model_context_window_exceeded"}}"#,
            "prompt has 9000 tokens, but the configured context size is 8192 tokens",
            "number of input tokens exceeds maximum length",
            "tokens in request more than max tokens allowed",
            "requested input length 9000 exceeds maximum input length 8192",
            "`inputs` tokens + `max_new_tokens` must be <= 8192",
            "too many tokens",
            "token limit exceeded",
        ] {
            assert!(overflowed(said, true) && !overflowed(said, false), "{said}");
        }
        for said in [
            "invalid message format",
            "No endpoint offers original file inputs for zero data retention requests.",
            "The file exceeds the maximum size of 50 MB.",
        ] {
            assert!(!overflowed(said, true), "{said}");
        }
    }

    #[test]
    fn the_audit_log_keeps_the_kind_of_a_refusal_and_none_of_its_words() {
        for (body, kept) in [
            (
                r#"{"error":{"message":"you sent: hi","type":"invalid_request_error","code":"unsupported_file","param":"messages.0"}}"#,
                "400 type=invalid_request_error code=unsupported_file param=messages.0",
            ),
            (
                r#"{"error":{"message":"you sent: hi","status":"INVALID_ARGUMENT","code":400}}"#,
                "400 status=INVALID_ARGUMENT code=400",
            ),
            (
                r#"{"object":"error","message":"input: hi","type":"BadRequestError","code":400}"#,
                "400 type=BadRequestError code=400",
            ),
            (r#"{"detail":"you sent: hi"}"#, "400"),
            ("you sent: hi", "400"),
        ] {
            assert_eq!(refusal_of(400, body.as_bytes()), kept, "{body}");
        }
    }

    #[test]
    fn every_translator_is_told_the_tools() {
        let tool = serde_json::json!({ "name": "ls", "input_schema": { "type": "object" } });
        let chat: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"<invoke name=\\\"ls\\\">\\n</invoke>\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let responses: &[u8] = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"<invoke name=\\\"ls\\\">\\n</invoke>\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n";
        let gemini: &[u8] = b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"<invoke name=\\\"ls\\\">\\n</invoke>\"}]},\"finishReason\":\"STOP\"}]}\n\n";
        for (api, reply) in [
            (Api::Chat, chat),
            (Api::Responses, responses),
            (Api::Gemini, gemini),
        ] {
            let mut t = Translator::new(api, "m", false, vec![tool.clone()]);
            let mut out = t.feed(reply);
            // Gemini sends no `[DONE]`: the end of the stream closes the reply.
            out.extend(t.finish());
            let out = String::from_utf8(out).unwrap();
            assert!(out.contains("\"stop_reason\":\"tool_use\""), "{out}");
        }
    }

    /// Claude Code takes one proxy for everything, `HTTPS_PROXY` before `HTTP_PROXY` before `ALL_PROXY`: with each alone
    /// and in pairs, the proxy it chose saw 12 requests and the other none (2.1.353).
    #[test]
    fn the_proxy_of_the_user_is_picked_as_claude_code_picks_it() {
        fn picked(vars: &'static [(&str, &str)]) -> Option<(&'static str, String)> {
            proxy_in_env(|k| {
                vars.iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, value)| value.to_string())
            })
        }
        let all = &[
            ("ALL_PROXY", "c"),
            ("HTTP_PROXY", "b"),
            ("HTTPS_PROXY", "a"),
        ];
        assert_eq!(picked(all), Some(("HTTPS_PROXY", "a".into())));
        assert_eq!(picked(&all[..2]), Some(("HTTP_PROXY", "b".into())));
        assert_eq!(picked(&all[..1]), Some(("ALL_PROXY", "c".into())));
        assert_eq!(
            picked(&[("https_proxy", " d ")]),
            Some(("https_proxy", "d".into()))
        );
        // An empty one is not a proxy: Claude Code goes on to the next.
        assert_eq!(
            picked(&[("HTTPS_PROXY", " "), ("HTTP_PROXY", "b")]),
            Some(("HTTP_PROXY", "b".into()))
        );
        assert_eq!(picked(&[]), None);
    }

    #[test]
    fn formats_iso_time() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_796_737_594_256), "2026-12-08T13:46:34.256Z");
    }

    #[test]
    fn speed_counts_only_the_time_after_the_first_byte_of_a_reply_long_enough_to_measure() {
        assert_eq!(tokens_per_sec(100, Some(500), 2500), Some(50.0));
        assert_eq!(tokens_per_sec(100, None, 2000), Some(50.0));
        // Too short to say anything.
        assert_eq!(tokens_per_sec(5, Some(100), 3000), None);
        assert_eq!(tokens_per_sec(100, Some(2900), 3000), None);
    }

    #[test]
    fn a_request_says_which_harness_sent_it() {
        let with = |pairs: &[(&'static str, &'static str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(*k, HeaderValue::from_static(v));
            }
            h
        };
        assert_eq!(harness_of(&with(&[]), true), Some("codex"));
        assert_eq!(
            harness_of(&with(&[("x-claude-code-session-id", "s")]), false),
            Some("claude")
        );
        // Codex's call to a Messages model carries a session header of the router's own.
        let translated = [
            ("x-claude-code-session-id", "s"),
            ("user-agent", "codex_cli_rs/1"),
        ];
        assert_eq!(harness_of(&with(&translated), false), Some("codex"));
        assert_eq!(
            harness_of(&with(&[("user-agent", "mmate-vscode")]), false),
            Some("vscode")
        );
        assert_eq!(
            harness_of(&with(&[("user-agent", "copilot/1.0")]), false),
            Some("copilot")
        );
        assert_eq!(harness_of(&with(&[("user-agent", "curl/8")]), false), None);
    }
}
