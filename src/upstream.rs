//! What a provider is sent for one request: URL, headers and body, with the model's quirks applied.
//! The router and `probe` both build requests here, so a measurement sees what Claude Code would.

use crate::config::{
    Api, CLAUDE_CODE, CLAUDE_CODE_SYSTEM, HeaderEdit, HeaderSetting, Model, OAUTH_BETA, Off,
    Provider, Reasoning, Resolved, expand_env,
};
use http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};
use std::borrow::Cow;

/// What mmate calls itself to providers and to Anthropic, whatever the client was.
pub fn user_agent() -> String {
    format!("mmate/{}", env!("CARGO_PKG_VERSION"))
}

pub struct Prepared {
    pub url: String,
    pub headers: HeaderMap,
    /// In the provider's own format.
    pub body: Value,
    pub api: Api,
}

pub(crate) fn set_path(body: &mut Value, path: &str, value: Value) {
    let mut at = body;
    let mut parts = path.split('.').peekable();
    while let Some(key) = parts.next() {
        if !at.is_object() {
            *at = json!({});
        }
        if parts.peek().is_none() {
            at[key] = value;
            return;
        }
        at = at
            .as_object_mut()
            .expect("object")
            .entry(key)
            .or_insert(json!({}));
    }
}

fn merge(into: &mut Value, over: &Value) {
    match (into.as_object_mut(), over.as_object()) {
        (Some(a), Some(b)) => {
            for (k, v) in b {
                merge(a.entry(k).or_insert(Value::Null), v);
            }
        }
        _ => *into = over.clone(),
    }
}

/// Whether the current turn carries an image: the run of user messages after the last assistant one (tool
/// results included). A hook's output arrives as a user message of its own after the pasted image, so
/// the last message alone would miss it; an image from earlier history was already handled.
pub fn has_new_image(request: &Value) -> bool {
    fn any(v: &Value) -> bool {
        match v {
            Value::Array(items) => items.iter().any(any),
            Value::Object(map) => map.get("type").is_some_and(is_image) || map.values().any(any),
            _ => false,
        }
    }
    request["messages"].as_array().is_some_and(|m| {
        m.iter()
            .rev()
            .take_while(|msg| msg["role"] != "assistant")
            .any(any)
    })
}

/// The `type` of an image block of the Messages API, or of an image part of a chat or Responses request.
fn is_image(kind: &Value) -> bool {
    kind == "image" || kind == "image_url" || kind == "input_image"
}

fn strip_images(v: &mut Value) {
    match v {
        Value::Array(items) => {
            for item in items.iter_mut() {
                if is_image(&item["type"]) {
                    let text = if item["type"] == "input_image" {
                        "input_text"
                    } else {
                        "text"
                    };
                    let mut note = json!({ "type": text, "text": "[an image was here; this model cannot read images]" });
                    // The client's cache marker stays where the image was.
                    if let Some(mark) = item.get("cache_control") {
                        note["cache_control"] = mark.clone();
                    }
                    *item = note;
                } else {
                    strip_images(item);
                }
            }
        }
        Value::Object(map) => map.values_mut().for_each(strip_images),
        _ => {}
    }
}

/// What Claude Code adds to a request when it believes it talks to api.anthropic.com (ADR 0031), which it decides
/// from its own feature flags, so a session may carry some of it and another none: a `diagnostics` and a `thread`
/// field, a `scope` on `cache_control`, `eager_input_streaming` on tools, and the `advisor_*` tool of Anthropic's
/// own models. Only Anthropic's API knows them, some behind betas the router does not pass on, so a provider would
/// refuse the request or be offered a tool nothing answers. A request for a Claude model is sent as it is and never
/// comes here. A new one a later Claude Code adds goes in here too.
fn strip_first_party_only(body: &mut Value) {
    fn scope(v: &mut Value) {
        match v {
            Value::Array(items) => items.iter_mut().for_each(scope),
            Value::Object(map) => {
                if let Some(Value::Object(marker)) = map.get_mut("cache_control") {
                    marker.remove("scope");
                }
                map.values_mut().for_each(scope);
            }
            _ => {}
        }
    }
    if let Some(map) = body.as_object_mut() {
        map.remove("diagnostics");
        map.remove("thread");
    }
    // `get_mut`: indexing a missing key would add it as `null`.
    if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
        tools.retain(|t| {
            !t["type"]
                .as_str()
                .is_some_and(|t| t.starts_with("advisor_"))
        });
        for tool in tools {
            if let Some(map) = tool.as_object_mut() {
                map.remove("eager_input_streaming");
            }
        }
    }
    // The billing line leads the system prompt, and `cch`, the prompt id and the turn counters in it change on every
    // request: a provider that caches the prompt by its prefix would reuse nothing past it, the conversation included
    // (82% of a three-turn prompt shared, against 99.8%). What it said before is `cc_version` and `cc_entrypoint`.
    if let Some(Value::String(text)) = body
        .get_mut("system")
        .and_then(|s| s.get_mut(0))
        .and_then(|block| block.get_mut("text"))
        && let Some(fields) = text.strip_prefix("x-anthropic-billing-header:")
    {
        let kept: String = fields
            .split(';')
            .map(str::trim)
            .filter(|f| f.starts_with("cc_version=") || f.starts_with("cc_entrypoint="))
            .map(|f| format!(" {f};"))
            .collect();
        *text = format!("x-anthropic-billing-header:{kept}");
    }
    scope(body);
}

#[cfg(feature = "native")]
/// A failed request as text: what went wrong (connection refused, timed out), never the URL, which can carry a key.
pub fn why(e: &reqwest::Error) -> String {
    let mut text = e.to_string();
    let mut cause = std::error::Error::source(e);
    while let Some(c) = cause {
        text += &format!(": {c}");
        cause = c.source();
    }
    match e.url() {
        Some(url) => text.replace(url.as_str(), "<url>"),
        None => text,
    }
}

#[cfg(feature = "native")]
/// A URL for a debug dump: no user or password, and no value of a query parameter that looks like a secret.
pub fn redacted(url: &str) -> String {
    let Ok(mut u) = reqwest::Url::parse(url) else {
        return "<not a URL>".into();
    };
    let _ = u.set_username("");
    let _ = u.set_password(None);
    let pairs: Vec<(String, String)> = u
        .query_pairs()
        .map(|(k, v)| {
            let secret = ["key", "token", "secret", "auth", "sig", "pass"]
                .iter()
                .any(|s| k.to_ascii_lowercase().contains(s));
            (
                k.to_string(),
                if secret {
                    "REDACTED".into()
                } else {
                    v.to_string()
                },
            )
        })
        .collect();
    if !pairs.is_empty() {
        u.query_pairs_mut().clear().extend_pairs(pairs);
    }
    u.to_string()
}

fn set_header(headers: &mut HeaderMap, name: &str, value: &str) {
    if let (Ok(n), Ok(v)) = (HeaderName::try_from(name), HeaderValue::from_str(value)) {
        headers.insert(n, v);
    }
}

/// Whether the request's last message is the agent's own loop (a tool result) and not the user's words. In a
/// Responses request a tool's output is an item of `input` with no role, and Codex adds a hook's context as a
/// `developer` message after it or after the prompt.
///
/// shortcut: what an agent writes as the user's own message counts as the user's, as Codex's compaction prompt,
/// its summary and its sub-agent notices do; tell them apart only if a provider bills by it and it shows.
fn last_message_is_tool_result(request: &Value) -> bool {
    let last = request["messages"].as_array().and_then(|m| m.last());
    let Some(last) = last.or_else(|| {
        let input = request["input"].as_array()?;
        input
            .iter()
            .rfind(|i| i["role"] != "developer" && i["role"] != "system")
    }) else {
        return false;
    };
    last["role"] != "user"
        || last["content"].as_array().is_some_and(|parts| {
            !parts.is_empty() && parts.iter().all(|p| p["type"] == "tool_result")
        })
}

/// Whether any message of the request carries an image, tool results included.
fn has_image(request: &Value) -> bool {
    fn any(v: &Value) -> bool {
        match v {
            Value::Array(items) => items.iter().any(any),
            Value::Object(map) => map.get("type").is_some_and(is_image) || map.values().any(any),
            _ => false,
        }
    }
    any(&request["messages"]) || any(&request["input"])
}

/// The body as the provider takes it: compressed when the provider asks for it, with the header that says so.
#[cfg_attr(not(feature = "native"), allow(unused_variables))]
pub fn encode(p: &Provider, headers: &mut HeaderMap, body: Vec<u8>) -> Vec<u8> {
    match p.compress {
        #[cfg(feature = "native")]
        Some(crate::config::Compress::Zstd) => match zstd::encode_all(&body[..], 3) {
            Ok(z) => {
                headers.insert("content-encoding", "zstd".parse().expect("header value"));
                z
            }
            Err(_) => body,
        },
        // No zstd without the native part: the body goes as it is, which every provider takes.
        #[cfg(not(feature = "native"))]
        Some(crate::config::Compress::Zstd) => body,
        None => body,
    }
}

