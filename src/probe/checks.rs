//! The battery: small requests that find what is odd about a model, and the config that fixes each finding.
//!
//! A check that fails tries the fixes that could cure it, asking again with each applied to a copy of the config,
//! and keeps the first that makes the same request pass. A fix that works is applied to what follows, so a later
//! check does not trip over what an earlier one found. What the config cannot fix is advice about the server.

use super::fix::Patch;
use super::fixtures::*;
use super::ladder::{self, GARBAGE};
use super::server::{self, Kind, Server};
use super::wire::{Block, Reply, Target};
use super::{DEFAULT_PROMPT, EffortArgs, Row};
use crate::config::{Api, Config, Reasoning};
use serde_json::{Value, json};
use std::future::Future;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// A fact, neither good nor bad.
    Info,
    /// Works, with a catch.
    Warn,
    Fail,
}

impl Status {
    pub fn word(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Info => "info",
            Status::Warn => "WARN",
            Status::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub group: &'static str,
    pub id: &'static str,
    pub status: Status,
    pub title: String,
    pub detail: Vec<String>,
    /// The config that cured it.
    pub fix: Option<Patch>,
    /// How it is known to work: asked again with it, or the server's own word.
    pub proof: String,
    /// What only the server can do.
    pub advice: Vec<String>,
}

impl Finding {
    pub fn new(
        group: &'static str,
        id: &'static str,
        status: Status,
        title: impl Into<String>,
    ) -> Finding {
        Finding {
            group,
            id,
            status,
            title: title.into(),
            detail: vec![],
            fix: None,
            proof: String::new(),
            advice: vec![],
        }
    }
    fn detail(mut self, line: impl Into<String>) -> Finding {
        self.detail.push(line.into());
        self
    }
    fn advice(mut self, line: impl Into<String>) -> Finding {
        self.advice.push(line.into());
        self
    }
    fn advices(mut self, lines: Vec<String>) -> Finding {
        self.advice.extend(lines);
        self
    }
    /// A fix that was tried: the request that failed passes with it.
    fn fixed(self, fix: Patch) -> Finding {
        self.fixed_by(fix, "tried: the same request passes")
    }
    /// A fix known another way, and how.
    fn fixed_by(mut self, fix: Patch, proof: impl Into<String>) -> Finding {
        self.fix = Some(fix);
        self.proof = proof.into();
        self
    }
}

/// What the battery reports as it goes.
pub enum Event<'a> {
    /// A check is about to start, and what it looks at.
    Start(&'a str),
    Done(&'a Finding),
}

pub struct Opts {
    /// Leave out what sends a lot of text or takes long.
    pub quick: bool,
    /// The most tokens of prompt to try.
    pub context: u64,
}

pub struct Report {
    pub handle: String,
    pub findings: Vec<Finding>,
    /// Every fix that worked, together.
    pub fix: Patch,
}

/// How each server turns on what a finding needs.
const TOOLS_ON: &[(Kind, &str)] = &[
    (
        Kind::LlamaCpp,
        "start `llama-server` with `--jinja` (and `--chat-template-file` with a template that has tools, when the model's own has none).",
    ),
    (
        Kind::Vllm,
        "start with `--enable-auto-tool-choice --tool-call-parser NAME`, the parser that matches the model: `hermes` for Qwen2.5 and QwQ, `qwen3_xml` (older: `qwen3_coder`) for Qwen3-Coder, `llama3_json` with a tool template, `mistral`, `deepseek_v3`, `glm45`, `kimi_k2`, `openai` for gpt-oss.",
    ),
    (
        Kind::Ollama,
        "use a model whose library page lists `tools`; a Modelfile whose template has `.Tools` also works.",
    ),
    (
        Kind::LmStudio,
        "use a model with the tool use badge; for others LM Studio injects a generic prompt, which is less reliable.",
    ),
];

const CONTEXT_UP: &[(Kind, &str)] = &[
    (
        Kind::Ollama,
        "set `OLLAMA_CONTEXT_LENGTH=65536` in the environment of the server process (not of your shell), or `PARAMETER num_ctx` in the Modelfile: the OpenAI endpoint cannot set it per request.",
    ),
    (
        Kind::LlamaCpp,
        "raise `-c`: it is divided among the `--parallel` slots.",
    ),
    (
        Kind::LmStudio,
        "load the model with a larger context length (its settings, or `lms load --context-length`).",
    ),
    (Kind::Vllm, "raise `--max-model-len`, if the memory allows."),
];

const PARALLEL_UP: &[(Kind, &str)] = &[
    (
        Kind::LlamaCpp,
        "`--parallel N`, and raise `-c` by the same factor: the context is split among the slots.",
    ),
    (Kind::Ollama, "set `OLLAMA_NUM_PARALLEL`."),
    (
        Kind::LmStudio,
        "turn on parallel requests in the server settings of a recent version.",
    ),
    (Kind::Vllm, "batches by itself: what is slow is the GPU."),
];

const CACHE_ON: &[(Kind, &str)] = &[
    (
        Kind::LlamaCpp,
        "prompt caching is on by default (`cache_prompt`); `--no-cache-prompt` or too few slots defeat it, and `--cache-reuse N` helps.",
    ),
    (
        Kind::Vllm,
        "prefix caching is on by default in recent versions; an older one needs `--enable-prefix-caching`, and `--no-enable-prefix-caching` turns it off.",
    ),
    (
        Kind::Ollama,
        "it keeps the prompt while the model stays loaded and nothing else uses its slot.",
    ),
    (
        Kind::LmStudio,
        "it keeps the prompt while the model stays loaded.",
    ),
];

const THINK_SPLIT: &[(Kind, &str)] = &[
    (
        Kind::LlamaCpp,
        "start with `--jinja --reasoning-format deepseek` (or `auto`).",
    ),
    (
        Kind::Vllm,
        "start with `--reasoning-parser NAME` (`qwen3`, `deepseek_r1`, `gpt_oss`, `glm45`...).",
    ),
    (
        Kind::Ollama,
        "use a version and model that support `think`: it then returns the reasoning apart.",
    ),
    (
        Kind::LmStudio,
        "turn on the reasoning section parsing in the model's settings.",
    ),
];

const TOOL_RESULTS: &[(Kind, &str)] = &[
    (
        Kind::LlamaCpp,
        "start with `--jinja`, so the model's own chat template, which knows tool results, is used.",
    ),
    (
        Kind::Vllm,
        "a chat template that has the `tool` role: `--chat-template` with one, or the model's own.",
    ),
    (
        Kind::Ollama,
        "the model's template must handle the `tool` role: a newer tag of it, or another model.",
    ),
    (
        Kind::LmStudio,
        "a model with the tool use badge handles it; others get a generic prompt.",
    ),
];

/// The effort levels providers use, lowest first: the ones tried next to those a model declares.
/// The one that switches thinking off is `off`'s business, not a level.
const LEVELS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];

/// A small task that is worth a moment's thought.
const LEVEL_TASK: &str = "How many integers from 10 to 99 have digits that sum to 9? Work it out, then answer with the count.";

const BASICS: &str = "Count from 1 to 20, separated by single spaces, and write nothing else.";

/// `declared` with `extra` levels put in by their usual weight: each before the first declared one above it.
fn ranked(mut declared: Vec<String>, extra: &[String]) -> Vec<String> {
    let rank = |l: &str| LEVELS.iter().position(|k| *k == l);
    for level in extra {
        let at = declared
            .iter()
            .position(|l| rank(l).zip(rank(level)).is_some_and(|(a, b)| a > b))
            .unwrap_or(declared.len());
        declared.insert(at, level.clone());
    }
    declared
}

fn secs(ms: u64) -> String {
    format!("{:.1} s", ms as f64 / 1000.0)
}

fn digits_after(text: &str, markers: &[&str]) -> Option<u64> {
    let low = text.to_lowercase();
    for m in markers {
        let Some(at) = low.find(m) else { continue };
        let rest = &low[at + m.len()..];
        let rest: String = rest.chars().take(40).collect();
        let mut n = String::new();
        let mut started = false;
        for c in rest.chars() {
            if c.is_ascii_digit() {
                n.push(c);
                started = true;
            } else if started && c == ',' {
                continue;
            } else if started {
                break;
            }
        }
        if let Ok(v) = n.parse() {
            return Some(v);
        }
    }
    None
}

/// A limit the provider names in its error: `(context window, largest completion)`.
fn limits_in(error: &str, raw: &str) -> (Option<u64>, Option<u64>) {
    let both = format!("{error} {raw}");
    let context = digits_after(
        &both,
        &[
            "maximum context length is",
            "maximum context length of",
            "context length of",
            "context window of",
            "context size of",
            "\"n_ctx\":",
            "n_ctx =",
            "max_model_len",
            "context length is",
        ],
    );
    let output = digits_after(
        &both,
        &[
            "supports at most",
            "must be less than or equal to",
            "must be at most",
            "must be <=",
            "less than or equal to",
            "maximum allowed",
            "max_tokens is too large",
            "limit of",
            "at most",
        ],
    )
    .filter(|n| Some(*n) != context);
    (context, output)
}

#[derive(Clone)]
struct Listed {
    id: String,
    /// What the list says about the context window.
    context: Option<u64>,
    owned_by: Option<String>,
}

struct Ctx<'a> {
    t: Target,
    base: Config,
    fix: Patch,
    /// What `GET /models` listed, from the listing check.
    listed: Option<Vec<Listed>>,
    opts: &'a Opts,
    findings: Vec<Finding>,
    emit: &'a mut dyn FnMut(Event<'_>),
    /// How long the first request took, with the model not loaded yet perhaps.
    cold_ms: Option<u64>,
    /// What the first request wrote, so that the time it took is not blamed on a load.
    cold_out: Option<u64>,
    /// Prompt tokens read per second, measured on the longest prompt.
    prefill: Option<f64>,
    tools_work: bool,
    server: Option<Server>,
}