/// Puts a text block first (`front`) or last in the system prompt, keeping what the client sent in order.
fn add_system_block(body: &mut Value, text: &str, front: bool) {
    let block = json!({ "type": "text", "text": text });
    let mut blocks = match body["system"].take() {
        Value::String(s) if !s.is_empty() => vec![json!({ "type": "text", "text": s })],
        Value::Array(a) => a,
        _ => vec![],
    };
    if front {
        blocks.insert(0, block);
    } else {
        blocks.push(block);
    }
    body["system"] = Value::Array(blocks);
}

/// Puts `prefix` first in the system prompt unless it is already there.
fn add_system_prefix(body: &mut Value, prefix: &str) {
    let first = match &body["system"] {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.first().and_then(|b| b["text"].as_str()).map(String::from),
        _ => None,
    };
    if !first.is_some_and(|t| t.starts_with(prefix)) {
        add_system_block(body, prefix, true);
    }
}

/// The provider's key: the environment variable when it is set, else the stored credential.
fn key(
    p: &Provider,
    env: &dyn Fn(&str) -> Option<String>,
    credential: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let found = |name: Option<&str>, look: &dyn Fn(&str) -> Option<String>| {
        name.and_then(look).filter(|k| !k.is_empty())
    };
    found(p.auth.env.as_deref(), env).or_else(|| found(p.auth.credential.as_deref(), credential))
}

/// The provider as its key has to be sent. The `claude-code` login is a subscription token, not an API key, so it
/// takes more than the key in `x-api-key`: Anthropic answers 401 to that, 400 without a version and 429 without the
/// system line. What the config sets itself stays. While the `env` variable is set its value is the key, so this asks
/// `env`, which the WebAssembly host answers from its own secrets.
fn with_claude_login<'a>(
    p: &'a Provider,
    env: &dyn Fn(&str) -> Option<String>,
) -> Cow<'a, Provider> {
    let from_env = p.auth.env.as_deref().and_then(env);
    if p.api != Api::Messages
        || p.auth.credential.as_deref() != Some(CLAUDE_CODE)
        || from_env.is_some_and(|k| !k.is_empty())
    {
        return Cow::Borrowed(p);
    }
    let mut p = p.clone();
    p.auth.header.get_or_insert_with(|| "authorization".into());
    p.system_prefix
        .get_or_insert_with(|| CLAUDE_CODE_SYSTEM.into());
    // The name as the config spells it, so that one header is not set twice.
    let spelled = |name: &str| {
        let key = p.headers.keys().find(|k| k.eq_ignore_ascii_case(name));
        key.cloned().unwrap_or_else(|| name.to_string())
    };
    let (version, beta) = (spelled("anthropic-version"), spelled("anthropic-beta"));
    p.headers
        .entry(version)
        .or_insert_with(|| Some(HeaderSetting::Value("2023-06-01".into())));
    // An edit keeps the betas the client sent, which fields of its request need.
    if let Some(HeaderSetting::Edit(edit)) = p
        .headers
        .entry(beta)
        .or_insert_with(|| Some(HeaderSetting::Edit(HeaderEdit::default())))
        && !edit.removes(OAUTH_BETA)
    {
        edit.add.push(OAUTH_BETA.into());
    }
    Cow::Owned(p)
}

/// Why a provider that needs a key has none, with what to do about it. `None` when it has one, or
/// needs none.
pub fn missing_key(
    name: &str,
    p: &Provider,
    env: &dyn Fn(&str) -> Option<String>,
    credential: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let a = &p.auth;
    if (a.env.is_none() && a.credential.is_none()) || key(p, env, credential).is_some() {
        return None;
    }
    let stored = a.credential.as_deref().unwrap_or(name);
    let fix = match stored {
        crate::config::CODEX => "sign in with 'codex login'".to_string(),
        crate::config::CLAUDE_CODE => "sign in with 'claude auth login'".to_string(),
        s if s.starts_with("opencode:") => "sign in to it in opencode again".to_string(),
        s if a.credential.is_some() => format!("store the key with 'mmate auth add {s}'"),
        s => format!(
            "store the key with 'mmate auth add {s}' and set \"auth\": {{ \"credential\": \"{s}\" }} on provider \"{name}\""
        ),
    };
    Some(match &a.env {
        Some(var) => format!("{var} is not set in the router's environment; {fix}"),
        None => format!("provider \"{name}\" has no key: {fix}"),
    })
}

/// Headers a client names its conversation in: Claude Code's own, then the ones Codex and the
/// providers' own clients use.
const SESSION_HEADERS: [&str; 5] = [
    "x-claude-code-session-id",
    "session_id",
    "session-id",
    "x-session-id",
    "x-opencode-session",
];