impl Ctx<'_> {
    fn provider(&self) -> &crate::config::Provider {
        self.t.cfg.handle(&self.t.handle).expect("model").provider
    }

    fn limit(&self) -> Duration {
        let own = self
            .t
            .cfg
            .handle(&self.t.handle)
            .expect("model")
            .model
            .timeout_seconds;
        Duration::from_secs(
            own.unwrap_or(self.provider().timeout_seconds)
                .clamp(60, 900),
        )
    }

    fn begin(&mut self, what: &str) {
        (self.emit)(Event::Start(what));
    }

    fn push(&mut self, f: Finding) {
        (self.emit)(Event::Done(&f));
        if let Some(p) = &f.fix {
            self.fix.merge(p);
            self.t = self.t.with(self.fix.applied(&self.base, &self.t.handle));
        }
        self.findings.push(f);
    }

    /// The first of the fixes after which `test` passes, asked with it applied on top of the fixes so far. None when `test`
    /// passes without one: the failure did not come back.
    async fn solve<F, Fut>(&self, candidates: Vec<Patch>, test: F) -> Option<Patch>
    where
        F: Fn(Target) -> Fut,
        Fut: Future<Output = bool>,
    {
        // A request that fails once and then passes was a hiccup (a 503 while loading, a 429), not something to configure.
        if test(self.t.clone()).await {
            return None;
        }
        for c in candidates {
            let mut merged = self.fix.clone();
            merged.merge(&c);
            let t = self.t.with(merged.applied(&self.base, &self.t.handle));
            if test(t).await {
                return Some(c);
            }
        }
        None
    }

    async fn run(&mut self) {
        if !self.reach().await {
            return;
        }
        self.listing().await;
        self.basics().await;
        self.sampling().await;
        self.max_tokens().await;
        self.system().await;
        self.fields().await;
        self.tools().await;
        self.vision().await;
        if !self.opts.quick {
            self.reasoning().await;
            self.context().await;
            self.concurrency().await;
        }
    }

    // ---- Connection ----

    async fn reach(&mut self) -> bool {
        const G: &str = "Connection";
        self.begin("whether it answers");
        let r = self
            .t
            .ask(
                &ask(256, None, "Reply with exactly: ok"),
                false,
                self.limit(),
            )
            .await;
        if r.ok() {
            self.cold_ms = Some(r.total_ms);
            self.cold_out = r.output_tokens;
            let mut f = Finding::new(
                G,
                "reach",
                Status::Ok,
                format!("answers in {}", secs(r.total_ms)),
            );
            if r.text().trim().is_empty() {
                f = f.detail("It answered with no text: it may have used its 256 tokens thinking.");
            }
            self.push(f);
            return true;
        }
        let f = self.diagnose(&r).await;
        let fixed = f.fix.is_some();
        self.push(f);
        fixed
    }

    /// Why nothing answered, and the fix when it is a `baseUrl` that is a little off.
    async fn diagnose(&self, r: &Reply) -> Finding {
        const G: &str = "Connection";
        let base = crate::upstream::redacted(&self.provider().base_url);
        let err = r.why();
        let low = err.to_lowercase();
        let hostport = base
            .split("://")
            .nth(1)
            .unwrap_or(&base)
            .split('/')
            .next()
            .unwrap_or("")
            .to_string();
        let title = |t: String| Finding::new(G, "reach", Status::Fail, t);
        match r.status {
            0 if low.contains("refused") || low.contains("10061") || low.contains("os error 111") => {
                title(format!("nothing answers at {hostport}"))
                    .advice("Start the server, or fix `baseUrl` and its port. Ollama listens on 11434, LM Studio on 1234, llama.cpp on 8080, vLLM on 8000.")
                    .advice("A server in WSL, a container or another machine needs an address this computer reaches: `localhost` there is not `localhost` here unless the port is forwarded.")
            }
            0 if low.contains("dns") || low.contains("lookup") || low.contains("no such host") || low.contains("name or service") || low.contains("not known") => {
                title(format!("the host name in `baseUrl` does not resolve ({hostport})"))
                    .advice("Check the spelling of `baseUrl`, and that this computer reaches that name (a VPN, a Tailscale name, a `.local` name).")
            }
            0 if low.contains("certificate") || low.contains("tls") || low.contains("ssl") => {
                title(format!("the TLS connection to {hostport} fails"))
                    .detail(err.clone())
                    .advice("A self-signed certificate is refused. Serve the API over plain `http://` on a trusted network, or put the certificate in the system's store.")
            }
            0 if low.contains("timed out") || low.contains("timeout") || low.contains("deadline") => {
                title(format!("no answer in {} s", self.limit().as_secs()))
                    .advice("The server may be loading the model, or the model is too big for it. Ask it once yourself and wait, then run the probe again.")
                    .advice("A slow model needs a larger `timeoutSeconds` on the provider.")
            }
            0 => title(format!("no reply: {err}")),
            301 | 302 | 303 | 307 | 308 => title(format!("{}: the server redirects the request to another address", r.status))
                .advice("Use the address it redirects to as `baseUrl`: from `http://` to `https://` is the usual one. mmate does not follow a redirect with a key in the request."),
            401 | 403 => {
                let a = &self.provider().auth;
                if let Some(var) = a.env.as_ref().filter(|v| std::env::var(v.as_str()).is_err()) {
                    title(format!("{}: `{var}` is not set in this shell, so the request carried no key", r.status))
                        .advice(format!("Set `{var}` before running the probe, or store the key with `mmate auth add NAME`."))
                } else if a.env.is_none() && a.credential.is_none() {
                    title(format!("{}: the server wants a key, and this provider has none", r.status))
                        .advice("Add `\"auth\": { \"credential\": \"NAME\" }` to the provider, after `mmate auth add NAME`.")
                } else {
                    title(format!("{}: the server refuses the key ({})", r.status, r.error.clone().unwrap_or_default()))
                        .advice("The key may be wrong, expired or without access to this model. `mmate auth list` shows what is stored.")
                }
            }
            404 | 405 => {
                let candidates = self.base_url_candidates();
                let fixed = self
                    .solve(candidates, |t| async move {
                        t.ask(&ask(256, None, "Reply with exactly: ok"), false, Duration::from_secs(60))
                            .await
                            .ok()
                    })
                    .await;
                let mut f = title(format!("{}: the server has no such path ({})", r.status, r.error.clone().unwrap_or_default()));
                if let Some(p) = fixed {
                    f.status = Status::Warn;
                    f = f
                        .detail(format!("`baseUrl` was {base}: the request works with {}.", crate::upstream::redacted(p.base_url.as_deref().unwrap_or_default())))
                        .fixed(p);
                } else if let Some(listed) = self.model_ids().await {
                    f = f.detail(format!("The server lists these models: {}.", listed.iter().take(8).cloned().collect::<Vec<_>>().join(", ")));
                    f = f.advice(format!(
                        "The model id `{}` may not be one of them: set `id` to the server's name for it.",
                        self.t.cfg.handle(&self.t.handle).map(|h| h.model.id.clone()).unwrap_or_default()
                    ));
                } else {
                    f = f.advice("`baseUrl` should end where `/chat/completions` (chat) or `/responses` begins, usually `/v1`.");
                }
                f
            }
            400 | 422 if low.contains("max_completion_tokens") => {
                let patch = Patch {
                    max_tokens_param: Some("max_completion_tokens".into()),
                    ..Patch::default()
                };
                let fixed = self
                    .solve(vec![patch], |t| async move {
                        t.ask(&ask(256, None, "Reply with exactly: ok"), false, Duration::from_secs(60))
                            .await
                            .ok()
                    })
                    .await;
                let mut f = title(format!("{}: {}", r.status, r.error.clone().unwrap_or_default()));
                if let Some(p) = fixed {
                    f.status = Status::Warn;
                    f = f.detail("It wants the output limit under another name.").fixed(p);
                }
                f
            }
            400 | 422 if low.contains("model") && (low.contains("not found") || low.contains("does not exist") || low.contains("unknown") || low.contains("not exist")) => {
                let mut f = title(format!("{}: the server does not know this model ({})", r.status, r.error.clone().unwrap_or_default()));
                if let Some(listed) = self.model_ids().await {
                    f = f.detail(format!("The server lists these models: {}.", listed.iter().take(8).cloned().collect::<Vec<_>>().join(", ")));
                }
                f.advice("Set the model's `id` to the name the server uses for it (Ollama: `ollama list`; LM Studio: the model's API identifier).")
            }
            429 => title("429: the provider rate limits this key".to_string())
                .advice("Wait and run the probe again, or add a `fallback`."),
            500..=599 => title(format!("{}: the server fails ({})", r.status, r.error.clone().unwrap_or_default()))
                .advice("A model that does not fit in memory, or a server still loading it, answers like this. Its log says which."),
            _ => title(r.why()),
        }
    }

    fn base_url_candidates(&self) -> Vec<Patch> {
        let base = self.provider().base_url.trim_end_matches('/').to_string();
        let mut urls = vec![];
        for tail in ["/chat/completions", "/responses", "/messages"] {
            if let Some(stem) = base.strip_suffix(tail) {
                urls.push(stem.to_string());
            }
        }
        match self.provider().api {
            Api::Messages => {
                if let Some(stem) = base.strip_suffix("/v1") {
                    urls.push(stem.to_string());
                }
            }
            Api::Gemini => {
                if !base.ends_with("/v1beta") {
                    urls.push(format!("{base}/v1beta"));
                }
            }
            _ => {
                if !base.ends_with("/v1") {
                    urls.push(format!("{base}/v1"));
                }
                if base.ends_with("/v1/v1") {
                    urls.push(base.trim_end_matches("/v1").to_string());
                }
            }
        }
        urls.dedup();
        urls.into_iter()
            .map(|u| Patch {
                base_url: Some(u),
                ..Patch::default()
            })
            .collect()
    }

    /// The models the server lists.
    async fn models_listed(&self) -> Option<Vec<Listed>> {
        let (status, body) = self.t.get("models", Duration::from_secs(30)).await.ok()?;
        if status != 200 {
            return None;
        }
        let v: Value = serde_json::from_str(&body).ok()?;
        let list = v["data"].as_array().or(v["models"].as_array())?;
        Some(
            list.iter()
                .filter_map(|m| {
                    let id = m["id"]
                        .as_str()
                        // Gemini lists `models/<id>`.
                        .or(m["name"].as_str().map(|n| n.trim_start_matches("models/")))
                        .or(m["model"].as_str())?;
                    let context = [
                        "context_length",
                        "max_model_len",
                        "context_window",
                        "n_ctx",
                        "max_context_length",
                    ]
                    .iter()
                    .find_map(|k| m[*k].as_u64().or(m["meta"][*k].as_u64()));
                    Some(Listed {
                        id: id.to_string(),
                        context,
                        owned_by: m["owned_by"].as_str().map(str::to_string),
                    })
                })
                .collect(),
        )
    }

    async fn model_ids(&self) -> Option<Vec<String>> {
        Some(
            self.models_listed()
                .await?
                .into_iter()
                .map(|m| m.id)
                .collect(),
        )
    }

    async fn listing(&mut self) {
        const G: &str = "Connection";
        self.begin("the model list and the server");
        let id = self
            .t
            .cfg
            .handle(&self.t.handle)
            .map(|h| h.model.id.clone())
            .unwrap_or_default();
        let listed = self.models_listed().await;
        self.listed = listed.clone();
        let owned_by = listed
            .as_ref()
            .and_then(|l| l.iter().find(|m| m.id == id).or(l.first()))
            .and_then(|m| m.owned_by.clone());
        match &listed {
            None => self.push(
                Finding::new(G, "models", Status::Info, "has no list of models at `GET /models`")
                    .detail("mmate cannot discover this provider's models or their limits: list them in the provider's `models` and set `\"discover\": false`."),
            ),
            Some(listed) => {
                let mine = listed.iter().find(|m| m.id == id);
                let mut f = Finding::new(
                    G,
                    "models",
                    if mine.is_some() { Status::Ok } else { Status::Info },
                    if mine.is_some() {
                        format!("lists {} models, this one among them", listed.len())
                    } else {
                        format!("lists {} models, and not `{id}`", listed.len())
                    },
                );
                if let Some(Listed { context: Some(ctx), .. }) = mine {
                    f = f.detail(format!("It says the model's context window is {ctx} tokens."));
                }
                if mine.is_none() {
                    f = f.detail(format!(
                        "It lists: {}.",
                        listed.iter().take(8).map(|m| m.id.clone()).collect::<Vec<_>>().join(", ")
                    ));
                }
                self.push(f);
            }
        }
        // A well-known service is not a server to recognize: its probes would be requests for nothing.
        if !self.known_service() {
            self.server = server::detect(&self.t, &id, owned_by.as_deref()).await;
        }
        if let Some(s) = self.server.clone() {
            let mut f = Finding::new(G, "server", Status::Info, s.summary());
            if s.kind == Kind::LlamaCpp
                && let (Some(n), Some(slots)) = (s.context, s.slots)
                && slots > 1
            {
                f = f.detail(format!("With {slots} slots the context may be split among them: one request here has {n} tokens (`-c` is the sum, unless the server shares one cache)."));
            }
            self.push(f);
        }
    }

    /// The host of `baseUrl`.
    fn host(&self) -> String {
        let base = &self.provider().base_url;
        let rest = base.split("://").nth(1).unwrap_or(base);
        let authority = rest.split(['/', '?']).next().unwrap_or("");
        let hostport = authority.rsplit('@').next().unwrap_or("");
        match hostport.strip_prefix('[') {
            Some(v6) => v6.split(']').next().unwrap_or("").to_lowercase(),
            None => hostport.split(':').next().unwrap_or("").to_lowercase(),
        }
    }

    /// Whether the server is one the user runs: on this computer or a private network.
    fn self_hosted(&self) -> bool {
        let host = self.host();
        let octets: Vec<u8> = host.split('.').filter_map(|p| p.parse().ok()).collect();
        let private = octets.len() == 4
            && (octets[0] == 10
                || octets[0] == 127
                || (octets[0] == 192 && octets[1] == 168)
                || (octets[0] == 172 && (16..32).contains(&octets[1]))
                || (octets[0] == 100 && (64..128).contains(&octets[1])));
        private
            || host == "localhost"
            || host == "host.docker.internal"
            || host.ends_with(".local")
            || host.ends_with(".lan")
            || host.ends_with(".internal")
            || host.ends_with(".ts.net")
            || host == "::1"
            || host.starts_with("fe80:")
            || host.starts_with("fc")
            || host.starts_with("fd")
            || !host.contains('.')
    }

    /// Whether the host is one of the well-known services that sell access to models, which have no settings of the user's.
    fn known_service(&self) -> bool {
        const SERVICES: &[&str] = &[
            "openrouter.ai",
            "openai.com",
            "anthropic.com",
            "groq.com",
            "together.xyz",
            "together.ai",
            "fireworks.ai",
            "deepseek.com",
            "mistral.ai",
            "x.ai",
            "cerebras.ai",
            "googleapis.com",
            "huggingface.co",
            "perplexity.ai",
            "nvidia.com",
            "z.ai",
            "moonshot.ai",
            "moonshot.cn",
            "siliconflow.cn",
        ];
        let host = self.host();
        SERVICES
            .iter()
            .any(|s| host == *s || host.ends_with(&format!(".{s}")))
    }

    /// The server's own words for what to start it with, when it is known, else every server's. A well-known service
    /// has no flags the user sets; a public address that was not recognized may be either.
    fn server_advice(&self, per_kind: &[(Kind, &str)]) -> Vec<String> {
        let kind = self.server.as_ref().map(|s| s.kind);
        let each = |named: bool| -> Vec<String> {
            per_kind
                .iter()
                .filter(|(k, _)| kind.is_none_or(|known| known == *k))
                .map(|(k, text)| {
                    if named {
                        format!("{}: {text}", k.name())
                    } else {
                        text.to_string()
                    }
                })
                .collect()
        };
        if kind.is_some() {
            return each(false);
        }
        if self.known_service() {
            return vec!["This is a hosted service, which has no settings of yours to change: pick another model or provider.".into()];
        }
        let mut out = each(true);
        if !self.self_hosted() {
            out.insert(0, "A hosted service has no settings of yours to change: pick another model or provider. If you run the server yourself, it was not recognized, so each server's setting follows.".into());
        }
        out
    }

    // ---- Text ----

    async fn basics(&mut self) {
        const G: &str = "Text";
        self.begin("a streamed answer");
        let request = ask(1024, Some("You are a concise assistant."), BASICS);
        let mut r = self.t.ask(&request, true, self.limit()).await;
        if !r.ok() {
            // `stream_options` is what a strict server refuses most often.
            let fixed = self
                .solve(vec![Patch::drop(&["stream_options"])], |t| {
                    let request = request.clone();
                    async move { t.ask(&request, true, Duration::from_secs(120)).await.ok() }
                })
                .await;
            if let Some(p) = fixed {
                self.push(
                    Finding::new(
                        G,
                        "stream",
                        Status::Warn,
                        "refuses `stream_options`, which asks for the token counts",
                    )
                    .detail(format!(
                        "Without it the stream works. The error was: {}",
                        r.why()
                    ))
                    .fixed(p),
                );
                r = self.t.ask(&request, true, self.limit()).await;
            }
        }
        if !r.ok() {
            let plain = self.t.ask(&request, false, self.limit()).await;
            let mut f = Finding::new(
                G,
                "stream",
                Status::Fail,
                format!("streaming fails: {}", r.why()),
            );
            if plain.ok() {
                f = f
                    .detail("The same request without streaming works, and Claude Code always streams.")
                    .advice("Turn streaming on for this server or model, or put a proxy in front that supports it.");
            }
            self.push(f);
            return;
        }
        let text = r.text();
        let thinking = r.thinking();
        let kinds = |r: &Reply| {
            let mut a = vec![];
            if r.prompt_tokens.is_none() {
                a.push("the input tokens");
            }
            if r.output_tokens.is_none() {
                a.push("the output tokens");
            }
            a
        };

        // Does it stream, and how fast.
        // A buffered reply arrives all at once, in a read or two; the time to a first token cannot tell it from a model that
        // thinks without showing it.
        let reads = {
            let mut d = r.deltas.clone();
            d.dedup();
            d.len()
        };
        let buffered = r.total_ms > 1500 && reads < 4;
        let speed = match (r.first_ms, r.tokens_per_sec()) {
            (Some(first), Some(tps)) => format!(
                "first token after {}, then {tps:.0} tokens per second",
                secs(first)
            ),
            (Some(first), None) => format!("first token after {}", secs(first)),
            _ => "no text arrived".into(),
        };
        if buffered {
            self.push(
                Finding::new(G, "stream", Status::Warn, "sends its reply in one piece, not as it writes it")
                    .detail(format!("{speed}. Claude Code shows nothing until the whole answer is done."))
                    .advice("Streaming is off or buffered: a reverse proxy may hold the reply (nginx needs `proxy_buffering off`), or the server was started without streaming."),
            );
        } else {
            self.push(Finding::new(
                G,
                "stream",
                Status::Ok,
                format!("streams: {speed}"),
            ));
        }
        // The first request's time, less what it took to write its answer, is the time to load the model.
        if let Some(cold) = self.cold_ms
            && let Some(out) = self.cold_out
            && let Some(first) = r.first_ms
            && cold.saturating_sub(first).saturating_sub(
                r.tokens_per_sec()
                    .map_or(0, |tps| (out as f64 / tps * 1000.0) as u64),
            ) > 8000.max(3 * (first + 500))
        {
            self.push(
                Finding::new(G, "cold", Status::Info, format!("loads the model on first use: {} the first time, {} after", secs(cold), secs(first)))
                    .detail("A request after the model was unloaded waits that long. Claude Code's first request of a session pays it.")
                    .detail("Raise `timeoutSeconds` on the provider above the load time, and keep the model loaded (Ollama `keep_alive`, LM Studio's model TTL)."),
            );
        }

        // What it wrote.
        let digits_ok = text.contains("20") && text.contains('1');
        let leaked: Vec<&str> = SPECIAL_TOKENS
            .iter()
            .copied()
            .filter(|t| text.contains(t))
            .collect();
        if !leaked.is_empty() {
            let stops: Vec<Value> = leaked.iter().map(|t| json!(t)).collect();
            let fixed = self
                .solve(vec![Patch::body("stop", Value::Array(stops))], |t| {
                    let request = request.clone();
                    let leaked = leaked.clone();
                    async move {
                        let r = t.ask(&request, true, Duration::from_secs(120)).await;
                        r.ok() && !leaked.iter().any(|l| r.text().contains(l))
                    }
                })
                .await;
            let mut f = Finding::new(G, "stop", Status::Fail, format!("writes its own end-of-turn marker into the answer: {}", leaked.join(" ")))
                .detail("The model's stop token is not the one the server stops on, so the marker, and often more text after it, reaches Claude Code.");
            f = match fixed {
                Some(p) => f.detail("Telling the server to stop at that marker makes the answer end where it should.").fixed(p),
                None => f.advice("Fix the chat template or the stop tokens of the model on the server (a GGUF's `eos` metadata, the Modelfile's `stop`, the tokenizer's `eos_token`)."),
            };
            self.push(f);
        } else if r.stop.as_deref() == Some("max_tokens")
            && thinking.is_empty()
            && (text.trim().is_empty() || text.contains("<think>"))
        {
            // Reasoning the server does not show, or writes inline: the budget went to it, and a harness gives far more.
            self.push(
                Finding::new(
                    G,
                    "stop",
                    Status::Info,
                    "used its 1,024 tokens thinking before it wrote the answer",
                )
                .detail("A harness gives it far more room, so this alone is not a failure."),
            );
        } else if r.stop.as_deref() == Some("max_tokens") && thinking.is_empty() {
            // With the answer in it, the model went on past it. Without, it may be reasoning the server does not split off.
            let answered = digits_ok;
            self.push(
                Finding::new(
                    G,
                    "stop",
                    if answered { Status::Fail } else { Status::Warn },
                    if answered {
                        "does not stop: it hit 1,024 tokens on a 40 token answer"
                    } else {
                        "used its 1,024 tokens without finishing the answer"
                    },
                )
                .detail(format!("It wrote: {}", clip(&text, 120)))
                .advice(if answered {
                    "The model never wrote its end-of-turn token, or the server does not stop on it: usually the wrong chat template, or a base model that was not tuned to chat."
                } else {
                    "Either the model reasons in its text and the server does not split that off (see `thinking`), or it never wrote its end-of-turn token: usually the wrong chat template, or a base model that was not tuned to chat."
                }),
            );
        } else if r.stop.as_deref() == Some("max_tokens") {
            self.push(
                Finding::new(G, "stop", Status::Warn, format!("thought for the whole 1,024 token budget ({} characters) before it answered", thinking.len()))
                    .detail("A harness gives it far more room, so this alone is not a failure, but a model that thinks this long on a counting task is slow to use.")
                    .detail("Claude Code's effort level, or `body` with the model's own thinking switch, makes it think less (see the reasoning effort guide)."),
            );
        } else if !digits_ok && !text.trim().is_empty() {
            self.push(
                Finding::new(G, "answer", Status::Warn, "the answer is not what was asked")
                    .detail(format!("It was asked to count to 20 and wrote: {}", clip(&text, 120)))
                    .advice("Garbled or off-topic text from a simple request points at a wrong chat template, a broken quantization, or a prompt format the server applies twice."),
            );
        }

        // Thinking.
        if !thinking.is_empty() {
            self.push(Finding::new(G, "thinking", Status::Info, format!("thinks before it answers, and the server sends it as reasoning ({} characters here)", thinking.len())));
        } else if text.contains("<think>") || text.contains("</think>") {
            self.push(
                Finding::new(G, "thinking", Status::Warn, "writes its thinking into the answer, between `<think>` tags")
                    .detail("The server does not split the reasoning from the answer, so Claude Code shows it as text and sends it back as part of the answer.")
                    .advices(self.server_advice(THINK_SPLIT))
                    .advice("Or switch its thinking off in the request: Qwen3's `\"body\": { \"chat_template_kwargs\": { \"enable_thinking\": false } }` on vLLM and llama.cpp."),
            );
        }

        // Usage.
        let missing = kinds(&r);
        let no_options = self.t.cfg.handle(&self.t.handle).is_some_and(|r| {
            r.model
                .drop
                .as_ref()
                .unwrap_or(&r.provider.drop)
                .iter()
                .any(|f| f == "stream_options")
        });
        if !missing.is_empty() && no_options {
            self.push(
                Finding::new(
                    G,
                    "usage",
                    Status::Info,
                    "sends no token counts in a stream, as the config drops `stream_options`",
                )
                .detail("Claude Code's context meter and mmate's tokens per second and cost stay empty for this model."),
            );
        } else if !missing.is_empty() {
            let mut f = Finding::new(
                G,
                "usage",
                Status::Warn,
                format!("does not report {} in a stream", missing.join(" or ")),
            );
            f = f.detail("Claude Code's context meter and mmate's tokens per second and cost work from them, and stay empty for this model.");
            self.push(f);
        }
    }

    async fn sampling(&mut self) {
        const G: &str = "Text";
        self.begin("sampling settings");
        let mut request = ask(64, None, "Reply with exactly: ok");
        request["temperature"] = json!(0.7);
        request["top_p"] = json!(0.9);
        request["stop_sequences"] = json!(["###"]);
        let r = self.t.ask(&request, false, self.limit()).await;
        if r.ok() {
            self.push(Finding::new(
                G,
                "sampling",
                Status::Ok,
                "takes `temperature`, `top_p` and `stop`",
            ));
            return;
        }
        let said = r.why().to_lowercase();
        let mut named: Vec<&str> = vec![];
        for (word, field) in [
            ("temperature", "temperature"),
            ("top_p", "top_p"),
            ("stop", "stop"),
        ] {
            if said.contains(word) {
                named.push(field);
            }
        }
        let mut candidates: Vec<Patch> = vec![];
        if !named.is_empty() {
            candidates.push(Patch::drop(&named));
        }
        for f in ["temperature", "top_p", "stop"] {
            candidates.push(Patch::drop(&[f]));
        }
        candidates.push(Patch::drop(&["temperature", "top_p", "stop"]));
        let fixed = self
            .solve(candidates, |t| {
                let request = request.clone();
                async move { t.ask(&request, false, Duration::from_secs(60)).await.ok() }
            })
            .await;
        let mut f = Finding::new(G, "sampling", Status::Warn, format!("refuses a sampling setting: {}", r.why()))
            .detail("Claude Code sets none of them itself, but VS Code, Copilot and mmate's own helpers do.");
        f = match fixed {
            Some(p) => f
                .detail(format!("It works without: {}.", p.drop.join(", ")))
                .fixed(p),
            None => f.advice("None of `temperature`, `top_p` and `stop` alone explains it."),
        };
        self.push(f);
    }

    async fn max_tokens(&mut self) {
        const G: &str = "Text";
        self.begin("a long answer");
        let request = ask(32000, None, "Reply with exactly: ok");
        let r = self.t.ask(&request, false, self.limit()).await;
        if r.ok() {
            self.push(Finding::new(
                G,
                "max-tokens",
                Status::Ok,
                "takes the 32,000 `max_tokens` Claude Code asks for",
            ));
            return;
        }
        let (context, output) = limits_in(&r.why(), &r.raw);
        let said = r.why().to_lowercase();
        let mut candidates = vec![];
        if said.contains("max_completion_tokens") {
            candidates.push(Patch {
                max_tokens_param: Some("max_completion_tokens".into()),
                ..Patch::default()
            });
        }
        if let Some(n) = output {
            candidates.push(Patch {
                max_output: Some(n),
                ..Patch::default()
            });
        }
        if let Some(n) = context {
            let cap = (n / 4).clamp(512, 8192) / 256 * 256;
            candidates.push(Patch {
                max_output: Some(cap.max(256)),
                context: Some(n),
                ..Patch::default()
            });
        }
        for cap in [16384, 8192, 4096, 2048, 1024] {
            candidates.push(Patch {
                max_output: Some(cap),
                ..Patch::default()
            });
        }
        let fixed = self
            .solve(candidates, |t| {
                let request = request.clone();
                async move { t.ask(&request, false, Duration::from_secs(60)).await.ok() }
            })
            .await;
        let mut f = Finding::new(
            G,
            "max-tokens",
            Status::Fail,
            format!("refuses a `max_tokens` of 32,000: {}", r.why()),
        );
        f = match fixed {
            Some(p) => {
                let what = match (&p.max_tokens_param, p.max_output) {
                    (Some(name), _) => format!("It wants the field named `{name}`."),
                    (None, Some(n)) => {
                        format!("It takes at most {n}: mmate lowers every request to it.")
                    }
                    _ => String::new(),
                };
                f.status = Status::Warn;
                f.detail(what).fixed(p)
            }
            None => f.advices(self.server_advice(CONTEXT_UP)),
        };
        self.push(f);
    }

    async fn system(&mut self) {
        const G: &str = "Text";
        self.begin("a system prompt");
        let request = ask(
            512,
            Some(
                "The secret word is PINEAPPLE. When asked for the secret word, answer with that word only.",
            ),
            "What is the secret word?",
        );
        let r = self.t.ask(&request, true, self.limit()).await;
        if r.ok() && r.text().to_uppercase().contains("PINEAPPLE") {
            self.push(Finding::new(
                G,
                "system",
                Status::Ok,
                "follows a system prompt",
            ));
        } else if r.ok() && r.stop.as_deref() == Some("max_tokens") {
            self.push(Finding::new(
                G,
                "system",
                Status::Info,
                "ran out of tokens thinking, so the system prompt was not tested",
            ));
        } else if r.ok() {
            self.push(
                Finding::new(G, "system", Status::Warn, "ignores the system prompt")
                    .detail(format!("It was told a secret word and asked for it, and wrote: {}", clip(&r.text(), 100)))
                    .advice("The server may drop the `system` role (some chat templates do), or the model may be too small to follow it. Claude Code's whole behavior is in its system prompt."),
            );
        } else {
            self.push(
                Finding::new(G, "system", Status::Fail, format!("refuses a system prompt: {}", r.why()))
                    .advice("Some chat templates (Gemma, older Mistral) have no `system` role and raise an error. Use a template that has one, or a model tuned with it."),
            );
        }
    }

    /// What newer Claude Code versions put in a Messages request, which a stricter server refuses.
    async fn fields(&mut self) {
        const G: &str = "Text";
        if self.t.cfg.handle(&self.t.handle).map(|r| r.provider.api) != Some(Api::Messages) {
            return;
        }
        let mut request = ask(256, None, "Reply with exactly: ok");
        request["thinking"] = json!({ "type": "adaptive" });
        request["output_config"] = json!({ "effort": "low" });
        request["context_management"] = json!({ "edits": [] });
        let r = self.t.ask(&request, false, self.limit()).await;
        if r.ok() {
            self.push(Finding::new(G, "fields", Status::Ok, "takes the fields newer Claude Code versions send: `thinking`, `output_config`, `context_management`"));
            return;
        }
        let said = r.why().to_lowercase();
        let all = ["context_management", "output_config", "thinking"];
        let named: Vec<&str> = all.iter().copied().filter(|f| said.contains(f)).collect();
        let mut candidates = vec![];
        if !named.is_empty() {
            candidates.push(Patch::drop(&named));
        }
        candidates.extend(all.iter().map(|f| Patch::drop(&[f])));
        candidates.push(Patch::drop(&all));
        let fixed = self
            .solve(candidates, |t| {
                let request = request.clone();
                async move { t.ask(&request, false, Duration::from_secs(60)).await.ok() }
            })
            .await;
        let mut f = Finding::new(
            G,
            "fields",
            Status::Warn,
            format!("refuses a field Claude Code sends: {}", r.why()),
        );
        f = match fixed {
            Some(p) => f.detail(format!("It works without: {}.", p.drop.join(", "))).fixed(p),
            None => f.advice("Something else in the request is refused: `mmate debug on` saves the request, and `mmate logs` shows what the provider said."),
        };
        self.push(f);
    }

    // ---- Tools ----

    async fn tools(&mut self) {
        const G: &str = "Tools";
        self.begin("a tool call");
        let request = tool_request(
            "What is the weather in Paris right now? Use the tool.",
            vec![weather()],
        );
        let r = self.t.ask(&request, true, self.limit()).await;
        let mut verdict = judge(&r, "get_weather", "city", "paris");
        let mut shown = r.clone();
        if let Verdict::Error(_) = verdict {
            // Some servers refuse a stream that carries tools, and accept the same request when it is not one.
            let plain = self.t.ask(&request, false, self.limit()).await;
            if matches!(
                judge(&plain, "get_weather", "city", "paris"),
                Verdict::Good(_)
            ) {
                self.push(
                    Finding::new(G, "tool-call", Status::Fail, format!("cannot stream a reply that calls a tool: {}", r.why()))
                        .detail("The same request without streaming works, and Claude Code always streams.")
                        .advice("Older Ollama versions streamed text only when tools were sent. Update the server."),
                );
                return;
            }
        }
        let mut forced_only = false;
        let mut forced_reply: Option<Reply> = None;
        if let Verdict::NoCall(_) = verdict {
            // A model that answered in text may only need to be told to use a tool.
            let mut forced = request.clone();
            forced["tool_choice"] = json!({ "type": "any" });
            let again = self.t.ask(&forced, true, self.limit()).await;
            if matches!(
                judge(&again, "get_weather", "city", "paris"),
                Verdict::Good(_)
            ) {
                forced_only = true;
                verdict = Verdict::Good(again.calls()[0].clone());
                shown = again;
            } else {
                forced_reply = Some(again);
            }
        }
        match verdict {
            Verdict::Good(_) if forced_only => {
                self.tools_work = true;
                self.push(
                    Finding::new(G, "tool-call", Status::Warn, "calls a tool only when it is forced to")
                        .detail(format!("Left to choose, it answered in text: {}", clip(&r.text(), 100)))
                        .detail("Claude Code leaves the choice to the model, so this model will often answer in text where it should act. A bigger model, or `instructions` that tell it to use its tools, helps (see the steering guide)."),
                );
            }
            Verdict::Good(call) => {
                self.tools_work = true;
                let mut f = Finding::new(
                    G,
                    "tool-call",
                    Status::Ok,
                    "calls a tool with valid arguments",
                );
                if let Block::Tool { id, .. } = &call
                    && id.is_empty()
                {
                    f.status = Status::Fail;
                    f.title = "calls a tool, but gives the call no id".into();
                    f = f.detail(
                        "Claude Code answers a call by its id, so the result cannot be matched.",
                    );
                }
                if shown.stop.as_deref() != Some("tool_use") {
                    f = f.detail(format!(
                        "It stopped with `{}` where a tool call ends a turn.",
                        shown.stop.clone().unwrap_or_default()
                    ));
                }
                self.push(f);
            }
            Verdict::BadArgs(args) => {
                self.push(
                    Finding::new(G, "tool-call", Status::Fail, "calls the tool with arguments that are not valid")
                        .detail(format!("Arguments: {}", clip(&args, 160)))
                        .advice("A model too small or too heavily quantized to write JSON reliably, or a server without grammar-constrained tool arguments, does this. Try a larger quantization or a model made for tool calls."),
                );
            }
            Verdict::Leaked(kind) => {
                self.push(
                    Finding::new(G, "tool-call", Status::Fail, format!("writes its tool call as text instead of calling the tool ({kind})"))
                        .detail(format!("It wrote: {}", clip(&r.text(), 160)))
                        .advice("The server did not turn the model's tool call into a real one: its chat template or tool parser is off.")
                        .advices(self.server_advice(TOOLS_ON)),
                );
            }
            Verdict::NoCall(text) => {
                let last = forced_reply.as_ref().unwrap_or(&r);
                if last.ok() && last.stop.as_deref() == Some("max_tokens") && text.trim().is_empty()
                {
                    self.push(Finding::new(
                        G,
                        "tool-call",
                        Status::Info,
                        "ran out of tokens thinking, so tool calls were not tested",
                    ));
                    return;
                }
                let dropped = self.tools_dropped().await;
                let mut f = Finding::new(
                    G,
                    "tool-call",
                    Status::Fail,
                    match &forced_reply {
                        Some(again) if !again.ok() => format!(
                            "does not call a tool, and refuses to be forced to: {}",
                            again.why()
                        ),
                        _ => "does not call a tool, even when forced".into(),
                    },
                )
                .detail(format!("It wrote: {}", clip(&text, 160)));
                f = if dropped {
                    f.detail("The prompt is the same size with the tools as without: the server never put them in front of the model.")
                        .advices(self.server_advice(TOOLS_ON))
                } else {
                    f.advice("The model was not trained for tool calls, or is too small for them. Pick one with tool support.")
                };
                self.push(f);
            }
            Verdict::Error(e) => {
                let low = e.to_lowercase();
                let mut f = Finding::new(
                    G,
                    "tool-call",
                    Status::Fail,
                    format!("refuses a request with tools: {e}"),
                );
                if low.contains("tool-call-parser")
                    || low.contains("tool use")
                    || low.contains("enable-auto-tool-choice")
                    || low.contains("jinja")
                    || low.contains("support tools")
                    || low.contains("not support") && low.contains("tool")
                {
                    f = f.advices(self.server_advice(TOOLS_ON));
                } else {
                    f = f.advice("The server rejected `tools`. Its log has the reason; a model without a tool-aware chat template is the usual cause.");
                }
                self.push(f);
            }
        }
        if !self.tools_work {
            return;
        }
        self.tool_roundtrip().await;
        self.tool_noargs().await;
        self.tool_parallel().await;
        self.tool_choice().await;
        self.tool_schemas().await;
    }

    /// Whether the prompt is no bigger with the tools than without: the server dropped them.
    async fn tools_dropped(&self) -> bool {
        let with = tool_request("hi", vec![weather()]);
        let without = ask(8, None, "hi");
        let mut with = with;
        with["max_tokens"] = json!(8);
        let (a, b) = futures_util::join!(
            self.t.ask(&with, false, self.limit()),
            self.t.ask(&without, false, self.limit())
        );
        matches!((a.prompt_tokens, b.prompt_tokens), (Some(a), Some(b)) if a <= b + 5)
    }

    async fn tool_roundtrip(&mut self) {
        const G: &str = "Tools";
        self.begin("a tool result");
        let history = |extra: bool| {
            let mut calls = vec![
                json!({ "type": "tool_use", "id": "toolu_01", "name": "get_weather", "input": { "city": "Paris" } }),
            ];
            let mut results = vec![
                json!({ "type": "tool_result", "tool_use_id": "toolu_01", "content": "It is 21 degrees Celsius and sunny in Paris." }),
            ];
            let question = if extra {
                "What is the weather in Paris and in Tokyo?"
            } else {
                "What is the weather in Paris?"
            };
            if extra {
                calls.push(json!({ "type": "tool_use", "id": "toolu_02", "name": "get_weather", "input": { "city": "Tokyo" } }));
                results.push(json!({ "type": "tool_result", "tool_use_id": "toolu_02", "content": [{ "type": "text", "text": "It is 9 degrees Celsius and raining in Tokyo." }] }));
                results.push(json!({ "type": "text", "text": "<system-reminder>The user's name is Sam.</system-reminder>" }));
            }
            let mut assistant = vec![json!({ "type": "text", "text": "I will look that up." })];
            assistant.extend(calls);
            json!({ "max_tokens": 1024, "tools": [weather()],
                "messages": [{ "role": "user", "content": question }, { "role": "assistant", "content": assistant }, { "role": "user", "content": results }] })
        };
        let r = self.t.ask(&history(false), true, self.limit()).await;
        if r.ok() && r.text().contains("21") {
            self.push(Finding::new(
                G,
                "tool-result",
                Status::Ok,
                "reads a tool's result and answers from it",
            ));
        } else if r.ok() && r.text().trim().is_empty() && r.stop.as_deref() == Some("max_tokens") {
            self.push(Finding::new(
                G,
                "tool-result",
                Status::Info,
                "ran out of tokens thinking, so the tool result was not tested",
            ));
            return;
        } else if r.ok() {
            self.push(
                Finding::new(
                    G,
                    "tool-result",
                    Status::Warn,
                    "does not use the tool's result",
                )
                .detail(format!(
                    "The result said 21 degrees; it wrote: {}",
                    clip(&r.text(), 120)
                ))
                .advices(self.server_advice(TOOL_RESULTS)),
            );
        } else {
            self.push(
                Finding::new(G, "tool-result", Status::Fail, format!("refuses a conversation with a tool result in it: {}", r.why()))
                    .advice("Templates that require the roles to alternate user and assistant (Mistral, Gemma) reject the `tool` role.")
                    .advices(self.server_advice(TOOL_RESULTS)),
            );
            return;
        }
        let r = self.t.ask(&history(true), true, self.limit()).await;
        let low = r.text().to_lowercase();
        if r.ok() && low.contains("21") && (low.contains('9') || low.contains("tokyo")) {
            self.push(Finding::new(
                G,
                "tool-batch",
                Status::Ok,
                "reads two results in one turn, with a text block after them",
            ));
        } else if r.ok() {
            self.push(
                Finding::new(
                    G,
                    "tool-batch",
                    Status::Warn,
                    "loses something when two tool results and a note come in one turn",
                )
                .detail(format!("It wrote: {}", clip(&r.text(), 120))),
            );
        } else {
            self.push(
                Finding::new(G, "tool-batch", Status::Fail, format!("refuses two results and a note in one turn: {}", r.why()))
                    .detail("Claude Code sends this shape all the time: one result per call, then a reminder in a text block.")
                    .advices(if r.why().to_lowercase().contains("tool call validation") || r.why().contains("tool_use_failed") || r.why().contains("failed_generation") {
                        vec!["The provider checks the calls the model makes and refused one: the model asked for a tool that was not offered. That is the model's doing, not the shape of the conversation.".to_string()]
                    } else if ["role", "alternat", "template", "jinja"].iter().any(|w| r.why().to_lowercase().contains(w)) {
                        let mut a = vec!["Strict role-alternation templates reject two `tool` messages followed by a `user` message.".to_string()];
                        a.extend(self.server_advice(TOOL_RESULTS));
                        a
                    } else {
                        vec!["The server refused the conversation: its log says why.".to_string()]
                    }),
            );
        }
    }

    async fn tool_noargs(&mut self) {
        const G: &str = "Tools";
        let request = tool_request("What time is it? Use the tool.", vec![clock()]);
        let r = self.t.ask(&request, true, self.limit()).await;
        let calls = r.calls();
        match calls.first() {
            Some(c @ Block::Tool { name, .. }) if name == "get_time" => {
                if c.input().is_some_and(|v| v.is_object()) {
                    self.push(Finding::new(
                        G,
                        "tool-noargs",
                        Status::Ok,
                        "calls a tool that takes nothing",
                    ));
                } else {
                    let args = match c {
                        Block::Tool { args, .. } => args.clone(),
                        _ => String::new(),
                    };
                    self.push(
                        Finding::new(
                            G,
                            "tool-noargs",
                            Status::Fail,
                            "calls a tool that takes nothing, with arguments that are not an object",
                        )
                        .detail(format!("Its arguments were: {}", clip(&args, 80))),
                    );
                }
            }
            _ if r.ok() => self.push(Finding::new(
                G,
                "tool-noargs",
                Status::Info,
                "did not call a tool that takes no arguments",
            )),
            _ => self.push(Finding::new(
                G,
                "tool-noargs",
                Status::Fail,
                format!("fails with a tool that takes no arguments: {}", r.why()),
            )),
        }
    }

    async fn tool_parallel(&mut self) {
        const G: &str = "Tools";
        let request = tool_request(
            "What is the weather in Paris and in Tokyo? Call the tool for both cities in the same turn.",
            vec![weather()],
        );
        let r = self.t.ask(&request, true, self.limit()).await;
        let calls = r.calls();
        let mut ids: Vec<&str> = calls
            .iter()
            .filter_map(|c| {
                if let Block::Tool { id, .. } = c {
                    Some(id.as_str())
                } else {
                    None
                }
            })
            .collect();
        ids.sort();
        let distinct = ids.windows(2).all(|w| w[0] != w[1]);
        if calls.len() >= 2 && !distinct {
            self.push(
                Finding::new(
                    G,
                    "tool-parallel",
                    Status::Fail,
                    "gives two calls of one turn the same id",
                )
                .detail("Claude Code cannot tell their results apart."),
            );
        } else if calls.len() >= 2 {
            self.push(Finding::new(
                G,
                "tool-parallel",
                Status::Ok,
                "makes several calls in one turn",
            ));
        } else if r.ok() {
            self.push(Finding::new(
                G,
                "tool-parallel",
                Status::Info,
                "makes one call per turn, which works but takes more turns",
            ));
        }
    }

    async fn tool_choice(&mut self) {
        const G: &str = "Tools";
        let dropped = self.t.cfg.handle(&self.t.handle).is_some_and(|r| {
            r.model
                .drop
                .as_ref()
                .unwrap_or(&r.provider.drop)
                .iter()
                .any(|f| f == "tool_choice")
        });
        if dropped {
            self.push(Finding::new(
                G,
                "tool-choice",
                Status::Info,
                "is never told which tool to call: the config drops `tool_choice`",
            ));
            return;
        }
        let mut request = tool_request("Paris, please.", vec![weather()]);
        request["tool_choice"] = json!({ "type": "tool", "name": "get_weather" });
        let r = self.t.ask(&request, true, self.limit()).await;
        if matches!(judge(&r, "get_weather", "city", "paris"), Verdict::Good(_)) {
            self.push(Finding::new(
                G,
                "tool-choice",
                Status::Ok,
                "can be told which tool to call",
            ));
            return;
        }
        let fixed = self
            .solve(vec![Patch::drop(&["tool_choice"])], |t| {
                let request = request.clone();
                async move { t.ask(&request, true, Duration::from_secs(60)).await.ok() }
            })
            .await;
        if r.ok() {
            self.push(
                Finding::new(
                    G,
                    "tool-choice",
                    Status::Warn,
                    "takes `tool_choice` but does not obey it",
                )
                .detail(format!(
                    "Told to call `get_weather`, it wrote: {}",
                    clip(&r.text(), 100)
                ))
                .detail("Few harnesses force a tool, so this rarely matters."),
            );
            return;
        }
        let mut f = Finding::new(
            G,
            "tool-choice",
            Status::Warn,
            format!("cannot be forced to call a tool: {}", r.why()),
        );
        f = match fixed {
            Some(p) => f
                .detail("Without `tool_choice` the request goes through, and the model chooses.")
                .fixed(p),
            None => f.detail("Few harnesses force a tool, so this rarely matters."),
        };
        self.push(f);
    }

    async fn tool_schemas(&mut self) {
        const G: &str = "Tools";
        let request = tool_request(
            "Read the file /work/package.json with the Read tool.",
            claude_tools(),
        );
        let r = self.t.ask(&request, true, self.limit()).await;
        match judge(&r, "Read", "file_path", "package.json") {
            Verdict::Good(_) => {
                self.push(Finding::new(
                    G,
                    "tool-schemas",
                    Status::Ok,
                    "takes Claude Code's kind of tool definitions",
                ));
            }
            Verdict::Error(e) => {
                self.push(
                    Finding::new(G, "tool-schemas", Status::Fail, format!("refuses tool definitions shaped like Claude Code's: {e}"))
                        .detail("The probe's tools use `$schema`, `additionalProperties`, enums, nested arrays, `anyOf`, bounds and names such as `-A`, as Claude Code's do.")
                        .advice("llama.cpp turns a tool's schema into a grammar and rejects what it cannot express: update it, since support grows with each release. vLLM and Ollama pass schemas through."),
                );
            }
            _ => {
                self.push(
                    Finding::new(G, "tool-schemas", Status::Warn, "with Claude Code's kind of tool definitions in the request, it does not make the call")
                        .detail(format!("It wrote: {}", clip(&r.text(), 140)))
                        .detail("With one small tool it did call. A long list of tools overwhelms a small model: see how it does with the whole of Claude Code's."),
                );
            }
        }
        if self.opts.quick {
            return;
        }
        let request = tool_request("Call tool_63 with the input \"x\".", many_tools(64));
        let r = self.t.ask(&request, true, self.limit()).await;
        if matches!(judge(&r, "tool_63", "input", "x"), Verdict::Good(_)) {
            self.push(Finding::new(
                G,
                "tool-count",
                Status::Ok,
                "takes 64 tools at once, and picks the right one",
            ));
        } else if !r.ok() {
            self.push(
                Finding::new(
                    G,
                    "tool-count",
                    Status::Warn,
                    format!("refuses 64 tools at once: {}", r.why()),
                )
                .detail("Claude Code with several MCP servers sends this many."),
            );
        } else {
            self.push(
                Finding::new(
                    G,
                    "tool-count",
                    Status::Warn,
                    "with 64 tools to choose from, it does not pick the right one",
                )
                .detail(format!("It wrote: {}", clip(&r.text(), 140))),
            );
        }
    }

    // ---- Images ----

    async fn vision(&mut self) {
        const G: &str = "Images";
        self.begin("an image");
        let assumed = self
            .t
            .cfg
            .handle(&self.t.handle)
            .is_some_and(|r| r.model.vision);
        let seeing = self.t.with(
            Patch {
                vision: Some(true),
                ..Patch::default()
            }
            .applied(&self.t.cfg, &self.t.handle),
        );
        let request = json!({ "max_tokens": 1024, "messages": [{ "role": "user", "content": [
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": RED_PNG } },
            { "type": "text", "text": "What single color is this image? Answer with one word." }] }] });
        let r = seeing.ask(&request, true, self.limit()).await;
        let sees = r.ok() && r.text().to_lowercase().contains("red");
        if sees && assumed {
            self.push(Finding::new(G, "vision", Status::Ok, "sees an image"));
        } else if sees {
            self.push(
                Finding::new(
                    G,
                    "vision",
                    Status::Info,
                    "sees an image, though the config says `vision: false`",
                )
                .detail("Remove `vision: false` and Claude Code can send it screenshots."),
            );
        } else if r.ok() && r.stop.as_deref() == Some("max_tokens") {
            self.push(Finding::new(
                G,
                "vision",
                Status::Info,
                "ran out of tokens thinking, so images were not tested",
            ));
        } else if !assumed {
            self.push(Finding::new(
                G,
                "vision",
                Status::Info,
                "does not see images, and the config already says so",
            ));
        } else {
            let mut f = Finding::new(
                G,
                "vision",
                Status::Warn,
                if r.ok() {
                    format!(
                        "takes an image but does not see it: asked for its color, it wrote {}",
                        clip(&r.text(), 80)
                    )
                } else {
                    format!("refuses an image: {}", r.why())
                },
            );
            f = f.detail("Set `vision: false`: mmate then puts a note in the place of an image, so a screenshot does not stop the session. `imageModel` names a model that takes the request instead.");
            let blind = Patch {
                vision: Some(false),
                ..Patch::default()
            };
            f = if r.ok() {
                // It answered, and not from the picture: there is nothing to ask again.
                f.fixed_by(blind, "it answered without seeing the image")
            } else {
                let works = self
                    .solve(vec![blind], |t| {
                        let request = request.clone();
                        async move { t.ask(&request, true, Duration::from_secs(120)).await.ok() }
                    })
                    .await;
                match works {
                    Some(p) => f.fixed_by(
                        p,
                        "tried: the request passes with a note in place of the image",
                    ),
                    None => f,
                }
            };
            self.push(f);
        }
    }

    // ---- Reasoning ----

    /// One small request at an effort level, with the model's `levels` holding it, so that it goes as it is.
    async fn at_level(&self, level: &str) -> Reply {
        let mut levels = self
            .t
            .cfg
            .handle(&self.t.handle)
            .and_then(|r| r.model.reasoning.as_ref().map(|r| r.levels.clone()))
            .unwrap_or_default();
        if !levels.iter().any(|l| l == level) {
            levels.push(level.to_string());
        }
        let mut cfg = Patch {
            reasoning_levels: Some(levels),
            ..Patch::default()
        }
        .applied(&self.t.cfg, &self.t.handle);
        // `map` would turn the level asked for into another: the level itself is what is being tried.
        if let Some(r) = cfg
            .models
            .get_mut(&self.t.handle)
            .and_then(|m| m.reasoning.as_mut())
        {
            r.map.clear();
        }
        let t = self.t.with(cfg);
        let mut request = ask(2048, None, LEVEL_TASK);
        request["thinking"] = json!({ "type": "adaptive" });
        request["output_config"] = json!({ "effort": level });
        t.ask(&request, false, self.limit()).await
    }

    /// Whether the `reasoning.levels` of the config are the ones the server takes: each declared level is sent, and
    /// so are the usual ones next to them. A server that takes a level no model has checks nothing, so that is asked
    /// first.
    async fn reasoning(&mut self) {
        const G: &str = "Reasoning";
        let Some(rs) = self
            .t
            .cfg
            .handle(&self.t.handle)
            .and_then(|r| r.model.reasoning.clone())
            .filter(|r| !r.levels.is_empty() && r.effort.is_none())
        else {
            return;
        };
        self.begin("each reasoning level");
        // A level the server refuses is a client error: a 5xx, a timeout or a 429 says nothing about the level.
        let refused = |r: &Reply| (400..500).contains(&r.status) && r.status != 429;
        let control = self.at_level(GARBAGE).await;
        let off = match &rs.off {
            Some(crate::config::Off::Level(v)) => Some(v.as_str()),
            _ => None,
        };
        let usual = |declared: &[String]| -> Vec<String> {
            LEVELS
                .iter()
                .copied()
                .filter(|l| !declared.iter().any(|d| d == l) && Some(*l) != off)
                .map(String::from)
                .collect()
        };
        if control.ok() {
            let note =
                "It accepted a level no model has: it ignores the value or passes it on unchecked.";
            self.push(
                Finding::new(
                    G,
                    "reasoning",
                    Status::Info,
                    "takes any effort level, so the declared ones cannot be checked",
                )
                .detail(note),
            );
            let all = ranked(rs.levels.clone(), &usual(&rs.levels));
            self.measure_levels(&rs, all, true).await;
            return;
        }
        if !refused(&control) {
            self.push(Finding::new(
                G,
                "reasoning",
                Status::Info,
                format!("reasoning levels were not tested: {}", control.why()),
            ));
            return;
        }
        let mut accepted: Vec<String> = vec![];
        let mut refusing: Vec<(String, String)> = vec![];
        // A declared level that is neither taken nor refused (a 503, a timeout) is not known either way.
        let mut unknown: Vec<&str> = vec![];
        let tried: Vec<String> = rs.levels.iter().cloned().chain(usual(&rs.levels)).collect();
        for level in tried.iter().map(String::as_str) {
            let r = self.at_level(level).await;
            if r.ok() {
                accepted.push(level.to_string());
            } else if refused(&r) {
                refusing.push((level.to_string(), r.why()));
            } else if rs.levels.iter().any(|d| d == level) {
                unknown.push(level);
            }
        }
        let declared = |l: &str| rs.levels.iter().any(|d| d == l);
        let dropped: Vec<&(String, String)> =
            refusing.iter().filter(|(l, _)| declared(l)).collect();
        let extra: Vec<&str> = accepted
            .iter()
            .map(String::as_str)
            .filter(|l| !declared(l))
            .collect();
        if !dropped.is_empty() || !extra.is_empty() {
            let mut says = vec![];
            if !dropped.is_empty() {
                says.push(format!(
                    "declares {} the server refuses",
                    dropped
                        .iter()
                        .map(|(l, _)| format!("`{l}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if !extra.is_empty() {
                says.push(format!(
                    "takes {} that the config does not declare",
                    extra
                        .iter()
                        .map(|l| format!("`{l}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            let mut f = Finding::new(G, "reasoning", Status::Warn, says.join(" and "));
            if let Some((l, why)) = dropped.first() {
                f = f.detail(format!("`{l}`: {why}"));
            }
            // The levels the server took, lowest first.
            let levels = ranked(
                rs.levels
                    .iter()
                    .filter(|l| !dropped.iter().any(|(d, _)| d == *l))
                    .cloned()
                    .collect(),
                &extra.iter().map(|l| l.to_string()).collect::<Vec<_>>(),
            );
            let kept_by_map = dropped.iter().any(|(l, _)| rs.map.values().any(|v| v == l));
            f = if kept_by_map {
                f.detail("`reasoning.map` still points at a refused level: change it before dropping the level.")
            } else if levels.is_empty() {
                f
            } else {
                f.fixed_by(
                    Patch {
                        reasoning_levels: Some(levels),
                        ..Patch::default()
                    },
                    "tried: the levels the server refused are gone and the ones it took are in",
                )
            };
            self.push(f);
        } else if !unknown.is_empty() {
            self.push(
                Finding::new(
                    G,
                    "reasoning",
                    Status::Info,
                    format!(
                        "could not tell whether it takes {}: the replies were not an answer or a refusal",
                        unknown.iter().map(|l| format!("`{l}`")).collect::<Vec<_>>().join(", ")
                    ),
                )
                .detail("Run the probe again when the server is not busy."),
            );
        } else {
            self.push(Finding::new(
                G,
                "reasoning",
                Status::Ok,
                format!(
                    "takes each declared reasoning level ({})",
                    rs.levels.join(", ")
                ),
            ));
        }
        // A fix built without a declared level would drop it.
        if !unknown.is_empty() {
            self.push(Finding::new(
                G,
                "reasoning-effect",
                Status::Info,
                format!(
                    "not measured: could not tell whether it takes {}",
                    unknown
                        .iter()
                        .map(|l| format!("`{l}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
            return;
        }
        let taken = |l: &String| accepted.iter().any(|a| a == l);
        let levels = ranked(
            rs.levels.iter().filter(|l| taken(l)).cloned().collect(),
            &accepted
                .iter()
                .filter(|l| !rs.levels.contains(l))
                .cloned()
                .collect::<Vec<_>>(),
        );
        if !levels.is_empty() {
            self.measure_levels(&rs, levels, false).await;
        }
    }

    /// How much each level makes the model think, against no effort at all and, when the server takes one, a made-up
    /// level: three samples each, at temperature 0, since the temperature changes the thinking too.
    async fn measure_levels(&mut self, rs: &Reasoning, mut levels: Vec<String>, takes_any: bool) {
        const G: &str = "Reasoning";
        const SAMPLES: usize = 3;
        self.begin("how much each level thinks");
        if takes_any {
            levels.push(GARBAGE.into());
        }
        let handle = self.t.handle.clone();
        let args = |levels: Vec<String>, values: Vec<String>, temperature| EffortArgs {
            models: vec![handle.clone()],
            levels,
            values,
            temperature,
            samples: SAMPLES,
            parallel: SAMPLES,
            max_tokens: 8000,
            prompt: DEFAULT_PROMPT.to_string(),
        };
        let cfg = self.t.cfg.clone();
        let mut rows = vec![];
        let mut runs = vec![args(vec![], levels, Some(0.0))];
        if rs.off.is_some() {
            runs.push(args(vec!["off".into()], vec![], Some(0.0)));
        }
        // No temperature at all, to say what a client that sends none gets.
        runs.push(args(vec!["-".into()], vec![], None));
        for run in runs {
            let hot = run.temperature.is_none();
            match super::effort(&cfg, run, |_| {}).await {
                Ok(out) => rows.extend(out.into_iter().map(|r| (r, hot))),
                Err(e) => return self.push(Finding::new(G, "reasoning-effect", Status::Info, e)),
            }
        }
        let samples = |r: &Row| {
            r.outcomes
                .iter()
                .filter_map(|o| o.as_ref().ok())
                .cloned()
                .collect::<Vec<_>>()
        };
        // A refused `off` is a finding of its own. A busy server or a timeout refuses nothing, and fewer than two
        // samples say nothing.
        let errors = |r: &Row| {
            r.outcomes
                .iter()
                .filter_map(|o| o.as_ref().err())
                .cloned()
                .collect::<Vec<_>>()
        };
        let refusal = |e: &String| e.starts_with('4') && !e.starts_with("429");
        let refused_off = |r: &Row| {
            r.effort == "off" && errors(r).iter().filter(|e| refusal(e)).count() == r.outcomes.len()
        };
        let off_why = rows
            .iter()
            .find(|(r, _)| refused_off(r))
            .and_then(|(r, _)| errors(r).into_iter().next());
        let off_refused = off_why.is_some();
        rows.retain(|(r, _)| !refused_off(r));
        if let Some((r, _)) = rows.iter().find(|(r, _)| samples(r).len() < 2) {
            let why = errors(r).into_iter().next().unwrap_or_default();
            return self.push(Finding::new(
                G,
                "reasoning-effect",
                Status::Info,
                format!("could not measure what `{}` does: {why}", r.effort),
            ));
        }
        let all: Vec<_> = rows
            .iter()
            .filter(|(_, hot)| !*hot)
            .flat_map(|(r, _)| samples(r))
            .collect();
        // Thinking tokens or characters when every reply says, else what it wrote (which holds the thinking).
        let thought =
            all.iter().all(|s| s.reasoning.is_some()) && all.iter().any(|s| s.reasoning > Some(0));
        let unit = match (thought, all.iter().all(|s| s.reasoning_field.is_some())) {
            (true, true) => "thinking tokens",
            (true, false) => "characters of thinking",
            (false, _) => "output tokens",
        };
        let value = |r: &Row| {
            let v = samples(r)
                .iter()
                .map(|s| {
                    if thought {
                        s.reasoning.unwrap_or(0)
                    } else {
                        s.output_tokens
                    }
                })
                .collect();
            ladder::Range::of(v)
        };
        let find = |name: &str, hot: bool| {
            rows.iter()
                .find(|(r, h)| r.effort == name && *h == hot)
                .map(|(r, _)| value(r))
        };
        let none = find("-", false).unwrap_or(ladder::Range::of(vec![]));
        let measured = ladder::Measured {
            levels: rows
                .iter()
                .filter(|(r, hot)| {
                    !*hot && r.effort != "-" && r.effort != "off" && r.effort != GARBAGE
                })
                .map(|(r, _)| (r.effort.clone(), value(r)))
                .collect(),
            none,
            garbage: find(GARBAGE, false),
            off: find("off", false),
            off_refused,
        };
        let verdict = ladder::judge(rs, &measured);
        let spread = |r: ladder::Range| {
            if r.lo == r.hi {
                r.mid.to_string()
            } else {
                format!("{} ({}-{})", r.mid, r.lo, r.hi)
            }
        };
        let mut said = vec![format!("no effort {}", spread(none))];
        said.extend(
            measured
                .levels
                .iter()
                .map(|(l, v)| format!("{l} {}", spread(*v))),
        );
        said.extend(measured.off.map(|v| format!("off {}", spread(v))));
        said.extend(
            measured
                .garbage
                .map(|v| format!("a made-up level {}", spread(v))),
        );
        let mut f =
            Finding::new(G, "reasoning-effect", verdict.status, verdict.title).detail(format!(
                "median {unit} of {SAMPLES} at temperature 0: {}",
                said.join(", ")
            ));
        if let Some(hot) = find("-", true).filter(|h| !h.like(none)) {
            f = f.detail(format!(
                "Without a `temperature`, no effort gives {}: a client that sends none gets the provider's default, and thinks differently.",
                spread(hot)
            ));
        }
        if let Some(why) = off_why {
            f = f.detail(format!("`off`: {why}"));
        }
        if all.iter().any(|s| s.temperature != Some(0.0)) {
            f = f.detail("Some requests went without temperature 0 (refused or dropped), so these numbers vary more.");
        }
        if let Some(fix) = verdict.fix {
            f = f.fixed_by(
                Patch {
                    reasoning: Some(fix),
                    ..Patch::default()
                },
                format!("measured: the median of {SAMPLES} requests per value"),
            );
        }
        self.push(f);
    }

    // ---- Limits ----

    async fn context(&mut self) {
        const G: &str = "Limits";
        self.begin("long prompts (this can take minutes on a slow server)");
        let id = self
            .t
            .cfg
            .handle(&self.t.handle)
            .map(|r| r.model.id.clone())
            .unwrap_or_default();
        let assumed = self
            .t
            .cfg
            .handle(&self.t.handle)
            .and_then(|r| r.model.context)
            .unwrap_or(128_000);
        let listed = self
            .listed
            .as_ref()
            .and_then(|l| l.iter().find(|m| m.id == id).and_then(|m| m.context));
        let known = self.server.as_ref().and_then(|s| s.context);
        let ceiling = self.opts.context.min(assumed.max(2048));
        let mut sizes: Vec<u64> = [2_000u64, 8_000, 16_000, 32_000, 64_000, 128_000]
            .into_iter()
            .filter(|s| *s <= ceiling)
            .collect();
        if sizes.is_empty() {
            sizes.push(2_000);
        }
        // Tokens a line of the filler takes, learned from the first reply that reports its prompt.
        let mut per_line: Option<f64> = None;
        let (mut best, mut best_tokens): (Option<u64>, u64) = (None, 0);
        let mut speed: Option<f64> = None;
        let mut stopped: Option<Finding> = None;
        let mut last_ok_request: Option<Value> = None;
        for size in sizes {
            let lines = (size as f64 / per_line.unwrap_or(15.0)).max(1.0) as u64;
            let (first, last) = (
                format!("AMBER-{}", 1000 + size / 10),
                format!("COBALT-{}", 2000 + size / 10),
            );
            let text = long_text(lines, &first, &last);
            let request = ask(
                1024,
                Some("You are a careful assistant."),
                &format!(
                    "{text}\nWhat are the first and the last code word of the message above? Write them and nothing else."
                ),
            );
            let mut r = self.t.ask(&request, true, Duration::from_secs(900)).await;
            if r.status == 0 && !r.ok() {
                // A dropped connection can be the network's: once more before it is held against the server.
                r = self.t.ask(&request, true, Duration::from_secs(900)).await;
            }
            if !r.ok() {
                let (n, _) = limits_in(&r.why(), &r.raw);
                let dropped = r.status == 0;
                let mut f = Finding::new(
                    G,
                    "context",
                    // A hosted service's dropped connection is not a finding about the model.
                    if dropped && !self.self_hosted() {
                        Status::Warn
                    } else {
                        Status::Fail
                    },
                    if dropped {
                        format!(
                            "loses the connection on a prompt of about {} tokens: {}",
                            fmt_tokens(size),
                            r.why()
                        )
                    } else {
                        format!(
                            "refuses a prompt of about {} tokens: {}",
                            fmt_tokens(size),
                            r.why()
                        )
                    },
                );
                if let Some((n, proof)) = n.map(|n| (n, "the server's error says so")).or(known
                    .filter(|k| *k < size)
                    .map(|n| (n, "the server reports it")))
                {
                    f = f.detail(format!("Its context window is {} tokens.", fmt_tokens(n)));
                    f = f.fixed_by(
                        Patch {
                            context: Some(n),
                            ..Patch::default()
                        },
                        proof,
                    );
                }
                stopped = Some(f.advices(self.server_advice(CONTEXT_UP)));
                break;
            }
            let got = r.prompt_tokens.unwrap_or(0);
            let expected = per_line.map(|p| p * lines as f64);
            if per_line.is_none() && got > 0 {
                per_line = Some((got as f64 / (lines + 2) as f64).clamp(4.0, 80.0));
            }
            let text_back = r.text().to_uppercase();
            let both = text_back.contains(&first) && text_back.contains(&last);
            let cut = expected.is_some_and(|e| got > 0 && (got as f64) < e * 0.7);
            if cut || (!both && r.stop.as_deref() != Some("max_tokens")) {
                let mut f = Finding::new(
                    G,
                    "context",
                    Status::Fail,
                    if cut {
                        format!(
                            "silently cuts a prompt of about {} tokens to {}",
                            fmt_tokens(size),
                            fmt_tokens(got)
                        )
                    } else {
                        format!(
                            "does not keep a prompt of about {} tokens: it lost a code word from its start or end",
                            fmt_tokens(size)
                        )
                    },
                );
                f = f
                    .detail(format!("Asked for the first and the last code word of the message, it wrote: {}", clip(&r.text(), 100)))
                    .detail("The server drops what does not fit, without an error, so what goes missing is the start of Claude Code's prompt: its instructions.");
                // What the server counted of the prompt is what it kept: that is its window. Else the largest that worked.
                let limit = if cut && got > 0 {
                    Some((
                        got,
                        format!(
                            "the server read only {} tokens of a prompt of about {}",
                            fmt_tokens(got),
                            fmt_tokens(size)
                        ),
                    ))
                } else {
                    best.map(|ok| (ok, format!("a prompt of {} tokens worked and the next size did not: the real limit is between", fmt_tokens(ok))))
                };
                if let Some((n, proof)) = limit {
                    f = f
                        .detail(format!("Up to about {} tokens it worked: `context` makes Claude Code stay under that.", fmt_tokens(n)))
                        .fixed_by(Patch { context: Some(n), ..Patch::default() }, proof);
                }
                stopped = Some(f.advices(self.server_advice(CONTEXT_UP)));
                break;
            }
            best = Some(size);
            best_tokens = got.max(size);
            if let Some(first_ms) = r.first_ms {
                speed = Some(got.max(size) as f64 / (first_ms.max(1) as f64 / 1000.0));
            }
            last_ok_request = Some(request);
            // Stop before a step that would take minutes.
            if let Some(tps) = speed
                && size < ceiling
                && (size * 2) as f64 / tps > 180.0
            {
                self.push(
                    Finding::new(G, "context", Status::Info, format!("did not try more than {} tokens: reading {} would take over three minutes at this speed", fmt_tokens(size), fmt_tokens(size * 2)))
                        .detail("`--context N` raises the largest prompt tried."),
                );
                break;
            }
        }
        self.prefill = speed;
        let stopped_early = stopped.is_some();
        if let Some(f) = stopped {
            self.push(f);
        }
        if let Some(ok) = best {
            let mut f = Finding::new(
                G,
                "context-ok",
                Status::Ok,
                format!(
                    "keeps a prompt of {} tokens{}",
                    fmt_tokens(best_tokens.max(ok)),
                    if stopped_early {
                        ", the largest that worked"
                    } else {
                        ", the largest it was asked"
                    }
                ),
            );
            if let Some(listed) = listed {
                f = f.detail(format!(
                    "The server lists a context window of {} tokens.",
                    fmt_tokens(listed)
                ));
            }
            self.push(f);
        }
        if let Some(tps) = speed {
            let first = 13_000.0 / tps;
            self.push(
                Finding::new(G, "prefill", Status::Info, format!("reads a prompt at about {} tokens per second", fmt_tokens(tps as u64)))
                    .detail(format!(
                        "Claude Code's first request is about 13,000 tokens: {} before the first word, unless the server remembers the prompt.",
                        secs((first * 1000.0) as u64)
                    )),
            );
        }
        // The same prompt again: does the server remember it.
        if let (Some(request), Some(tps)) = (last_ok_request, speed) {
            let size = best_tokens as f64;
            if size / tps < 90.0 {
                let r = self.t.ask(&request, true, Duration::from_secs(900)).await;
                if r.ok() {
                    let cached = r.cached_tokens.unwrap_or(0);
                    let faster = r
                        .first_ms
                        .is_some_and(|f| (f as f64) < size / tps * 1000.0 * 0.5);
                    let took = r.first_ms.map(secs).unwrap_or_default();
                    if cached > 0 || faster {
                        self.push(Finding::new(
                            G,
                            "cache",
                            Status::Ok,
                            format!(
                                "remembers a prompt it has read: the same one took {took} the second time{}",
                                if cached > 0 { format!(", {} tokens cached", fmt_tokens(cached)) } else { String::new() }
                            ),
                        ));
                    } else {
                        let status = if self.self_hosted() {
                            Status::Warn
                        } else {
                            Status::Info
                        };
                        self.push(
                            Finding::new(G, "cache", status, "reads the whole prompt again each time")
                                .detail(format!("The same prompt took {took} the second time too."))
                                .detail("Claude Code resends the whole conversation on every turn, so every turn pays the full reading time.")
                                .advices(self.server_advice(CACHE_ON)),
                        );
                    }
                }
            }
        }
    }

    async fn concurrency(&mut self) {
        const G: &str = "Limits";
        self.begin("three requests at once");
        // A reply that takes a while, so that three together overlap on a server that can do them at once.
        let request = ask(
            2048,
            None,
            "Count from 1 to 150, separated by single spaces, and write nothing else.",
        );
        // One sample can be a queue's jitter, so a server found serial is asked once more.
        let mut seen = None;
        for _ in 0..2 {
            let t = self.t.clone();
            let replies = futures_util::future::join_all(
                (0..3).map(|_| t.ask(&request, true, Duration::from_secs(300))),
            )
            .await;
            if let Some(bad) = replies.iter().find(|r| !r.ok()) {
                self.push(
                    Finding::new(G, "parallel", Status::Warn, format!("failed when three requests came at once: {}", bad.why()))
                        .detail("Claude Code sends several requests at once: a title, a helper model, sub-agents.")
                        .advices(self.server_advice(PARALLEL_UP)),
                );
                return;
            }
            // Answering one at a time shows as the last request starting to answer after the first one is done.
            let latest_first = replies.iter().filter_map(|r| r.first_ms).max().unwrap_or(0);
            let earliest_end = replies.iter().map(|r| r.total_ms).min().unwrap_or(0);
            if latest_first <= earliest_end + 200 {
                seen = None;
                break;
            }
            seen = Some((latest_first, earliest_end));
        }
        match seen {
            Some((latest_first, earliest_end)) => self.push(
                Finding::new(
                    G,
                    "parallel",
                    Status::Warn,
                    format!(
                        "answers one request at a time: the third began to answer after {}, when the first was done after {}",
                        secs(latest_first),
                        secs(earliest_end)
                    ),
                )
                .detail("Claude Code's helper requests and sub-agents wait behind the main one.")
                .advices(self.server_advice(PARALLEL_UP)),
            ),
            None => self.push(Finding::new(G, "parallel", Status::Ok, "answers several requests at once")),
        }
    }
}

fn clip(text: &str, n: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > n {
        format!("{}...", one.chars().take(n).collect::<String>())
    } else if one.is_empty() {
        "(nothing)".into()
    } else {
        one
    }
}

fn fmt_tokens(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn tool_request(user: &str, tools: Vec<Value>) -> Value {
    json!({ "max_tokens": 1024, "system": "You are a coding assistant. Use the tools you are given when they help.",
        "tools": tools, "messages": [{ "role": "user", "content": user }] })
}

enum Verdict {
    Good(Block),
    BadArgs(String),
    Leaked(&'static str),
    NoCall(String),
    Error(String),
}

/// Whether a reply made the call it was asked to: the tool, with the argument holding what it should.
fn judge(r: &Reply, name: &str, key: &str, contains: &str) -> Verdict {
    let text = r.text();
    if let Some(e) = &r.error
        && e.contains(crate::translate::chat::LEAKED_TOOL_CALL)
    {
        let kind = LEAKED_CALLS
            .iter()
            .find(|(m, _)| text.contains(m))
            .map_or("a call written as text", |(_, k)| *k);
        return Verdict::Leaked(kind);
    }
    if !r.ok() {
        return Verdict::Error(r.why());
    }
    if let Some(call @ Block::Tool { args, .. }) = r
        .calls()
        .into_iter()
        .find(|c| matches!(c, Block::Tool { name: n, .. } if n == name))
    {
        return match call.input() {
            Some(v)
                if v[key]
                    .as_str()
                    .is_some_and(|s| s.to_lowercase().contains(&contains.to_lowercase())) =>
            {
                Verdict::Good(call.clone())
            }
            Some(_) | None => Verdict::BadArgs(args.clone()),
        };
    }
    if let Some((_, kind)) = LEAKED_CALLS.iter().find(|(m, _)| text.contains(m)) {
        return Verdict::Leaked(kind);
    }
    if text.contains(&format!("\"name\": \"{name}\""))
        || text.contains(&format!("\"name\":\"{name}\""))
    {
        return Verdict::Leaked("a JSON object with the tool's name");
    }
    Verdict::NoCall(text)
}

/// Runs the battery against `handle`, calling `emit` with each finding as it is made.
pub async fn run(
    cfg: Config,
    handle: &str,
    opts: &Opts,
    emit: &mut dyn FnMut(Event<'_>),
) -> Report {
    let mut cx = Ctx {
        t: Target::new(cfg.clone(), handle.to_string()),
        base: cfg,
        fix: Patch::default(),
        listed: None,
        opts,
        findings: vec![],
        emit,
        cold_ms: None,
        cold_out: None,
        prefill: None,
        tools_work: false,
        server: None,
    };
    cx.run().await;
    Report {
        handle: handle.to_string(),
        findings: cx.findings,
        fix: cx.fix,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_a_provider_names_in_its_error_are_read() {
        // OpenRouter, vLLM and llama.cpp word the same limits differently.
        let (ctx, out) = limits_in(
            "This endpoint's maximum context length is 16384 tokens. However, you requested about 32083 tokens (31059 of text input, 1024 in the output).",
            "",
        );
        assert_eq!((ctx, out), (Some(16384), None));
        let (ctx, out) = limits_in(
            "max_tokens must be less than or equal to 8192, but you asked for 32000",
            "",
        );
        assert_eq!((ctx, out), (None, Some(8192)));
        let (ctx, _) = limits_in(
            "the request exceeds the available context size",
            r#"{"n_prompt_tokens":9000,"n_ctx":4096}"#,
        );
        assert_eq!(ctx, Some(4096));
        assert_eq!(limits_in("something else went wrong", ""), (None, None));
    }
}