/// The id of the client's conversation: a header it sends, else the `prompt_cache_key` of a Responses
/// request (Codex sets it to its conversation id). Providers that route by session need it.
pub fn session_of(client: &HeaderMap, body: Option<&Value>) -> Option<String> {
    SESSION_HEADERS
        .iter()
        .find_map(|name| client.get(*name).and_then(|v| v.to_str().ok()))
        .map(str::to_string)
        .or_else(|| {
            body?["prompt_cache_key"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

pub fn headers(
    client: &HeaderMap,
    session: Option<&str>,
    p: &Provider,
    env: &dyn Fn(&str) -> Option<String>,
    credential: &dyn Fn(&str) -> Option<String>,
) -> HeaderMap {
    let p = with_claude_login(p, env);
    let mut out = HeaderMap::new();
    for name in &p.forward_headers {
        if let (Ok(n), Some(v)) = (
            HeaderName::try_from(name.as_str()),
            client.get(name.as_str()),
        ) {
            out.insert(n, v.clone());
        }
    }
    if let Some(id) = session.and_then(|s| HeaderValue::from_str(s).ok()) {
        for name in &p.session_headers {
            if let Ok(n) = HeaderName::try_from(name.as_str()) {
                out.insert(n, id.clone());
            }
        }
    }
    if let Ok(v) = HeaderValue::from_str(&user_agent()) {
        out.insert(HeaderName::from_static("user-agent"), v);
    }
    for (name, value) in &p.headers {
        let Ok(n) = HeaderName::try_from(name.as_str()) else {
            continue;
        };
        match value {
            Some(HeaderSetting::Value(value)) => {
                if let Ok(v) = HeaderValue::from_str(&expand_env(value, env)) {
                    out.insert(n, v);
                }
            }
            Some(HeaderSetting::Edit(edit)) => {
                let list = client.get(&n).and_then(|v| v.to_str().ok()).unwrap_or("");
                match HeaderValue::from_str(&edit.apply(list)) {
                    Ok(v) if !v.is_empty() => out.insert(n, v),
                    _ => out.remove(n),
                };
            }
            None => {
                out.remove(n);
            }
        }
    }
    if let Some(key) = key(&p, env, credential) {
        let name = p
            .auth
            .header
            .as_deref()
            .unwrap_or(match p.api {
                Api::Messages => "x-api-key",
                Api::Gemini => "x-goog-api-key",
                Api::Chat | Api::Responses => "authorization",
            })
            .to_ascii_lowercase();
        let value = if name == "authorization" {
            format!("Bearer {key}")
        } else {
            key
        };
        if let (Ok(n), Ok(v)) = (
            HeaderName::try_from(name.as_str()),
            HeaderValue::from_str(&value),
        ) {
            out.insert(n, v);
        }
    }
    out
}

/// Replaces `find` with `with` in the strings `path` reaches (`system.*.text`: `*` takes every
/// array element or object key); with no path, in every string of the body.
fn replace_text(v: &mut Value, path: Option<&str>, find: &str, with: &str) {
    let (step, rest) = match path {
        Some(p) => match p.split_once('.') {
            Some((step, rest)) => (Some(step), Some(rest)),
            None => (Some(p), None),
        },
        None => (None, None),
    };
    match (v, step) {
        (Value::String(s), _) if s.contains(find) && (step.is_none()) => *s = s.replace(find, with),
        (Value::Array(items), None) => items
            .iter_mut()
            .for_each(|i| replace_text(i, None, find, with)),
        (Value::Object(map), None) => map
            .values_mut()
            .for_each(|i| replace_text(i, None, find, with)),
        (Value::Array(items), Some(step)) => {
            for (i, item) in items.iter_mut().enumerate() {
                if step == "*" || step.parse() == Ok(i) {
                    replace_text_at(item, rest, find, with);
                }
            }
        }
        (Value::Object(map), Some(step)) => {
            for (key, item) in map.iter_mut() {
                if step == "*" || step == key {
                    replace_text_at(item, rest, find, with);
                }
            }
        }
        _ => {}
    }
}

/// What is left of a path after a step: a string at its end is replaced, anything else goes on.
fn replace_text_at(v: &mut Value, rest: Option<&str>, find: &str, with: &str) {
    match (v, rest) {
        (Value::String(s), None) => *s = s.replace(find, with),
        (v, Some(_)) => replace_text(v, rest, find, with),
        _ => {}
    }
}

fn apply_reasoning(body: &mut Value, r: &Reasoning, api: Api, claude_level: Option<&str>) {
    let param = r.param.as_deref().unwrap_or(match api {
        Api::Messages => "output_config.effort",
        Api::Chat => "reasoning_effort",
        Api::Responses => "reasoning.effort",
        Api::Gemini => "generationConfig.thinkingConfig.thinkingLevel",
    });
    match claude_level {
        Some("off") => match &r.off {
            Some(Off::Level(v)) => set_path(body, param, json!(v)),
            Some(Off::Param { param, value }) => set_path(body, param, value.clone()),
            None => {}
        },
        Some(level) => set_path(body, param, json!(r.level_for(level))),
        None => {}
    }
}

/// `anthropic` is what Claude Code (or the classifier) sent; `count` asks for the token count instead of a reply.
pub fn prepare(
    r: &Resolved,
    anthropic: &Value,
    client: &HeaderMap,
    env: &dyn Fn(&str) -> Option<String>,
    credential: &dyn Fn(&str) -> Option<String>,
    count: bool,
) -> Prepared {
    let provider = with_claude_login(r.provider, env);
    let (p, m) = (&*provider, r.model);
    let mut src = anthropic.clone();
    strip_first_party_only(&mut src);
    let level = src["output_config"]["effort"]
        .as_str()
        // Codex's `none` is `off`: Claude has no effort by that name.
        .map(|l| match l {
            "none" if p.api == Api::Messages && claude_version(&m.id).is_some() => {
                "off".to_string()
            }
            l => l.to_string(),
        });
    src["model"] = json!(m.id);
    // The router did this already, to log it: the VS Code core comes here with no router before it.
    if reads_as_claude(p, m) {
        crate::translate::for_anthropic(&mut src);
    }
    crate::translate::object_inputs(&mut src);
    // What could not be carried is in `translate::gaps`, which the router logs.
    if p.api.translated() {
        crate::translate::unfold_documents(&mut src, p.api, true);
    }
    if !m.vision {
        strip_images(&mut src);
    }
    if let (Some(cap), Some(asked)) = (m.max_output, src["max_tokens"].as_u64())
        && asked > cap
    {
        src["max_tokens"] = json!(cap);
    }
    // Only a request that may call tools has a harness's tools to be told about: titles, summaries and a
    // request that forbids tools (`tool_choice: none`) stay as sent. The client's own blocks keep their place.
    if let Some(text) = m.instructions.as_ref().or(p.instructions.as_ref())
        && !text.trim().is_empty()
        && src["tools"].as_array().is_some_and(|t| !t.is_empty())
        && src["tool_choice"]["type"] != "none"
    {
        add_system_block(&mut src, text, false);
    }
    let mut body = match p.api {
        Api::Messages => {
            // The level is re-set below from the model's own setup, so what Claude Code sent goes first.
            if let Some(cfg) = src.get_mut("output_config").and_then(Value::as_object_mut) {
                cfg.remove("effort");
            }
            if src["output_config"]
                .as_object()
                .is_some_and(|o| o.is_empty())
            {
                src.as_object_mut().expect("object").remove("output_config");
            }
            src
        }
        Api::Chat => crate::translate::chat::request(&src, &m.id, p.cache_control),
        Api::Responses => {
            let mut body = crate::translate::responses::request(&src, &m.id);
            // A model with no reasoning setup may refuse the parameter.
            if m.reasoning.is_none()
                && let Some(map) = body.as_object_mut()
            {
                map.remove("reasoning");
                map.remove("include");
            }
            body
        }
        Api::Gemini => {
            let mut body = crate::translate::gemini::request(&src);
            // A model with no reasoning setup may refuse the parameter.
            if m.reasoning.is_none()
                && let Some(config) = body
                    .pointer_mut("/generationConfig")
                    .and_then(Value::as_object_mut)
            {
                config.remove("thinkingConfig");
            }
            body
        }
    };
    // A pinned effort is sent whatever the request asked, and also when it asked nothing.
    let pinned = m.reasoning.as_ref().and_then(|r| r.effort.as_deref());
    if let (Some(rs), Some(l)) = (&m.reasoning, pinned.or(level.as_deref())) {
        apply_reasoning(&mut body, rs, p.api, Some(l));
    } else if p.api == Api::Messages
        && let Some(l) = level.as_deref().filter(|l| !matches!(*l, "off" | "none"))
    {
        set_path(&mut body, "output_config.effort", json!(l));
    }
    if let Some(prefix) = &p.system_prefix
        && p.api == Api::Messages
    {
        add_system_prefix(&mut body, prefix);
    }
    let session = session_of(client, None);
    configure(p, m, &mut body, session.as_deref());
    let url = match (p.api, count) {
        (Api::Messages, false) => p.url("/v1/messages"),
        (Api::Messages, true) => p.url("/v1/messages/count_tokens"),
        (Api::Chat, _) => p.url("/chat/completions"),
        (Api::Responses, _) => p.url("/responses"),
        // The model is part of the address, and streaming a different one.
        (Api::Gemini, _) => {
            let method = if anthropic["stream"] == true {
                "streamGenerateContent?alt=sse"
            } else {
                "generateContent"
            };
            p.url(&format!(
                "/models/{}:{method}",
                m.id.trim_start_matches("models/")
            ))
        }
    };
    let mut headers = headers(client, session.as_deref(), r.provider, env, credential);
    // The Messages API requires it, and the client's own is not passed on (a chat or Responses client sends none).
    // What the config says, even `null`, wins.
    if p.api == Api::Messages
        && !headers.contains_key("anthropic-version")
        && !p
            .headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("anthropic-version"))
    {
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    mark(p, &mut headers, anthropic);
    Prepared {
        url,
        headers,
        body,
        api: p.api,
    }
}

/// What a chat provider is sent for a chat client's request: the client's own body, with the model's quirks
/// applied as `prepare` applies them.
pub fn prepare_chat(
    r: &Resolved,
    request: &Value,
    client: &HeaderMap,
    env: &dyn Fn(&str) -> Option<String>,
    credential: &dyn Fn(&str) -> Option<String>,
) -> Prepared {
    let (p, m) = (r.provider, r.model);
    let mut body = request.clone();
    body["model"] = json!(m.id);
    if !m.vision {
        strip_images(&mut body);
    }
    if let Some(cap) = m.max_output {
        for key in ["max_tokens", "max_completion_tokens"] {
            if body[key].as_u64().is_some_and(|asked| asked > cap) {
                body[key] = json!(cap);
            }
        }
    }
    if let Some(text) = m.instructions.as_ref().or(p.instructions.as_ref())
        && !text.trim().is_empty()
        && body["tools"].as_array().is_some_and(|t| !t.is_empty())
        && body["tool_choice"] != "none"
    {
        add_chat_instructions(&mut body, text);
    }
    if let Some(rs) = &m.reasoning {
        let asked = body["reasoning_effort"].as_str().map(|e| match e {
            "none" => "off",
            "minimal" if !rs.levels.iter().any(|l| l == e) => "low",
            e => e,
        });
        match rs.effort.as_deref().or(asked).map(str::to_string) {
            // No way to turn reasoning off: the provider reads what the client sent.
            Some(level) if level == "off" && rs.off.is_none() => {}
            Some(level) => {
                if let Some(map) = body.as_object_mut() {
                    map.remove("reasoning_effort");
                }
                apply_reasoning(&mut body, rs, Api::Chat, Some(&level));
            }
            None => {}
        }
    }
    let session = session_of(client, Some(request));
    configure(p, m, &mut body, session.as_deref());
    let mut headers = headers(client, session.as_deref(), p, env, credential);
    mark(p, &mut headers, request);
    Prepared {
        url: p.url("/chat/completions"),
        headers,
        body,
        api: Api::Chat,
    }
}

/// What a Responses provider is sent for a Responses client's request: the client's own body, with what the config
/// sets for the model and its provider. `instructions` is not added (ADR 0024).
pub fn prepare_responses(
    r: &Resolved,
    mut body: Value,
    client: &HeaderMap,
    env: &dyn Fn(&str) -> Option<String>,
    credential: &dyn Fn(&str) -> Option<String>,
) -> Prepared {
    let (p, m) = (r.provider, r.model);
    let session = session_of(client, Some(&body));
    let mut headers = headers(client, session.as_deref(), p, env, credential);
    mark(p, &mut headers, &body);
    body["model"] = json!(m.id);
    if !m.vision {
        strip_images(&mut body);
    }
    if let Some(cap) = m.max_output
        && body["max_output_tokens"].as_u64().is_some_and(|n| n > cap)
    {
        body["max_output_tokens"] = json!(cap);
    }
    // The client's effort goes as it is; a pinned one wins over it.
    if let Some(rs) = &m.reasoning
        && let Some(level) = rs.effort.as_deref()
        && !(level == "off" && rs.off.is_none())
    {
        if let Some(asked) = body.get_mut("reasoning").and_then(Value::as_object_mut) {
            asked.remove("effort");
        }
        apply_reasoning(&mut body, rs, Api::Responses, Some(level));
    }
    // Codex chooses its `prompt_cache_key`, or none, apart from its `session-id` header (a reviewer's, a fork's).
    let own_key = p.session_body.as_deref() == Some("prompt_cache_key");
    let session = session.filter(|_| !own_key);
    configure(p, m, &mut body, session.as_deref());
    Prepared {
        url: p.url("/responses"),
        headers,
        body,
        api: Api::Responses,
    }
}

/// Adds the configured instructions to the system message a chat request starts with, or starts it with one:
/// some models take a single system message only.
fn add_chat_instructions(body: &mut Value, text: &str) {
    let Some(messages) = body["messages"].as_array_mut() else {
        return;
    };
    if let Some(first) = messages
        .first_mut()
        .filter(|m| m["role"] == "system" || m["role"] == "developer")
    {
        match &mut first["content"] {
            Value::String(s) => {
                *s = format!("{s}\n\n{text}");
                return;
            }
            Value::Array(parts) => {
                parts.push(json!({ "type": "text", "text": text }));
                return;
            }
            _ => {}
        }
    }
    messages.insert(0, json!({ "role": "system", "content": text }));
}

/// The last steps of every body, whatever made it: what the config adds, renames, drops and rewrites.
fn configure(p: &Provider, m: &Model, body: &mut Value, session: Option<&str>) {
    if let Some(over) = &p.body {
        merge(body, over);
    }
    if let Some(over) = &m.body {
        merge(body, over);
    }
    if let (Some(path), Some(id)) = (&p.session_body, session) {
        set_path(body, path, json!(id));
    }
    if let Some(name) = &m.max_tokens_param
        && name != "max_tokens"
        && let Some(map) = body.as_object_mut()
        && let Some(v) = map.remove("max_tokens")
    {
        map.insert(name.clone(), v);
    }
    let drop = m.drop.as_ref().unwrap_or(&p.drop);
    if let Some(map) = body.as_object_mut() {
        for field in drop {
            map.remove(field);
        }
    }
    if p.api == Api::Gemini {
        drop_gemini(body, drop);
    }
    for rule in &p.replace {
        replace_text(body, rule.path.as_deref(), &rule.find, &rule.with);
    }
}

/// `drop` names a setting as the other APIs do; Gemini has most of them one level down, under its own names.
fn drop_gemini(body: &mut Value, drop: &[String]) {
    for field in drop {
        let name = match field.as_str() {
            "temperature" => "temperature",
            "top_p" => "topP",
            "top_k" => "topK",
            "stop" | "stop_sequences" => "stopSequences",
            "max_tokens" => "maxOutputTokens",
            "tool_choice" => {
                body.as_object_mut().map(|b| b.remove("toolConfig"));
                continue;
            }
            _ => continue,
        };
        if let Some(config) = body
            .pointer_mut("/generationConfig")
            .and_then(Value::as_object_mut)
        {
            config.remove(name);
        }
    }
}

/// Marks the prompt cache ([`crate::translate::mark_cache`]) of a request whose client marks none, unless the config's
/// `body` sets `cache_control` itself: a block marker that lives a shorter time than that one is refused.
pub fn mark_cache(r: &Resolved, body: &mut Value) {
    let set = |b: &Option<Value>| b.as_ref().is_some_and(|b| !b["cache_control"].is_null());
    if !set(&r.provider.body) && !set(&r.model.body) {
        crate::translate::mark_cache(body);
    }
}

/// The version in a Claude model's id: `(4, 7)` for `claude-opus-4-7`, and `(0, 0)` for a Claude whose id has no number
/// (`claude-mythos-preview`), so it is sent nothing an old one would refuse. `None` for another model.
pub fn claude_version(id: &str) -> Option<(u64, u64)> {
    // `anthropic/claude-…` and `us.anthropic.claude-…` are Claude; `qwen3-claude-4.7-distill` is not.
    let (before, version) = id.split_once("claude")?;
    if !before.is_empty() && !before.ends_with(['/', '.']) {
        return None;
    }
    let mut numbers = version
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse::<u64>().ok());
    let major = numbers.next().unwrap_or(0);
    // In `claude-sonnet-4-20250514` the second number is a date, not a minor version.
    Some((major, numbers.next().filter(|n| *n <= 99).unwrap_or(0)))
}

/// Asks a Claude to return its thinking summarized, for a client that wants to read it: from 4.7 on it returns none
/// otherwise. On 4.6 to 4.8, which do not think unless asked, this turns thinking on; later ones think anyway.
/// `body` is what [`prepare`] made of `request`, so the config's `body` and `drop` have had their say: a `thinking`
/// of theirs only gets a `display`. `false`: the summary cannot be asked for. Any other model is sent nothing and
/// returns what it returns.
/// ([What each model accepts](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration).)
pub fn show_thinking(r: &Resolved, request: &Value, body: &mut Value) -> bool {
    let Some(version) = claude_version(&r.model.id).filter(|_| r.provider.api == Api::Messages)
    else {
        return true;
    };
    let pinned = r.model.reasoning.as_ref().and_then(|r| r.effort.as_deref());
    let effort = pinned.or(request["output_config"]["effort"].as_str());
    let off = matches!(effort, Some("off" | "none"));
    match body["thinking"]["type"].as_str() {
        Some("adaptive" | "enabled") => {}
        // No reasoning was asked for, so none is turned on where it is off by default.
        _ if off && version < (5, 0) => return true,
        None if body["thinking"].is_null() => {
            let drop = r.model.drop.as_ref().unwrap_or(&r.provider.drop);
            // While it thinks, 4.6 takes no `temperature` but 1, no `top_p` under 0.95 and no `top_k`.
            let under = |key: &str, min: f64| body[key].as_f64().is_some_and(|v| v < min);
            let sampled =
                under("temperature", 1.0) || under("top_p", 0.95) || !body["top_k"].is_null();
            if version < (4, 6)
                || (version == (4, 6) && sampled)
                || drop.iter().any(|f| f == "thinking")
            {
                return false;
            }
            body["thinking"] = json!({ "type": "adaptive" });
        }
        // `disabled` and `between_tools` refuse a `display`.
        _ => return false,
    }
    if body["thinking"]["display"].is_null() {
        body["thinking"]["display"] = json!("summarized");
    }
    body["thinking"]["display"] == "summarized"
}

/// Whether a Claude reads the request, at Anthropic or behind a gateway: it takes only its own thinking
/// signatures and plain call ids.
pub fn reads_as_claude(p: &Provider, m: &Model) -> bool {
    p.api == Api::Messages
        && (p.base_url.contains("//api.anthropic.com") || m.id.contains("claude"))
}

/// The headers that say what a request carries, for the providers that ask for them.
fn mark(p: &Provider, headers: &mut HeaderMap, request: &Value) {
    if let Some(name) = &p.initiator_header {
        let agent = last_message_is_tool_result(request);
        set_header(headers, name, if agent { "agent" } else { "user" });
    }
    if let Some(name) = &p.vision_header
        && has_image(request)
    {
        set_header(headers, name, "true");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn cfg(models: &str, provider_extra: &str) -> Config {
        Config::parse(&format!(
            r#"{{ "sources": {{ "codex": false }}, "providers": {{ "a": {{ "api": "messages", "baseUrl": "http://a", "auth": {{ "env": "K" }} {provider_extra} }}, "o": {{ "api": "chat", "baseUrl": "http://o/v1", "auth": {{ "env": "K" }} }} }}, "models": {models} }}"#
        ))
        .unwrap()
    }
    fn env(n: &str) -> Option<String> {
        (n == "K").then(|| "secret".into())
    }
    fn no_credential(_: &str) -> Option<String> {
        None
    }
    fn req(effort: &str) -> Value {
        json!({ "model": "x", "max_tokens": 9000, "metadata": { "user_id": "u" }, "safeguards": [1], "output_config": { "effort": effort }, "messages": [{ "role": "user", "content": "hi" }] })
    }

    #[test]
    fn gemini_drops_settings_under_its_own_names_and_asks_for_thoughts_only_when_set_up() {
        let c = cfg(
            r#"{ "m": { "provider": "g", "id": "gemini-x", "drop": ["temperature", "stop", "tool_choice"] },
                 "r": { "provider": "g", "id": "gemini-y", "reasoning": { "levels": ["low", "high"] } } }"#,
            r#"}, "g": { "api": "gemini", "baseUrl": "http://g/v1beta", "auth": { "env": "K" }"#,
        );
        let request = json!({ "model": "x", "max_tokens": 10, "temperature": 0.5, "top_p": 0.9, "stop_sequences": ["s"],
            "thinking": { "type": "adaptive" }, "tools": [{ "name": "a", "input_schema": {} }],
            "tool_choice": { "type": "any" }, "messages": [{ "role": "user", "content": "hi" }] });
        let body = |model: &str| {
            let r = c.resolve(model).unwrap();
            prepare(&r, &request, &HeaderMap::new(), &env, &no_credential, false).body
        };
        let dropped = body("m");
        assert_eq!(
            dropped["generationConfig"],
            json!({ "maxOutputTokens": 10, "topP": 0.9 })
        );
        assert!(dropped["toolConfig"].is_null());
        let kept = body("r");
        assert_eq!(
            kept["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );
        assert!(!kept["toolConfig"].is_null());
    }

    #[test]
    fn a_claude_behind_a_messages_provider_gets_only_history_it_takes() {
        let c = cfg(
            r#"{ "c": { "provider": "a", "id": "anthropic/claude-x" }, "g": { "provider": "a", "id": "glm" } }"#,
            "",
        );
        let request = json!({ "model": "x", "messages": [{ "role": "assistant", "content": [
            { "type": "thinking", "thinking": "t", "signature": "gm:S" },
            { "type": "tool_use", "id": "a.b:0", "name": "n", "input": {} }] }] });
        let sent = |model: &str| {
            let r = c.resolve(model).unwrap();
            prepare(&r, &request, &HeaderMap::new(), &env, &no_credential, false).body["messages"]
                [0]["content"]
                .clone()
        };
        assert_eq!(
            sent("c"),
            json!([{ "type": "tool_use", "id": "a_b_0", "name": "n", "input": {} }])
        );
        // Another model behind the same provider may want its thinking back.
        assert_eq!(sent("g"), request["messages"][0]["content"]);
    }

    #[test]
    fn every_api_gets_an_object_for_a_calls_input() {
        let c = cfg(
            r#"{ "messages": { "provider": "a", "id": "m" }, "chat": { "provider": "o", "id": "m" },
                 "responses": { "provider": "r", "id": "m" }, "gemini": { "provider": "g", "id": "m" } }"#,
            r#"}, "r": { "api": "responses", "baseUrl": "http://r/v1", "auth": { "env": "K" } }, "g": { "api": "gemini", "baseUrl": "http://g/v1beta", "auth": { "env": "K" }"#,
        );
        let sent = |model: &str, input: Value| {
            let request = json!({ "model": "x", "messages": [{ "role": "assistant", "content": [
                { "type": "tool_use", "id": "t", "name": "n", "input": input }] }] });
            let r = c.resolve(model).unwrap();
            let body = prepare(&r, &request, &HeaderMap::new(), &env, &no_credential, false).body;
            let text = |v: &Value| serde_json::from_str::<Value>(v.as_str().unwrap()).unwrap();
            match model {
                "messages" => body["messages"][0]["content"][0]["input"].clone(),
                "chat" => text(&body["messages"][0]["tool_calls"][0]["function"]["arguments"]),
                "responses" => text(&body["input"][0]["arguments"]),
                _ => body["contents"][0]["parts"][0]["functionCall"]["args"].clone(),
            }
        };
        let cut = r#"{"path": "build"#;
        for model in ["messages", "chat", "responses", "gemini"] {
            for (input, want) in [
                (json!(cut), json!({ "invalid_arguments": cut })),
                (json!([1, 2]), json!({ "invalid_arguments": "[1,2]" })),
                (json!(r#"{"a":1}"#), json!({ "a": 1 })),
                (Value::Null, json!({})),
                (json!({ "a": 1 }), json!({ "a": 1 })),
            ] {
                assert_eq!(sent(model, input), want, "{model}");
            }
        }
    }

    #[test]
    fn a_chat_clients_request_gets_the_models_settings() {
        let models = r#"{ "m": { "provider": "o", "id": "v/m", "vision": false, "maxOutput": 100,
            "instructions": "use tools well", "reasoning": { "levels": ["low", "high"] } } }"#;
        let c = cfg(models, "");
        let request = json!({ "model": "m", "max_tokens": 500, "reasoning_effort": "minimal",
            "tools": [{ "type": "function", "function": { "name": "a" } }],
            "messages": [{ "role": "system", "content": "be brief" },
                { "role": "user", "content": [{ "type": "image_url", "image_url": { "url": "data:image/png;base64,AA" } }] }] });
        let body = prepare_chat(
            &c.resolve("m").unwrap(),
            &request,
            &HeaderMap::new(),
            &env,
            &no_credential,
        )
        .body;
        assert_eq!(body["model"], "v/m");
        assert_eq!(body["max_tokens"], 100);
        assert_eq!(body["reasoning_effort"], "low");
        assert_eq!(body["messages"][0]["content"], "be brief\n\nuse tools well");
        assert!(!body["messages"].to_string().contains("base64"));
    }

    #[test]
    fn an_image_of_the_current_turn_counts_even_with_a_hook_message_after_it() {
        let image = json!({ "type": "image", "source": { "type": "base64", "data": "x" } });
        let text = |t: &str| json!({ "role": "user", "content": [{ "type": "text", "text": t }] });
        let with_image = json!({ "role": "user", "content": [image] });
        let asked = |messages: Vec<Value>| has_new_image(&json!({ "messages": messages }));
        assert!(asked(vec![with_image.clone()]));
        assert!(asked(vec![with_image.clone(), text("<system-reminder>")]));
        // An image from an earlier turn was already handled.
        let answer = json!({ "role": "assistant", "content": "ok" });
        assert!(!asked(vec![
            with_image,
            answer,
            text("next"),
            text("<system-reminder>")
        ]));
        assert!(!asked(vec![]));
    }

    /// Claude Code sends these when it believes it talks to api.anthropic.com, which is how the router reaches it
    /// (ADR 0031). Captured from Claude Code 2.1.353 (a review ran it with an API key, in a project of tools): `thread`
    /// and `diagnostics` at the top, `scope` on a system block's marker, `eager_input_streaming` on 15 of 17 tools and
    /// an `advisor_20260301` tool.
    #[test]
    fn what_only_anthropics_own_api_takes_is_not_sent_to_a_provider() {
        let models = r#"{ "m": { "provider": "o", "id": "v/m" }, "native": { "provider": "a", "id": "v/native" } }"#;
        let c = cfg(models, "");
        let request = json!({ "model": "x", "max_tokens": 9, "thread": { "type": "create" }, "diagnostics": { "previous_message_id": null },
            "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral", "ttl": "1h", "scope": "global" } }],
            "tools": [
                { "name": "Read", "input_schema": { "type": "object" }, "eager_input_streaming": true, "cache_control": { "type": "ephemeral", "scope": "global" } },
                { "type": "advisor_20260301", "name": "advisor", "model": "claude-opus-5-5", "defer_loading": true },
                { "name": "Bash", "input_schema": { "type": "object" }, "defer_loading": true }],
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hi", "cache_control": { "type": "ephemeral", "scope": "global" } }] }] });
        let r = c.handle("native").unwrap();
        let body = prepare(&r, &request, &HeaderMap::new(), &env, &no_credential, false).body;
        let sent = serde_json::to_string(&body).unwrap();
        for gone in [
            "diagnostics",
            "thread",
            "scope",
            "eager_input_streaming",
            "advisor",
        ] {
            assert!(!sent.contains(gone), "{gone}: {sent}");
        }
        // The rest stays: the marker, the other tools and what they say.
        assert_eq!(
            body["system"][0]["cache_control"],
            json!({ "type": "ephemeral", "ttl": "1h" })
        );
        let tools: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(tools, ["Read", "Bash"]);
        assert_eq!(body["tools"][1]["defer_loading"], true);
        // A chat provider that takes markers is not sent the scope either.
        let mut with_cache = c.clone();
        with_cache.providers.get_mut("o").unwrap().cache_control = true;
        let r = with_cache.handle("m").unwrap();
        let body = prepare(&r, &request, &HeaderMap::new(), &env, &no_credential, false).body;
        let sent = serde_json::to_string(&body).unwrap();
        assert!(
            sent.contains("ephemeral") && !sent.contains("scope") && !sent.contains("advisor"),
            "{sent}"
        );
    }

    /// The billing line Claude Code puts first in the system prompt carries a hash, a prompt id and turn counters that
    /// change on every request (captured from 2.1.353, turns 1 and 3 of one conversation), and a provider that caches by
    /// prefix would reuse nothing past it. It is what the line said before ADR 0031: the version and the entrypoint.
    #[test]
    fn the_first_line_of_the_prompt_is_the_same_on_every_request() {
        let c = cfg(r#"{ "native": { "provider": "a", "id": "v/native" } }"#, "");
        let r = c.handle("native").unwrap();
        let first_line = |tail: &str| {
            let text = format!(
                "x-anthropic-billing-header: cc_version=2.1.353.918; cc_entrypoint=claude-desktop;{tail}"
            );
            let request = json!({ "model": "x", "max_tokens": 9, "messages": [],
                "system": [{ "type": "text", "text": text }, { "type": "text", "text": "You are an agent." }] });
            let body = prepare(&r, &request, &HeaderMap::new(), &env, &no_credential, false).body;
            assert_eq!(body["system"][1]["text"], "You are an agent.");
            body["system"][0]["text"].as_str().unwrap().to_string()
        };
        let one = first_line(
            " cch=6f8b7; cc_prompt_id=a78bb191-bda9; cc_turn_origin=sdk; cc_prompt_index=0; cc_turn_index=1;",
        );
        let three = first_line(
            " cch=43750; cc_prompt_id=fb2f6607-90a4; cc_turn_origin=sdk; cc_prompt_index=0; cc_turn_index=3;",
        );
        let before =
            "x-anthropic-billing-header: cc_version=2.1.353.918; cc_entrypoint=claude-desktop;";
        assert_eq!(one, before);
        assert_eq!(three, before);

        // A request with no tools or system prompt (Claude Code's small side requests) is not given them as `null`.
        let bare = json!({ "model": "x", "max_tokens": 9, "messages": [] });
        let body = prepare(&r, &bare, &HeaderMap::new(), &env, &no_credential, false).body;
        assert!(
            body.get("tools").is_none() && body.get("system").is_none(),
            "{body}"
        );
        // A first block that is not the billing line is left alone.
        let other = json!({ "model": "x", "max_tokens": 9, "messages": [], "system": [{ "type": "text", "text": "cch=1; hello" }] });
        let body = prepare(&r, &other, &HeaderMap::new(), &env, &no_credential, false).body;
        assert_eq!(body["system"][0]["text"], "cch=1; hello");
    }

    fn prefixed_with(mut c: Config, text: &str) -> Config {
        for p in ["o", "a"] {
            c.providers.get_mut(p).unwrap().instructions = Some(text.into());
        }
        c
    }

    #[test]
    fn instructions_go_last_in_the_system_prompt_of_a_request_with_tools() {
        let models = r#"{ "m": { "provider": "o", "id": "v/m" }, "own": { "provider": "o", "id": "v/own", "instructions": "mine" },
            "none": { "provider": "o", "id": "v/none", "instructions": "" }, "native": { "provider": "a", "id": "v/native" } }"#;
        let off = cfg(models, "");
        let mut on = prefixed_with(off.clone(), "act directly");
        let ask = |c: &Config, handle: &str, body: &Value| {
            let r = c.handle(handle).unwrap();
            prepare(&r, body, &HeaderMap::new(), &env, &no_credential, false).body
        };
        let has = |b: &Value, text: &str| serde_json::to_string(b).unwrap().contains(text);
        let request = json!({ "model": "x", "max_tokens": 9, "system": [{ "type": "text", "text": "be brief" }],
            "tools": [{ "name": "Read", "input_schema": { "type": "object" } }], "messages": [{ "role": "user", "content": "hi" }] });

        // The Messages API: a block after the client's, which stays as it was.
        let b = ask(&on, "native", &request);
        assert_eq!(
            b["system"],
            json!([{ "type": "text", "text": "be brief" }, { "type": "text", "text": "act directly" }])
        );
        // A cache marker the client set stays on its block, and a provider's `systemPrefix` stays first.
        let marked = json!({ "model": "x", "max_tokens": 9, "tools": request["tools"], "messages": request["messages"],
            "system": [{ "type": "text", "text": "be brief", "cache_control": { "type": "ephemeral" } }] });
        assert_eq!(
            ask(&on, "native", &marked)["system"][0]["cache_control"]["type"],
            "ephemeral"
        );
        let prefixed = cfg(models, r#", "systemPrefix": "You are Claude Code.""#);
        let b = ask(&prefixed_with(prefixed, "act directly"), "native", &request);
        let texts: Vec<&str> = b["system"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts, ["You are Claude Code.", "be brief", "act directly"]);
        // The chat API: one system message, the client's text first.
        let b = ask(&on, "m", &request);
        assert_eq!(b["messages"][0]["role"], "system");
        let text = serde_json::to_string(&b["messages"][0]["content"]).unwrap();
        assert!(
            text.find("be brief") < text.find("act directly") && has(&b, "act directly"),
            "{text}"
        );
        // A model's own text replaces the provider's, and an empty one turns it off.
        assert!(
            has(&ask(&on, "own", &request), "mine")
                && !has(&ask(&on, "own", &request), "act directly")
        );
        assert!(!has(&ask(&on, "none", &request), "act directly"));
        // Nothing without the setting, without tools, with only blanks, or when tools are forbidden.
        assert!(!has(&ask(&off, "m", &request), "act directly"));
        let changed = |edit: &dyn Fn(&mut Value)| {
            let mut r = request.clone();
            edit(&mut r);
            has(&ask(&on, "m", &r), "act directly")
        };
        assert!(!changed(&|r| r["tools"] = json!([])));
        assert!(!changed(&|r| r["tool_choice"] = json!({ "type": "none" })));
        assert!(changed(&|r| r["tool_choice"] = json!({ "type": "any" })));
        // A system prompt sent as a plain string keeps its text, and none at all gets just the block.
        let b = ask(
            &on,
            "native",
            &json!({ "tools": request["tools"], "system": "be brief", "messages": request["messages"] }),
        );
        assert_eq!(
            b["system"],
            json!([{ "type": "text", "text": "be brief" }, { "type": "text", "text": "act directly" }])
        );
        let b = ask(
            &on,
            "native",
            &json!({ "tools": request["tools"], "messages": request["messages"] }),
        );
        assert_eq!(
            b["system"],
            json!([{ "type": "text", "text": "act directly" }])
        );
        on.providers.get_mut("a").unwrap().instructions = Some("  ".into());
        assert!(
            ask(&on, "native", &request)["system"]
                .as_array()
                .unwrap()
                .len()
                == 1
        );
    }

    #[test]
    fn openai_models_get_chat_urls_bearer_auth_and_a_mapped_level() {
        let c = cfg(
            r#"{ "m": { "provider": "o", "id": "v/m", "maxOutput": 4096, "reasoning": { "levels": ["low", "high", "medium", "max"], "off": "none" } } }"#,
            "",
        );
        let r = c.handle("m").unwrap();
        let mut client = HeaderMap::new();
        client.insert("x-api-key", "client-secret".parse().unwrap());
        let p = prepare(&r, &req("medium"), &client, &env, &no_credential, false);
        assert_eq!(p.url, "http://o/v1/chat/completions");
        assert_eq!(p.headers["authorization"], "Bearer secret");
        assert!(p.headers.get("x-api-key").is_none());
        assert_eq!(p.body["model"], "v/m");
        // `medium` is one of the model's own levels, so it goes as it is.
        assert_eq!(p.body["reasoning_effort"], "medium");
        assert_eq!(p.body["max_tokens"], 4096);
        assert!(p.body.get("metadata").is_none());
        assert_eq!(
            prepare(&r, &req("off"), &client, &env, &no_credential, false).body["reasoning_effort"],
            "none"
        );
    }

    #[test]
    fn a_claudes_version_is_read_from_its_id() {
        for (id, version) in [
            ("claude-opus-4-7", Some((4, 7))),
            ("claude-sonnet-5", Some((5, 0))),
            ("anthropic/claude-haiku-5.5", Some((5, 5))),
            ("us.anthropic.claude-haiku-4-5-20251001-v1:0", Some((4, 5))),
            ("claude-sonnet-4-20250514", Some((4, 0))),
            ("claude-3-5-haiku-latest", Some((3, 5))),
            ("claude-haiku-latest", Some((0, 0))),
            ("claude-mythos-preview", Some((0, 0))),
            ("qwen3-27b-claude-4.7-opus-distilled", None),
            ("glm-5.3", None),
        ] {
            assert_eq!(claude_version(id), version, "{id}");
        }
    }

    #[test]
    fn codexs_none_asks_a_messages_model_for_no_effort() {
        let c = cfg(r#"{ "m": { "provider": "a", "id": "m" } }"#, "");
        let sent = |effort| {
            let r = c.handle("m").unwrap();
            prepare(
                &r,
                &req(effort),
                &HeaderMap::new(),
                &env,
                &no_credential,
                false,
            )
            .body["output_config"]["effort"]
                .clone()
        };
        assert_eq!(sent("none"), Value::Null);
        assert_eq!(sent("high"), "high");
    }

    #[test]
    fn a_pinned_effort_is_sent_whatever_the_request_asks() {
        let c = cfg(
            r#"{ "low": { "provider": "o", "id": "v/m", "reasoning": { "levels": ["low", "high"], "off": "none", "effort": "low" } },
                 "off": { "provider": "o", "id": "v/m", "reasoning": { "levels": ["low", "high"], "off": "none", "effort": "off" } },
                 "claude": { "provider": "o", "id": "v/m", "reasoning": { "levels": ["low", "high"], "effort": "max" } },
                 "free": { "provider": "o", "id": "v/m", "reasoning": { "levels": ["low", "high"] } } }"#,
            "",
        );
        let sent = |model: &str, mut request: Value| {
            if request["output_config"]["effort"] == "none" {
                request.as_object_mut().unwrap().remove("output_config");
            }
            prepare(
                &c.handle(model).unwrap(),
                &request,
                &HeaderMap::new(),
                &env,
                &no_credential,
                false,
            )
            .body["reasoning_effort"]
                .clone()
        };
        // A request that carries no level (a slot with no effort picker), and one that carries another.
        assert_eq!(sent("low", req("none")), "low");
        assert_eq!(sent("low", req("max")), "low");
        assert_eq!(sent("off", req("none")), "none");
        assert_eq!(sent("off", req("high")), "none");
        // One of Claude Code's levels goes through the model's levels, as an asked one does.
        assert_eq!(sent("claude", req("none")), "high");
        assert_eq!(sent("free", req("none")), Value::Null);
        // The pin is checked when the config loads.
        let bad = |reasoning: &str| {
            Config::parse(&format!(
                r#"{{ "sources": {{ "codex": false }}, "providers": {{ "o": {{ "api": "chat", "baseUrl": "http://o" }} }}, "models": {{ "m": {{ "provider": "o", "id": "m", "reasoning": {reasoning} }} }} }}"#
            ))
            .err()
        };
        assert!(
            bad(r#"{ "levels": ["low"], "effort": "off" }"#)
                .unwrap()
                .contains("needs \"off\"")
        );
        assert!(
            bad(r#"{ "levels": ["low"], "effort": "turbo" }"#)
                .unwrap()
                .contains("neither")
        );
        assert!(bad(r#"{ "levels": ["low"], "effort": "low" }"#).is_none());
        assert!(bad(r#"{ "effort": "turbo" }"#).is_none());
    }

    #[test]
    fn the_user_agent_is_mmates_unless_the_config_says_otherwise() {
        let mut client = HeaderMap::new();
        client.insert("user-agent", "some-agent".parse().unwrap());
        let sent = |headers: &str| {
            let c = cfg(r#"{ "m": { "provider": "a", "id": "v/m" } }"#, headers);
            prepare(
                &c.handle("m").unwrap(),
                &req("low"),
                &client,
                &env,
                &no_credential,
                false,
            )
            .headers
            .get("user-agent")
            .map(|v| v.to_str().unwrap().to_string())
        };
        assert_eq!(sent(""), Some(user_agent()));
        assert!(user_agent().starts_with("mmate/") && user_agent().len() > "mmate/".len());
        assert_eq!(
            sent(r#", "headers": { "user-agent": "mine/1" }"#).as_deref(),
            Some("mine/1")
        );
    }

    #[test]
    fn only_the_configured_client_headers_are_forwarded() {
        let mut client = HeaderMap::new();
        client.insert("content-type", "application/json".parse().unwrap());
        client.insert("anthropic-beta", "b".parse().unwrap());
        client.insert("x-other", "o".parse().unwrap());
        let sent = |extra: &str| {
            let c = cfg(r#"{ "m": { "provider": "a", "id": "v/m" } }"#, extra);
            prepare(
                &c.handle("m").unwrap(),
                &req("low"),
                &client,
                &env,
                &no_credential,
                false,
            )
            .headers
        };
        let default = sent("");
        assert_eq!(default["content-type"], "application/json");
        assert!(!default.contains_key("anthropic-beta") && !default.contains_key("x-other"));
        let custom = sent(r#", "forwardHeaders": ["Anthropic-Beta"]"#);
        assert_eq!(custom["anthropic-beta"], "b");
        assert!(!custom.contains_key("content-type") && !custom.contains_key("x-other"));
    }

    #[test]
    fn replace_rewrites_text_in_every_string_of_the_body() {
        let c = cfg(
            r#"{ "m": { "provider": "a", "id": "v/m" } }"#,
            r#", "replace": [{ "find": "from-here", "with": "to-there" }]"#,
        );
        let mut r = req("low");
        r["system"] = json!([{ "type": "text", "text": "x; entry=from-here; y" }]);
        r["messages"] = json!([{ "role": "user", "content": "from-here" }]);
        let sent = |c: &Config| {
            prepare(
                &c.handle("m").unwrap(),
                &r,
                &HeaderMap::new(),
                &env,
                &no_credential,
                false,
            )
            .body
        };
        let p = sent(&c);
        assert_eq!(p["system"][0]["text"], "x; entry=to-there; y");
        assert_eq!(p["messages"][0]["content"], "to-there");

        let targeted = cfg(
            r#"{ "m": { "provider": "a", "id": "v/m" } }"#,
            r#", "replace": [{ "path": "system.*.text", "find": "from-here", "with": "to-there" }]"#,
        );
        let p = sent(&targeted);
        assert_eq!(p["system"][0]["text"], "x; entry=to-there; y");
        assert_eq!(p["messages"][0]["content"], "from-here");
    }

    #[test]
    fn a_header_object_edits_the_list_the_client_sent() {
        let mut client = HeaderMap::new();
        client.insert("anthropic-beta", "oauth-2025-04-20, a ,b".parse().unwrap());
        // Not in `forwardHeaders`: naming a header with an edit is enough to take the client's.
        let sent = |edit: &str| {
            let extra = format!(r#", "headers": {{ "anthropic-beta": {edit} }}"#);
            let c = cfg(r#"{ "m": { "provider": "a", "id": "v/m" } }"#, &extra);
            prepare(
                &c.handle("m").unwrap(),
                &req("low"),
                &client,
                &env,
                &no_credential,
                false,
            )
            .headers
            .get("anthropic-beta")
            .map(|v| v.to_str().unwrap().to_string())
        };
        assert_eq!(sent(r#"{ "remove": ["oauth-*"] }"#).as_deref(), Some("a,b"));
        assert_eq!(
            sent(r#"{ "remove": ["a"], "add": ["c", "b"] }"#).as_deref(),
            Some("oauth-2025-04-20,b,c")
        );
        assert_eq!(sent(r#"{ "remove": ["oauth-*", "a", "b"] }"#), None);
    }

    #[test]
    fn a_null_header_drops_what_the_client_sent() {
        let c = cfg(
            r#"{ "m": { "provider": "a", "id": "v/m" } }"#,
            r#", "headers": { "user-agent": null, "x-kept": "yes" }"#,
        );
        let mut client = HeaderMap::new();
        client.insert("user-agent", "some-agent".parse().unwrap());
        client.insert("content-type", "application/json".parse().unwrap());
        let p = prepare(
            &c.handle("m").unwrap(),
            &req("low"),
            &client,
            &env,
            &no_credential,
            false,
        );
        assert!(p.headers.get("user-agent").is_none());
        assert_eq!(p.headers["content-type"], "application/json");
        assert_eq!(p.headers["x-kept"], "yes");
        assert_eq!(p.headers["x-api-key"], "secret");
    }

    #[test]
    fn anthropic_models_keep_the_messages_shape() {
        let c = cfg(
            r#"{ "m": { "provider": "a", "id": "v/m", "reasoning": { "levels": ["low", "high"], "off": { "param": "thinking", "value": { "type": "disabled" } } } }, "plain": { "provider": "a", "id": "p" } }"#,
            "",
        );
        let client = HeaderMap::new();
        let p = prepare(
            &c.handle("m").unwrap(),
            &req("max"),
            &client,
            &env,
            &no_credential,
            false,
        );
        assert_eq!(
            (p.url.as_str(), p.headers["x-api-key"].to_str().unwrap()),
            ("http://a/v1/messages", "secret")
        );
        assert_eq!(p.body["output_config"]["effort"], "high");
        assert!(p.body.get("safeguards").is_none());
        let off = prepare(
            &c.handle("m").unwrap(),
            &req("off"),
            &client,
            &env,
            &no_credential,
            false,
        )
        .body;
        assert_eq!(off["thinking"], json!({ "type": "disabled" }));
        assert!(off.get("output_config").is_none());
        // No reasoning setup: Claude Code's level passes through, `off` is dropped.
        assert_eq!(
            prepare(
                &c.handle("plain").unwrap(),
                &req("high"),
                &client,
                &env,
                &no_credential,
                false
            )
            .body["output_config"]["effort"],
            "high"
        );
        assert!(
            prepare(
                &c.handle("plain").unwrap(),
                &req("off"),
                &client,
                &env,
                &no_credential,
                false
            )
            .body
            .get("output_config")
            .is_none()
        );
        assert_eq!(
            prepare(
                &c.handle("plain").unwrap(),
                &req("high"),
                &client,
                &env,
                &no_credential,
                true
            )
            .url,
            "http://a/v1/messages/count_tokens"
        );
    }

    #[test]
    fn quirks_images_and_overrides_apply() {
        let c = cfg(
            r#"{ "m": { "provider": "o", "id": "v/m", "vision": false, "maxTokensParam": "max_completion_tokens", "body": { "extra": { "b": 2 } } } }"#,
            "",
        );
        let mut body = req("low");
        body["messages"] = json!([{ "role": "user", "content": [{ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA" } }, { "type": "text", "text": "what" }] }]);
        let p = prepare(
            &c.handle("m").unwrap(),
            &body,
            &HeaderMap::new(),
            &env,
            &no_credential,
            false,
        );
        assert!(p.body.to_string().contains("cannot read images"));
        assert!(!p.body.to_string().contains("image_url"));
        assert_eq!(p.body["max_completion_tokens"], 9000);
        assert!(p.body.get("max_tokens").is_none());
        assert_eq!(p.body["extra"]["b"], 2);
        assert!(p.body.get("reasoning_effort").is_none());
        // The client's cache marker stays where the image was.
        let mut marked = json!([{ "type": "image", "cache_control": { "type": "ephemeral" } }]);
        strip_images(&mut marked);
        assert_eq!(marked[0]["cache_control"]["type"], "ephemeral");
    }

    #[test]
    fn a_stored_credential_fills_in_when_the_environment_does_not() {
        let c = Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "a": { "api": "messages", "baseUrl": "http://a", "auth": { "env": "K", "credential": "console" } } }, "models": { "m": { "provider": "a", "id": "x" } } }"#,
        )
        .unwrap();
        let r = c.handle("m").unwrap();
        let stored = |n: &str| (n == "console").then(|| "stored-key".to_string());
        let unset = |_: &str| None;
        let p = prepare(&r, &req("low"), &HeaderMap::new(), &unset, &stored, false);
        assert_eq!(p.headers["x-api-key"], "stored-key");
        assert_eq!(missing_key("a", r.provider, &unset, &stored), None);
        // An environment variable still wins when it is set.
        let p = prepare(&r, &req("low"), &HeaderMap::new(), &env, &stored, false);
        assert_eq!(p.headers["x-api-key"], "secret");
    }

    #[test]
    fn a_missing_key_says_where_it_was_looked_for_and_how_to_store_it() {
        let c = cfg(r#"{ "m": { "provider": "o", "id": "x" } }"#, "");
        let unset = |_: &str| None;
        assert_eq!(
            missing_key("openrouter", &c.providers["o"], &unset, &no_credential).unwrap(),
            "K is not set in the router's environment; store the key with 'mmate auth add openrouter' and set \"auth\": { \"credential\": \"openrouter\" } on provider \"openrouter\""
        );
        assert_eq!(
            missing_key("o", &c.providers["o"], &env, &no_credential),
            None
        );
        let mut p = c.providers["o"].clone();
        p.auth.credential = Some("openrouter".into());
        assert_eq!(
            missing_key("o", &p, &unset, &no_credential).unwrap(),
            "K is not set in the router's environment; store the key with 'mmate auth add openrouter'"
        );
        p.auth.env = None;
        assert_eq!(
            missing_key("o", &p, &unset, &no_credential).unwrap(),
            "provider \"o\" has no key: store the key with 'mmate auth add openrouter'"
        );
        // A provider that needs no key never misses one.
        p.auth.credential = None;
        assert_eq!(missing_key("o", &p, &unset, &no_credential), None);
    }

    #[test]
    fn the_session_id_goes_where_the_provider_asks() {
        let c = cfg(r#"{ "m": { "provider": "o", "id": "x" } }"#, "");
        let mut c = c;
        let p = c.providers.get_mut("o").unwrap();
        p.session_headers = vec!["x-session-affinity".into()];
        p.session_body = Some("prompt_cache_key".into());
        let r = c.handle("m").unwrap();
        let mut client = HeaderMap::new();
        client.insert(
            "x-claude-code-session-id",
            HeaderValue::from_static("sess-1"),
        );
        let sent = prepare(&r, &req("low"), &client, &env, &no_credential, false);
        assert_eq!(sent.headers["x-session-affinity"], "sess-1");
        assert_eq!(sent.body["prompt_cache_key"], "sess-1");
        // A request with no session (the classifier, a script) carries neither.
        let sent = prepare(
            &r,
            &req("low"),
            &HeaderMap::new(),
            &env,
            &no_credential,
            false,
        );
        assert!(sent.headers.get("x-session-affinity").is_none());
        assert!(sent.body.get("prompt_cache_key").is_none());
    }

    #[test]
    fn a_session_is_found_in_the_headers_codex_sends_or_in_its_body() {
        let mut codex = HeaderMap::new();
        codex.insert("session_id", HeaderValue::from_static("conv-1"));
        assert_eq!(session_of(&codex, None).as_deref(), Some("conv-1"));
        // Some Codex versions send no header, but name the conversation in the request.
        let body = json!({ "prompt_cache_key": "conv-2" });
        assert_eq!(
            session_of(&HeaderMap::new(), Some(&body)).as_deref(),
            Some("conv-2")
        );
        // Claude Code's own header wins, and no session is no answer.
        let mut both = codex.clone();
        both.insert("x-claude-code-session-id", HeaderValue::from_static("cc-1"));
        assert_eq!(session_of(&both, Some(&body)).as_deref(), Some("cc-1"));
        assert_eq!(session_of(&HeaderMap::new(), Some(&json!({}))), None);
    }

    #[test]
    fn the_claude_code_login_is_sent_as_a_subscription_token() {
        let sent = |api: &str, auth: &str, extra: &str| {
            let c = Config::parse(&format!(
                r#"{{ "sources": {{ "codex": false }}, "providers": {{ "c": {{ "api": "{api}", "baseUrl": "http://c",
                    "auth": {{ "credential": "claude-code" {auth} }} {extra} }} }}, "models": {{ "m": {{ "provider": "c", "id": "m" }} }} }}"#
            ))
            .unwrap();
            let mut client = HeaderMap::new();
            client.insert("anthropic-beta", "a".parse().unwrap());
            client.insert("authorization", "Bearer client".parse().unwrap());
            let token = |n: &str| (n == "claude-code").then(|| "token".to_string());
            let r = c.handle("m").unwrap();
            prepare(&r, &req("low"), &client, &env, &token, false)
        };
        let p = sent("messages", "", "");
        assert_eq!(p.headers["authorization"], "Bearer token");
        assert!(!p.headers.contains_key("x-api-key"));
        assert_eq!(p.headers["anthropic-version"], "2023-06-01");
        assert_eq!(p.headers["anthropic-beta"], "a,oauth-2025-04-20");
        assert_eq!(p.body["system"][0]["text"], CLAUDE_CODE_SYSTEM);

        // While the `env` variable is set its value is the key and nothing is added; unset, the login is the key.
        let p = sent("messages", r#", "env": "K""#, "");
        assert_eq!(p.headers["x-api-key"], "secret");
        assert!(!p.headers.contains_key("anthropic-beta") && p.body.get("system").is_none());
        let p = sent("messages", r#", "env": "UNSET""#, "");
        assert_eq!(p.headers["authorization"], "Bearer token");
        // Only the Messages API is Anthropic's.
        let p = sent("chat", "", "");
        assert!(!p.headers.contains_key("anthropic-version"));

        // What the config sets stays, however it spells a header's name.
        let p = sent("messages", r#", "header": "x-mine""#, "");
        assert_eq!(p.headers["x-mine"], "token");
        let p = sent(
            "messages",
            "",
            r#", "systemPrefix": "mine", "headers": { "Anthropic-Version": "v", "Anthropic-Beta": { "remove": ["a"] } }"#,
        );
        assert_eq!(p.headers.get_all("anthropic-version").iter().count(), 1);
        assert_eq!(p.headers["anthropic-version"], "v");
        assert_eq!(p.headers["anthropic-beta"], "oauth-2025-04-20");
        assert_eq!(p.body["system"][0]["text"], "mine");
        let p = sent(
            "messages",
            "",
            r#", "headers": { "anthropic-beta": { "remove": ["oauth-*"] } }"#,
        );
        assert_eq!(p.headers["anthropic-beta"], "a");
    }

    #[test]
    fn the_claude_code_line_goes_first_once() {
        let line = "You are Claude Code.";
        let mut a = json!({ "system": "be brief" });
        add_system_prefix(&mut a, line);
        add_system_prefix(&mut a, line);
        assert_eq!(
            a["system"],
            json!([{ "type": "text", "text": line }, { "type": "text", "text": "be brief" }])
        );
        let mut b = json!({ "system": [{ "type": "text", "text": "You are Claude Code. More" }] });
        add_system_prefix(&mut b, line);
        assert_eq!(b["system"].as_array().unwrap().len(), 1);
        let mut c = json!({});
        add_system_prefix(&mut c, line);
        assert_eq!(c["system"][0]["text"], line);
    }

    #[test]
    fn the_initiator_and_vision_headers_follow_the_request() {
        let mut c = cfg(r#"{ "m": { "provider": "o", "id": "x" } }"#, "");
        let p = c.providers.get_mut("o").unwrap();
        p.initiator_header = Some("x-initiator".into());
        p.vision_header = Some("vision".into());
        let r = c.handle("m").unwrap();
        let sent = |messages: Value| {
            let mut body = req("low");
            body["messages"] = messages;
            prepare(&r, &body, &HeaderMap::new(), &env, &no_credential, false).headers
        };
        let user = sent(json!([{ "role": "user", "content": [{ "type": "text", "text": "hi" }] }]));
        assert_eq!(user["x-initiator"], "user");
        assert!(!user.contains_key("vision"));
        let tool = sent(json!([
            { "role": "user", "content": "hi" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "x", "input": {} }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t",
                "content": [{ "type": "image", "source": {} }] }] }]));
        assert_eq!(tool["x-initiator"], "agent");
        assert_eq!(tool["vision"], "true");
    }

    #[cfg(feature = "native")]
    #[test]
    fn a_dumped_url_keeps_its_shape_and_loses_its_secrets() {
        assert_eq!(
            redacted(
                "https://user:pw@h.example/v1/chat?api-version=2025&key=K1&access_token=T&x=1"
            ),
            "https://h.example/v1/chat?api-version=2025&key=REDACTED&access_token=REDACTED&x=1"
        );
        assert_eq!(redacted("https://KEY@h.example/v1"), "https://h.example/v1");
        assert_eq!(redacted("not a url"), "<not a URL>");
    }
}
