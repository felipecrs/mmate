//! Models and credentials of the installed opencode, used through mmate's own providers.
//!
//! With `"sources": { "opencode": true }` in the config the router starts `opencode serve` now and then (hidden, for
//! a few seconds, and it ends with the router), reads its model list and credentials from the API,
//! and adds one provider per
//! opencode provider and API family plus an `opencode/<provider>/<model>` handle per model. Requests go
//! straight from mmate to the model's own endpoint: Anthropic Messages as is, OpenAI-compatible
//! chat completions translated. opencode's keys are copied into mmate's credential store (never
//! into the model list file), and an OAuth token that is about to expire is renewed by asking
//! opencode for a one-token answer, since opencode refreshes it whenever it makes a request.
//!
//! Models that use another API (OpenAI Responses, Google, Azure, ...) are left out for now.

use crate::config::{
    CLAUDE_CODE_SYSTEM, Config, Model, OAUTH_BETA, Provider, default_config_path, state_dir,
};
use crate::{auth, process, router};
use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

/// How often the router reads opencode's models and credentials (the band's Refresh does it at once).
const REFRESH: Duration = Duration::from_secs(10 * 60);
/// An OAuth token that ends before the next read plus this much is renewed now.
const RENEW_MARGIN_MS: u64 = REFRESH.as_millis() as u64 + 5 * 60 * 1000;

pub use crate::options::Opencode;

fn cache_path() -> PathBuf {
    state_dir().join("opencode-models.json")
}

/// The name a credential of an opencode integration is kept under in mmate's credential store.
fn credential_name(integration: &str) -> String {
    format!("opencode:{integration}")
}

// ---- the opencode server -------------------------------------------------------------------------

/// opencode loads the plugins and MCP servers of the folder it runs in, and has your keys: it runs in the home folder.
fn own_command(command: &str) -> Command {
    let mut c = Command::new(crate::launch::own_program(command));
    crate::launch::at_home(&mut c);
    c
}

/// A running `opencode serve`, stopped when this is dropped.
struct Server {
    child: Child,
    url: String,
    password: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        process::kill_tree(&mut self.child);
    }
}

fn spawn(command: &str) -> Result<Server, String> {
    let password = auth::random_token()?;
    let mut c = own_command(command);
    c.args(["serve", "--port", "0", "--hostname", "127.0.0.1"])
        .env("OPENCODE_SERVER_PASSWORD", &password)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut c = process::hidden(c);
    process::die_with_me(&mut c);
    let mut child = c
        .spawn()
        .map_err(|e| format!("cannot start `{command}` (is opencode installed?): {e}"))?;
    if let Err(e) = process::bind(&child) {
        eprintln!("mmate: opencode is not tied to this router: {e}");
    }
    let stdout = child.stdout.take().ok_or("no output from opencode")?;
    let mut server = Server {
        child,
        url: String::new(),
        password,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    // Reads on for as long as opencode runs, so its output never fills the pipe.
    std::thread::spawn(move || {
        let mut tx = Some(tx);
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let (Some(sender), Some(at)) = (&tx, line.find("listening on ")) {
                let _ = sender.send(line[at + "listening on ".len()..].trim().to_string());
                tx = None;
            }
        }
    });
    server.url = rx
        .recv_timeout(Duration::from_secs(30))
        .map_err(|_| "opencode did not report its address".to_string())?;
    Ok(server)
}

async fn call(
    Server { url, password, .. }: &Server,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value, String> {
    let mut r = reqwest::Client::new()
        .request(method, format!("{url}{path}"))
        .basic_auth("opencode", Some(password))
        .timeout(Duration::from_secs(90));
    if let Some(b) = body {
        r = r
            .header("content-type", "application/json")
            .body(b.to_string());
    }
    let res = r.send().await.map_err(|e| format!("{path}: {e}"))?;
    let status = res.status();
    let bytes = res.bytes().await.map_err(|e| format!("{path}: {e}"))?;
    if !status.is_success() {
        return Err(format!("{path}: HTTP {status}"));
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("{path}: {e}"))
}

async fn get(at: &Server, path: &str) -> Result<Value, String> {
    call(at, reqwest::Method::GET, path, None).await
}

// ---- opencode v2: /api/model, /api/provider, /api/credential --------------------------------------

fn data(v: &Value) -> &[Value] {
    v["data"].as_array().map_or(&[], Vec::as_slice)
}

/// The API family mmate can speak to a model's package, and the format it is spoken in.
fn family(package: &str) -> Option<&'static str> {
    if package.ends_with("/anthropic") || package.ends_with("/anthropic-compatible") {
        Some("anthropic")
    } else if package.ends_with("/openai-compatible") || package.ends_with("/openai/chat") {
        Some("openai")
    } else if package.ends_with("/openai/responses")
        || package.ends_with("/openai-compatible/responses")
    {
        Some("responses")
    } else {
        None
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The secret of every active credential, by the name it is kept under.
fn secrets(credentials: &[Value]) -> Vec<(String, String)> {
    credentials
        .iter()
        .filter(|c| c["active"].as_bool().unwrap_or(true))
        .filter_map(|c| {
            let v = &c["value"];
            let secret = match v["type"].as_str()? {
                "key" => v["key"].as_str()?,
                "oauth" => v["access"].as_str()?,
                _ => return None,
            };
            Some((
                credential_name(c["integrationID"].as_str()?),
                secret.to_string(),
            ))
        })
        .filter(|(_, s)| !s.is_empty())
        .collect()
}

/// Integrations whose OAuth token ends within the margin.
fn expiring(credentials: &[Value], now: u64) -> Vec<String> {
    credentials
        .iter()
        .filter(|c| c["value"]["type"] == "oauth")
        .filter(|c| {
            let at = c["value"]["expires"].as_u64().unwrap_or(0);
            at != 0 && at <= now + RENEW_MARGIN_MS
        })
        .filter_map(|c| c["integrationID"].as_str().map(String::from))
        .collect()
}

/// One model, as either version of opencode describes it, in what mmate needs.
struct Entry {
    provider_id: String,
    model_id: String,
    name: Value,
    /// `anthropic`, `openai` (chat completions) or `responses`.
    format: &'static str,
    base: String,
    headers: Map<String, Value>,
    /// Name in mmate's credential store, when the provider has a key.
    credential: Option<String>,
    /// The credential is an OAuth token, sent as a bearer token.
    oauth: bool,
    context: Option<u64>,
    output: Option<u64>,
    vision: bool,
    levels: Vec<String>,
    /// opencode has a variant that switches thinking off.
    can_turn_off: bool,
    /// The provider caches by a key opencode sets to the session's id.
    cache_key: bool,
    /// The credential is a ChatGPT subscription sign-in, with the account it belongs to.
    chatgpt: Option<String>,
}

const CLAUDE_AGENT_PACKAGE: &str = "@opencode/claude-agent";

/// Where a ChatGPT subscription sends its requests: the Codex backend, which speaks only Responses.
const CHATGPT_BASE: &str = "https://chatgpt.com/backend-api/codex";

/// The providers and models for the config.
fn assemble(entries: Vec<Entry>, version: Option<&str>) -> Value {
    let mut out_providers = Map::new();
    let mut out_models = Map::new();
    for e in entries {
        let anthropic = e.format == "anthropic";
        let mut provider = json!({
            "api": match e.format { "anthropic" => "messages", "openai" => "chat", other => other },
            // The Messages API takes the host root; the endpoint's own `/v1` is added by mmate.
            "baseUrl": if anthropic { e.base.trim_end_matches('/').trim_end_matches("/v1") } else { e.base.trim_end_matches('/') },
            "auth": {},
        });
        if let Some(c) = &e.credential {
            provider["auth"]["credential"] = c.clone().into();
        }
        // What opencode's own session runtime sends on every request: a gateway keeps one
        // conversation on one backend, which prompt caching needs.
        // `x-opencode-session` is the one opencode Go documents (and refuses a request without).
        provider["sessionHeaders"] = json!([
            "x-opencode-session-id",
            "x-session-affinity",
            "x-session-id",
            "x-opencode-session"
        ]);
        if e.cache_key && !anthropic {
            provider["sessionBody"] = "prompt_cache_key".into();
        }
        let mut headers = Map::new();
        if e.format == "responses" {
            // ChatGPT routes its prompt cache on this header.
            provider["sessionHeaders"] = json!([
                "x-opencode-session-id",
                "x-session-affinity",
                "x-session-id",
                "session-id",
                "x-opencode-session"
            ]);
        }
        if e.provider_id == "github-copilot" {
            // What opencode's GitHub Copilot plugin adds to every request, so Copilot bills and routes
            // it as it does opencode's: who started it, whether it holds an image, and the session.
            headers.insert("Openai-Intent".into(), "conversation-edits".into());
            headers.insert("X-GitHub-Api-Version".into(), "2026-08-01".into());
            headers.insert("X-Interaction-Type".into(), "conversation-agent".into());
            provider["initiatorHeader"] = "x-initiator".into();
            provider["visionHeader"] = "Copilot-Vision-Request".into();
            provider["sessionHeaders"] = json!(["X-Interaction-Id", "x-session-affinity"]);
        }
        if let Some(account) = &e.chatgpt {
            headers.insert("originator".into(), "opencode".into());
            if !account.is_empty() {
                headers.insert("chatgpt-account-id".into(), account.clone().into());
            }
            // The backend refuses a requested output limit.
            provider["drop"] = json!(["max_output_tokens"]);
        }
        if anthropic {
            headers.insert("anthropic-version".into(), "2023-06-01".into());
            // Claude Code's own betas (thinking, context management, ...) go on to the provider.
            provider["forwardHeaders"] = json!(["content-type", "anthropic-beta"]);
            // Anthropic bills a request that says it comes from Claude Desktop to the plan, and refuses
            // it on an API key ("credit balance is too low"); as an SDK call it is plain API traffic.
            provider["replace"] = json!([{ "path": "system.*.text", "find": "cc_entrypoint=claude-desktop", "with": "cc_entrypoint=sdk-cli" }]);
            if e.oauth {
                // What Anthropic asks of a subscription token: a bearer token, the OAuth beta, and a
                // request that says it comes from Claude Code.
                provider["auth"]["header"] = "authorization".into();
                headers.insert("anthropic-beta".into(), json!({ "add": [OAUTH_BETA] }));
                provider["systemPrefix"] = CLAUDE_CODE_SYSTEM.into();
            }
        }
        // What opencode itself sends; providers of your own keep mmate's.
        if let Some(v) = version {
            headers.insert("user-agent".into(), format!("opencode/{v}").into());
        }
        headers.extend(e.headers);
        if !headers.is_empty() {
            provider["headers"] = Value::Object(headers);
        }
        // One provider per distinct definition: models of one opencode provider may differ in endpoint.
        let base_name = format!("opencode:{}:{}", e.provider_id, e.format);
        let mut name = base_name.clone();
        let mut n = 1;
        while out_providers.get(&name).is_some_and(|p| *p != provider) {
            n += 1;
            name = format!("{base_name}:{n}");
        }
        out_providers.insert(name.clone(), provider);

        let mut model = json!({ "provider": name, "id": e.model_id, "name": e.name });
        if let Some(v) = e.context {
            model["context"] = v.into();
        }
        if let Some(v) = e.output {
            model["maxOutput"] = v.into();
        }
        if !e.vision {
            model["vision"] = false.into();
        }
        if !e.levels.is_empty() {
            let mut reasoning = json!({ "levels": e.levels });
            if e.can_turn_off {
                reasoning["off"] = if anthropic {
                    json!({ "param": "thinking", "value": { "type": "disabled" } })
                } else {
                    "none".into()
                };
            }
            model["reasoning"] = reasoning;
        }
        out_models.insert(format!("opencode/{}/{}", e.provider_id, e.model_id), model);
    }
    json!({ "providers": out_providers, "models": out_models })
}

fn strings(v: &Value) -> Map<String, Value> {
    v.as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| v.is_string())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// opencode v2's lists as entries.
fn entries_v2(models: &[Value], providers: &[Value], credentials: &[Value]) -> Vec<Entry> {
    let integration_of = |provider: &str| {
        providers
            .iter()
            .find(|p| p["id"] == provider)
            .and_then(|p| p["integrationID"].as_str())
            .unwrap_or(provider)
            .to_string()
    };
    let active = |integration: &str| {
        credentials
            .iter()
            .find(|c| c["integrationID"] == integration && c["active"].as_bool().unwrap_or(true))
    };
    let mut out = Vec::new();
    for m in models {
        let (Some(provider_id), Some(model_id)) = (m["providerID"].as_str(), m["modelID"].as_str())
        else {
            continue;
        };
        if m["enabled"] == false {
            continue;
        }
        // The Claude subscription opencode reaches through the user's own Claude Code login.
        let agent = m["package"] == CLAUDE_AGENT_PACKAGE;
        if agent && !model_id.starts_with("claude-") {
            continue;
        }
        let Some(format) = agent
            .then_some("anthropic")
            .or_else(|| m["package"].as_str().and_then(family))
        else {
            continue;
        };
        let Some(base) = agent
            .then_some("https://api.anthropic.com")
            .or_else(|| m["settings"]["baseURL"].as_str())
        else {
            continue;
        };
        let integration = integration_of(provider_id);
        let cred = active(&integration);
        // opencode's ChatGPT sign-in: only the Codex backend accepts its token.
        let chatgpt = cred
            .filter(|c| {
                c["value"]["type"] == "oauth"
                    && c["value"]["methodID"]
                        .as_str()
                        .is_some_and(|m| m.starts_with("chatgpt"))
            })
            .map(|c| {
                c["value"]["metadata"]["accountID"]
                    .as_str()
                    .unwrap_or("")
                    .to_string()
            });
        let base = if chatgpt.is_some() {
            CHATGPT_BASE
        } else {
            base
        };
        let variants = m["variants"].as_array().map_or(&[][..], Vec::as_slice);
        out.push(Entry {
            provider_id: provider_id.into(),
            model_id: model_id.into(),
            name: m["name"].clone(),
            format,
            base: base.into(),
            headers: strings(&m["headers"]),
            credential: if agent {
                Some(crate::auth::CLAUDE_CODE.to_string())
            } else {
                cred.map(|_| credential_name(&integration))
            },
            oauth: agent || cred.is_some_and(|c| c["value"]["type"] == "oauth"),
            context: m["limit"]["context"].as_u64(),
            output: m["limit"]["output"].as_u64(),
            vision: m["capabilities"]["input"]
                .as_array()
                .is_none_or(|i| i.iter().any(|x| x == "image")),
            levels: variants
                .iter()
                .filter_map(|v| v["id"].as_str())
                .filter(|id| *id != "none")
                .map(String::from)
                .collect(),
            can_turn_off: variants.iter().any(|v| v["id"] == "none"),
            // opencode caches OpenAI Responses models by session unless the model says no.
            cache_key: m["settings"]["setCacheKey"] == true
                || (format == "responses" && m["settings"]["setCacheKey"] != false),
            chatgpt,
        });
    }
    out
}

/// The providers and models for the config, from opencode v2's lists.
fn build(
    models: &[Value],
    providers: &[Value],
    credentials: &[Value],
    version: Option<&str>,
) -> Value {
    assemble(entries_v2(models, providers, credentials), version)
}

/// The version `opencode --version` prints (`opencode v2.4.6` or `1.19.6`).
pub fn version_of(command: &str) -> Option<String> {
    let mut c = own_command(command);
    c.arg("--version").stdin(Stdio::null());
    let out = process::hidden(c).output().ok()?;
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .map(|w| w.trim_start_matches('v'))
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(String::from)
}

/// opencode v1 puts the key opencode would use on the provider, or this stand-in when the provider
/// signs in with OAuth (a token mmate cannot get from v1).
const V1_OAUTH_STAND_IN: &str = "opencode-oauth-dummy-key";

/// The API format of an AI SDK package (v1), when mmate speaks it.
fn family_v1(npm: &str) -> Option<&'static str> {
    match npm {
        "@ai-sdk/anthropic" => Some("anthropic"),
        // `@ai-sdk/openai` speaks the Responses API.
        "@ai-sdk/openai" => Some("responses"),
        // These speak OpenAI chat completions.
        "@ai-sdk/openai-compatible" | "@ai-sdk/xai" | "@openrouter/ai-sdk-provider" => {
            Some("openai")
        }
        _ => None,
    }
}

/// `${NAME}` in an opencode setting is the environment variable of that name.
fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        match rest[start..].find('}') {
            Some(end) => {
                let name = &rest[start + 2..start + end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => out.push_str(&rest[start..=start + end]),
                }
                rest = &rest[start + end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out + rest
}

/// opencode v1's `/config/providers` as entries, and the keys to copy: models the user defined in
/// opencode's config are in it like any other.
fn entries_v1(providers: &[Value]) -> (Vec<Entry>, Vec<(String, String)>) {
    let mut out = Vec::new();
    let mut keys = Vec::new();
    for p in providers {
        let Some(provider_id) = p["id"].as_str() else {
            continue;
        };
        let options = &p["options"];
        let key = options["apiKey"]
            .as_str()
            .or_else(|| p["key"].as_str())
            .filter(|k| !k.is_empty());
        if key == Some(V1_OAUTH_STAND_IN) {
            continue;
        }
        let credential = key.map(|k| {
            let name = credential_name(provider_id);
            keys.push((name.clone(), k.to_string()));
            name
        });
        for (model_key, m) in p["models"].as_object().into_iter().flatten() {
            let Some(format) = m["api"]["npm"].as_str().and_then(family_v1) else {
                continue;
            };
            if m["status"] == "deprecated" {
                continue;
            }
            let base = [&options["baseURL"], &m["api"]["url"]]
                .into_iter()
                .filter_map(Value::as_str)
                .find(|s| !s.is_empty())
                .map(expand_env);
            let base = base.or_else(|| {
                (m["api"]["npm"] == "@ai-sdk/openai").then(|| "https://api.openai.com/v1".into())
            });
            let Some(base) = base else { continue };
            let model_id = m["api"]["id"]
                .as_str()
                .or(m["id"].as_str())
                .unwrap_or(model_key);
            let variants = m["variants"].as_object();
            let mut headers = strings(&options["headers"]);
            headers.extend(strings(&m["headers"]));
            // Anthropic variants of older models set a thinking budget, not an effort: there are no
            // levels to map then.
            let effort_variants = variants.is_some_and(|v| {
                v.values()
                    .all(|o| format != "anthropic" || o.get("effort").is_some())
            });
            out.push(Entry {
                provider_id: provider_id.into(),
                model_id: model_id.into(),
                name: m["name"].clone(),
                format,
                base,
                headers,
                credential: credential.clone(),
                oauth: false,
                context: m["limit"]["context"].as_u64().filter(|v| *v > 0),
                output: m["limit"]["output"].as_u64().filter(|v| *v > 0),
                vision: m["capabilities"]["attachment"] != false,
                levels: variants
                    .filter(|_| effort_variants)
                    .into_iter()
                    .flatten()
                    .map(|(k, _)| k.clone())
                    .filter(|k| k != "none")
                    .collect(),
                can_turn_off: variants.is_some_and(|v| effort_variants && v.contains_key("none")),
                // opencode caches xAI by session unless the model says no, and others only when it says yes.
                cache_key: match m["options"]["setCacheKey"].as_bool() {
                    Some(b) => b,
                    None => ["@ai-sdk/xai", "@ai-sdk/openai"]
                        .contains(&m["api"]["npm"].as_str().unwrap_or("")),
                },
                chatgpt: None,
            });
        }
    }
    (out, keys)
}

/// One read of opencode: the config fragment, after keeping mmate's copies of its keys current.
async fn snapshot(command: &str) -> Result<Value, String> {
    let command = command.to_string();
    let command_for_version = command.clone();
    let at = tokio::task::spawn_blocking(move || spawn(&command))
        .await
        .map_err(|e| e.to_string())??;
    // opencode's own client tells them apart this way (`detectServerProtocol` in packages/app):
    // v1 answers `/global/health` with JSON that says it is healthy, v2 serves its web app there.
    let health = get(&at, "/global/health").await.ok();
    let v1 = health.as_ref().is_some_and(|h| h["healthy"] == true);
    let v1_version = health
        .as_ref()
        .and_then(|h| h["version"].as_str().map(String::from));
    if v1 {
        let providers = get(&at, "/config/providers").await?;
        let (entries, keys) = entries_v1(data_key(&providers, "providers"));
        sync_keys(keys)?;
        return Ok(assemble(entries, v1_version.as_deref()));
    }
    // The model list fills in a few seconds after the server starts.
    let mut models = Value::Null;
    for _ in 0..30 {
        models = get(&at, "/api/model?types=chat").await?;
        if !data(&models).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    if data(&models).is_empty() {
        return Err("opencode reported no models".into());
    }
    let providers = get(&at, "/api/provider").await?;
    let mut credentials = get(&at, "/api/credential").await?;
    let due = expiring(data(&credentials), now_ms());
    if !due.is_empty() {
        for integration in &due {
            renew(&at, integration, data(&models), data(&providers)).await;
        }
        credentials = get(&at, "/api/credential").await?;
    }
    sync_keys(secrets(data(&credentials)))?;
    let version = tokio::task::spawn_blocking(move || version_of(&command_for_version))
        .await
        .ok()
        .flatten();
    Ok(build(
        data(&models),
        data(&providers),
        data(&credentials),
        version.as_deref(),
    ))
}

fn data_key<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map_or(&[], Vec::as_slice)
}

/// Keeps mmate's copy of each key current, writing only what changed.
fn sync_keys(keys: Vec<(String, String)>) -> Result<(), String> {
    sync_keys_at(&auth::path(), keys)
}

fn sync_keys_at(path: &std::path::Path, keys: Vec<(String, String)>) -> Result<(), String> {
    let stored = auth::load_at(path).unwrap_or_default();
    for (name, secret) in keys {
        match stored.get(&name).map(auth::secret) {
            Some(Ok(current)) if current == secret => {}
            // Writing would fail too, and the other providers' models must still be listed.
            Some(Err(e)) => eprintln!("mmate: cannot read the key \"{name}\": {e}"),
            // As above: `keychain on` with a locked keyring refuses the write.
            _ => match auth::save_at(path, &name, auth::from_key(&secret)) {
                Ok(Some(warning)) => eprintln!("mmate: {warning}"),
                Ok(None) => {}
                Err(e) => eprintln!("mmate: cannot store the key \"{name}\": {e}"),
            },
        }
    }
    Ok(())
}

/// Asks opencode for a one-token answer from a model of the integration: opencode renews an
/// OAuth token that is about to end when it makes a request, and has no call that only does that.
async fn renew(at: &Server, integration: &str, models: &[Value], providers: &[Value]) {
    let in_integration = |provider: &str| {
        providers
            .iter()
            .find(|p| p["id"] == provider)
            .and_then(|p| p["integrationID"].as_str())
            .unwrap_or(provider)
            == integration
    };
    let cheapest = models
        .iter()
        .filter(|m| m["providerID"].as_str().is_some_and(in_integration))
        .min_by(|a, b| {
            let price = |m: &Value| m["cost"][0]["output"].as_f64().unwrap_or(f64::MAX);
            price(a).total_cmp(&price(b))
        });
    let Some(m) = cheapest else { return };
    let body = json!({ "prompt": "Reply with: 1", "model": { "id": m["modelID"], "providerID": m["providerID"] } });
    if let Err(e) = call(
        at,
        reqwest::Method::POST,
        "/api/experimental/generate/text",
        Some(body),
    )
    .await
    {
        eprintln!("mmate: could not renew the opencode credential for {integration}: {e}");
    }
}

// ---- keeping the config current ------------------------------------------------------------------

/// Writes the config fragment to the state folder. True when it changed.
pub async fn refresh(command: &str) -> Result<bool, String> {
    let text =
        serde_json::to_string_pretty(&snapshot(command).await?).map_err(|e| e.to_string())?;
    let path = cache_path();
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// Whether the model list of the last read is there and in the shape this version reads.
fn cache_usable() -> bool {
    std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| {
            v["providers"]
                .as_object()
                .into_iter()
                .flatten()
                .all(|(_, p)| serde_json::from_value::<Provider>(p.clone()).is_ok())
        })
}

/// The opencode command to read before the config is loaded: the config asks for opencode and there
/// is no usable model list (a first start, or one an older mmate wrote), so models the config names
/// (`harnesses.claude.models`, `harnesses.vscode.roles`, ...) would not exist.
pub fn list_wanted(config_text: &str) -> Option<String> {
    let root =
        jsonc_parser::parse_to_serde_value::<Value>(config_text, &Default::default()).ok()?;
    let setting = &root["sources"]["opencode"];
    if !(setting == true || setting.is_object()) || cache_usable() {
        return None;
    }
    Some(
        setting["command"]
            .as_str()
            .map_or_else(|| "opencode".to_string(), str::to_string),
    )
}

/// Reads opencode now, and reloads the config when the model list changed. The loop below and the
/// band's Refresh (`/__refresh`) both come through here, one at a time.
pub async fn sync(app: &router::App, command: &str) -> Result<bool, String> {
    static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = BUSY.lock().await;
    let changed = refresh(command).await?;
    if changed {
        match Config::load(&default_config_path()) {
            Ok(cfg) => {
                app.reload(cfg);
                eprintln!("mmate: opencode models changed, config reloaded");
            }
            Err(e) => eprintln!("mmate: keeping the previous config, {e}"),
        }
    }
    Ok(changed)
}

/// Reads opencode every few minutes for as long as the router runs, when the config asks for it
/// (it can be switched on while the router runs).
pub async fn keep(app: Arc<router::App>) {
    loop {
        tokio::time::sleep(REFRESH).await;
        let Some(command) = command(&app.cfg()) else {
            continue;
        };
        if let Err(e) = sync(&app, &command).await {
            eprintln!("mmate: opencode models: {e}");
        }
    }
}

/// The config text with `sources.opencode` switched on or off, comments and layout kept. Options
/// already there are kept when turning it on.
pub fn set_enabled(text: &str, on: bool) -> Result<String, String> {
    use jsonc_parser::cst::{CstInputValue, CstRootNode};
    let now = jsonc_parser::parse_to_serde_value::<Value>(text, &Default::default())
        .map_err(|e| e.to_string())?;
    let setting = &now["sources"]["opencode"];
    if (setting == true || setting.is_object()) == on {
        return Ok(text.to_string());
    }
    let root = CstRootNode::parse(text, &Default::default()).map_err(|e| e.to_string())?;
    let sources = root.object_value_or_set().object_value_or_set("sources");
    match sources.get("opencode") {
        Some(prop) => prop.set_value(CstInputValue::Bool(on)),
        None => {
            sources.append("opencode", CstInputValue::Bool(on));
        }
    }
    Ok(root.to_string())
}

/// Adds the providers and the models of the last read to a config that asks for opencode.
/// Anything the config defines under the same name wins.
pub fn merge(config: &mut Config) {
    if config.sources.opencode.options().is_none() {
        return;
    }
    let Ok(text) = std::fs::read_to_string(cache_path()) else {
        return;
    };
    let Ok(list) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    merge_list(config, &list);
}

fn merge_list(config: &mut Config, built: &Value) {
    for (name, p) in built["providers"].as_object().into_iter().flatten() {
        if let Ok(p) = serde_json::from_value::<Provider>(p.clone()) {
            config.providers.entry(name.clone()).or_insert(p);
        }
    }
    for (handle, m) in built["models"].as_object().into_iter().flatten() {
        // A list another mmate wrote may hold providers this one cannot read: its models go with them.
        if let Ok(m) = serde_json::from_value::<Model>(m.clone())
            && config.providers.contains_key(&m.provider)
        {
            config.models.entry(handle.clone()).or_insert(m);
        }
    }
}

/// The opencode executable the config names, for the router's loop.
pub fn command(config: &Config) -> Option<String> {
    config
        .sources
        .opencode
        .options()
        .map(|o| o.command.unwrap_or_else(|| "opencode".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_the_keychain_cannot_read_or_store_does_not_stop_the_sync() {
        let dir = std::env::temp_dir().join(format!("mmate-sync-{}", std::process::id()));
        let path = dir.join("credentials.json");
        let mut locked = auth::from_key("");
        locked.keychain = Some("locked-a".into());
        auth::save_at(&path, "a", locked).unwrap();
        let keys = [("a", "sk-a"), ("b", "sk-b")].map(|(n, k)| (n.into(), k.into()));
        sync_keys_at(&path, keys.to_vec()).unwrap();
        let stored = auth::load_at(&path).unwrap();
        assert_eq!(stored["a"].keychain.as_deref(), Some("locked-a"));
        assert_eq!(auth::stored_key_at(&path, "b").as_deref(), Some("sk-b"));
        // `keychain on`, and then no keychain to take a new key.
        auth::set_keychain_at(&path, true).unwrap();
        crate::keychain::session(crate::keychain::Session::Absent);
        sync_keys_at(&path, vec![("c".into(), "sk-c".into())]).unwrap();
        assert!(!auth::load_at(&path).unwrap().contains_key("c"));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn config(text: &str) -> Config {
        Config::parse(text).unwrap()
    }

    fn models() -> Vec<Value> {
        vec![
            json!({ "providerID": "anthropic", "modelID": "claude-a", "name": "A", "package": "@opencode/ai/providers/anthropic",
                "settings": { "baseURL": "https://api.anthropic.com/v1" }, "limit": { "context": 10, "output": 5 },
                "capabilities": { "input": ["text"] },
                "variants": [{ "id": "none" }, { "id": "low" }, { "id": "high" }] }),
            json!({ "providerID": "opencode-go", "modelID": "glm", "name": "G", "package": "@opencode/ai/providers/openai-compatible",
                "settings": { "baseURL": "https://x.example/go/openai/v1" }, "headers": { "x-org": "o1" },
                "capabilities": { "input": ["text", "image"] }, "variants": [{ "id": "low" }, { "id": "max" }] }),
            json!({ "providerID": "opencode", "modelID": "resp", "package": "@opencode/ai/providers/openai/responses",
                "settings": { "baseURL": "https://x.example/openai/v1" } }),
            json!({ "providerID": "opencode", "modelID": "off", "enabled": false, "package": "@opencode/ai/providers/openai-compatible",
                "settings": { "baseURL": "https://x.example/openai/v1" } }),
        ]
    }

    fn providers() -> Vec<Value> {
        vec![
            json!({ "id": "anthropic", "integrationID": "anthropic" }),
            json!({ "id": "opencode-go", "integrationID": "opencode" }),
        ]
    }

    fn credentials() -> Vec<Value> {
        vec![
            json!({ "integrationID": "anthropic", "active": true, "value": { "type": "key", "key": "sk-1" } }),
            json!({ "integrationID": "opencode", "active": true, "value": { "type": "oauth", "access": "tok", "refresh": "r", "expires": 1000 } }),
            json!({ "integrationID": "other", "active": false, "value": { "type": "key", "key": "unused" } }),
        ]
    }

    #[test]
    fn models_become_handles_on_providers_of_their_own_api() {
        let c = build(&models(), &providers(), &credentials(), None);
        let a = &c["providers"]["opencode:anthropic:anthropic"];
        assert_eq!(a["api"], "messages");
        assert_eq!(a["baseUrl"], "https://api.anthropic.com");
        assert_eq!(a["auth"]["credential"], "opencode:anthropic");
        assert_eq!(a["headers"]["anthropic-version"], "2023-06-01");
        assert_eq!(
            a["forwardHeaders"],
            json!(["content-type", "anthropic-beta"])
        );
        let g = &c["providers"]["opencode:opencode-go:openai"];
        assert_eq!(g["api"], "chat");
        assert_eq!(g["baseUrl"], "https://x.example/go/openai/v1");
        assert_eq!(g["auth"]["credential"], "opencode:opencode");
        assert_eq!(g["headers"]["x-org"], "o1");
        assert_eq!(
            c["models"]["opencode/anthropic/claude-a"]["provider"],
            "opencode:anthropic:anthropic"
        );
        assert_eq!(c["models"]["opencode/opencode-go/glm"]["id"], "glm");
        for (_, p) in c["providers"].as_object().unwrap() {
            assert!(serde_json::from_value::<Provider>(p.clone()).is_ok());
        }
        for (_, m) in c["models"].as_object().unwrap() {
            assert!(serde_json::from_value::<Model>(m.clone()).is_ok());
        }
    }

    #[test]
    fn models_on_an_unsupported_api_or_disabled_are_left_out() {
        let c = build(&models(), &providers(), &credentials(), None);
        // The Responses model is in, the disabled one is not.
        assert_eq!(c["models"].as_object().unwrap().len(), 3);
        assert!(c["models"].get("opencode/opencode/off").is_none());
        let r = &c["providers"]["opencode:opencode:responses"];
        assert_eq!(r["api"], "responses");
        assert_eq!(r["sessionBody"], "prompt_cache_key");
        assert_eq!(r["sessionHeaders"][3], "session-id");
    }

    #[test]
    fn a_chatgpt_sign_in_goes_to_the_codex_backend_as_opencode_does() {
        let models = [
            json!({ "providerID": "openai", "modelID": "gpt-5.6", "package": "@opencode/ai/providers/openai/responses",
            "settings": { "baseURL": "https://api.openai.com/v1" }, "variants": [{ "id": "low" }, { "id": "high" }] }),
        ];
        let providers = [json!({ "id": "openai", "integrationID": "openai" })];
        let creds = [json!({ "integrationID": "openai", "active": true,
            "value": { "type": "oauth", "access": "tok", "methodID": "chatgpt-browser", "metadata": { "accountID": "acc-1" } } })];
        let c = build(&models, &providers, &creds, Some("2.4.6"));
        let p = &c["providers"]["opencode:openai:responses"];
        assert_eq!(p["baseUrl"], "https://chatgpt.com/backend-api/codex");
        assert_eq!(p["auth"]["credential"], "opencode:openai");
        assert_eq!(p["headers"]["chatgpt-account-id"], "acc-1");
        assert_eq!(p["headers"]["originator"], "opencode");
        assert_eq!(p["drop"], json!(["max_output_tokens"]));
        // An API key on the same provider keeps the public endpoint.
        let key = [
            json!({ "integrationID": "openai", "active": true, "value": { "type": "key", "key": "sk" } }),
        ];
        let c = build(&models, &providers, &key, None);
        assert_eq!(
            c["providers"]["opencode:openai:responses"]["baseUrl"],
            "https://api.openai.com/v1"
        );
        assert!(
            c["providers"]["opencode:openai:responses"]
                .get("drop")
                .is_none()
        );
    }

    #[test]
    fn effort_variants_become_levels_and_none_switches_thinking_off() {
        let c = build(&models(), &providers(), &credentials(), None);
        let a = &c["models"]["opencode/anthropic/claude-a"];
        assert_eq!(a["reasoning"]["levels"], json!(["low", "high"]));
        assert_eq!(a["reasoning"]["off"]["param"], "thinking");
        assert_eq!(a["vision"], false);
        assert_eq!(a["context"], 10);
        assert_eq!(a["maxOutput"], 5);
        let g = &c["models"]["opencode/opencode-go/glm"];
        assert_eq!(g["reasoning"]["levels"], json!(["low", "max"]));
        assert!(g["reasoning"].get("off").is_none() && g.get("vision").is_none());
    }

    #[test]
    fn generated_providers_send_opencodes_user_agent() {
        let c = build(&models(), &providers(), &credentials(), Some("2.4.6"));
        for (_, p) in c["providers"].as_object().unwrap() {
            assert_eq!(p["headers"]["user-agent"], "opencode/2.4.6");
        }
        let none = build(&models(), &providers(), &credentials(), None);
        assert!(
            none["providers"]["opencode:anthropic:anthropic"]["headers"]
                .get("user-agent")
                .is_none()
        );
    }

    #[test]
    fn the_session_id_goes_to_providers_as_opencode_sends_it() {
        let c = build(&models(), &providers(), &credentials(), None);
        for (_, p) in c["providers"].as_object().unwrap() {
            assert_eq!(p["sessionHeaders"][0], "x-opencode-session-id");
            if p["api"] != "responses" {
                assert!(p.get("sessionBody").is_none());
            }
        }
        let mut m = models();
        m[1]["settings"]["setCacheKey"] = true.into();
        let c = build(&m, &providers(), &credentials(), None);
        assert_eq!(
            c["providers"]["opencode:opencode-go:openai"]["sessionBody"],
            "prompt_cache_key"
        );
    }

    #[test]
    fn anthropic_requests_are_not_billed_to_claude_desktop() {
        let c = build(&models(), &providers(), &credentials(), None);
        let rule = &c["providers"]["opencode:anthropic:anthropic"]["replace"][0];
        assert_eq!(rule["find"], "cc_entrypoint=claude-desktop");
        assert_eq!(rule["with"], "cc_entrypoint=sdk-cli");
    }

    #[test]
    fn an_oauth_token_to_an_anthropic_api_goes_as_a_bearer_token() {
        let mut m = models();
        m[0]["package"] = "@opencode/ai/providers/anthropic-compatible".into();
        m[0]["providerID"] = "opencode-go".into();
        let c = build(&m, &providers(), &credentials(), None);
        assert_eq!(
            c["providers"]["opencode:opencode-go:anthropic"]["auth"]["header"],
            "authorization"
        );
    }

    #[test]
    fn two_endpoints_of_one_provider_get_two_providers() {
        let mut m = models();
        m.push(json!({ "providerID": "opencode-go", "modelID": "glm2", "package": "@opencode/ai/providers/openai-compatible",
            "settings": { "baseURL": "https://y.example/v1" } }));
        let c = build(&m, &providers(), &credentials(), None);
        assert_eq!(
            c["models"]["opencode/opencode-go/glm2"]["provider"],
            "opencode:opencode-go:openai:2"
        );
    }

    #[test]
    fn active_keys_and_tokens_are_copied_by_integration() {
        let s = secrets(&credentials());
        assert_eq!(s.len(), 2);
        assert!(s.contains(&("opencode:anthropic".into(), "sk-1".into())));
        assert!(s.contains(&("opencode:opencode".into(), "tok".into())));
    }

    #[test]
    fn a_token_near_its_end_is_due_for_renewal_and_a_key_never_is() {
        assert_eq!(expiring(&credentials(), 1000), vec!["opencode"]);
        assert!(!expiring(&credentials(), 0).is_empty());
        let later = vec![
            json!({ "integrationID": "o", "value": { "type": "oauth", "access": "t", "expires": 10_000_000 } }),
        ];
        assert!(expiring(&later, 1000).is_empty());
        let never = vec![
            json!({ "integrationID": "o", "value": { "type": "oauth", "access": "t", "expires": 0 } }),
        ];
        assert!(expiring(&never, 1000).is_empty());
    }

    #[test]
    fn nothing_is_added_unless_the_config_asks() {
        let mut c = config(r#"{ "sources": { "codex": false } }"#);
        merge(&mut c);
        assert!(c.models.is_empty() && c.providers.is_empty());
    }

    #[test]
    fn a_name_the_config_defines_is_not_replaced() {
        let mut c = config(
            r#"{ "sources": { "codex": false }, "providers": { "opencode:opencode-go:openai": { "api": "chat", "baseUrl": "http://mine" },
                 "p": { "api": "chat", "baseUrl": "http://p" } }, "models": { "claude-a": { "provider": "p", "id": "mine" } } }"#,
        );
        merge_list(
            &mut c,
            &build(&models(), &providers(), &credentials(), None),
        );
        assert_eq!(
            c.providers["opencode:opencode-go:openai"].base_url,
            "http://mine"
        );
        // Yours is a plain name, so opencode's model of the same name is not in its way.
        assert_eq!(c.models["claude-a"].id, "mine");
        assert_eq!(c.models["opencode/anthropic/claude-a"].id, "claude-a");
        assert!(c.models.contains_key("opencode/opencode-go/glm"));
    }

    #[test]
    fn a_list_an_older_mmate_wrote_adds_no_model_without_its_provider() {
        let mut c = config(r#"{ "sources": { "codex": false } }"#);
        // The old shape: `format`, not `api`.
        let old = json!({
            "providers": { "opencode:anthropic:anthropic": { "format": "anthropic", "baseUrl": "https://api.anthropic.com" } },
            "models": { "opencode/anthropic/claude-a": { "provider": "opencode:anthropic:anthropic", "id": "claude-a" } },
        });
        merge_list(&mut c, &old);
        assert!(c.models.is_empty() && c.providers.is_empty());
    }

    fn v1_providers() -> Vec<Value> {
        vec![
            json!({ "id": "anthropic", "key": "sk-a", "options": {}, "models": {
                "claude-x": { "id": "claude-x", "name": "X", "api": { "id": "claude-x", "url": "https://api.anthropic.com/v1", "npm": "@ai-sdk/anthropic" },
                  "limit": { "context": 200000, "output": 8000 }, "capabilities": { "attachment": true },
                  "variants": { "high": { "thinking": { "type": "enabled", "budgetTokens": 16000 } } } },
                "claude-y": { "id": "claude-y", "api": { "id": "claude-y", "url": "https://api.anthropic.com/v1", "npm": "@ai-sdk/anthropic" },
                  "variants": { "low": { "effort": "low" }, "high": { "effort": "high" } } },
                "old": { "id": "old", "status": "deprecated", "api": { "id": "old", "url": "https://api.anthropic.com/v1", "npm": "@ai-sdk/anthropic" } } } }),
            json!({ "id": "local", "options": { "baseURL": "http://localhost:11434/v1", "apiKey": "sk-local", "headers": { "x-a": "1" } }, "models": {
                "llama": { "id": "llama", "name": "Llama local", "api": { "id": "llama", "url": "", "npm": "@ai-sdk/openai-compatible" },
                  "limit": { "context": 8192, "output": 2048 }, "capabilities": { "attachment": false },
                  "variants": { "none": {}, "low": { "reasoningEffort": "low" } } } } }),
            json!({ "id": "openai", "key": "opencode-oauth-dummy-key", "options": {}, "models": {
                "gpt": { "id": "gpt", "api": { "id": "gpt", "url": "https://api.openai.com/v1", "npm": "@ai-sdk/openai-compatible" } } } }),
            json!({ "id": "responses", "key": "k", "options": {}, "models": {
                "gpt": { "id": "gpt", "api": { "id": "gpt", "url": "https://api.openai.com/v1", "npm": "@ai-sdk/openai" } } } }),
        ]
    }

    #[test]
    fn v1_models_come_from_config_providers_including_local_ones() {
        let (entries, keys) = entries_v1(&v1_providers());
        let c = assemble(entries, None);
        let models = c["models"].as_object().unwrap();
        assert_eq!(models.len(), 4, "{models:?}");
        let local = &c["models"]["opencode/local/llama"];
        assert_eq!(local["vision"], false);
        assert_eq!(local["maxOutput"], 2048);
        assert_eq!(local["reasoning"]["levels"], json!(["low"]));
        assert_eq!(local["reasoning"]["off"], "none");
        let p = &c["providers"][local["provider"].as_str().unwrap()];
        assert_eq!(p["baseUrl"], "http://localhost:11434/v1");
        assert_eq!(p["headers"]["x-a"], "1");
        assert_eq!(p["auth"]["credential"], "opencode:local");
        assert!(keys.contains(&("opencode:local".into(), "sk-local".into())));
        assert!(keys.contains(&("opencode:anthropic".into(), "sk-a".into())));
    }

    #[test]
    fn v1_anthropic_levels_only_when_variants_are_efforts() {
        let c = assemble(entries_v1(&v1_providers()).0, None);
        assert!(
            c["models"]["opencode/anthropic/claude-x"]
                .get("reasoning")
                .is_none()
        );
        assert_eq!(
            c["models"]["opencode/anthropic/claude-y"]["reasoning"]["levels"],
            json!(["low", "high"])
        );
        assert_eq!(
            c["providers"]["opencode:anthropic:anthropic"]["baseUrl"],
            "https://api.anthropic.com"
        );
    }

    #[test]
    fn v1_oauth_models_are_left_out_and_openai_models_use_responses() {
        let c = assemble(entries_v1(&v1_providers()).0, None);
        assert!(c["models"].get("opencode/openai/gpt").is_none());
        assert_eq!(
            c["providers"]["opencode:responses:responses"]["sessionBody"],
            "prompt_cache_key"
        );
        assert!(c["models"].get("opencode/anthropic/old").is_none());
    }

    #[test]
    fn environment_placeholders_in_a_base_url_are_filled_in() {
        assert_eq!(
            expand_env("http://${MMATE_NOT_SET_XYZ}/v1"),
            "http://${MMATE_NOT_SET_XYZ}/v1"
        );
        unsafe { std::env::set_var("MMATE_TEST_HOST", "h") };
        assert_eq!(
            expand_env("http://${MMATE_TEST_HOST}/v1/${MMATE_TEST_HOST}"),
            "http://h/v1/h"
        );
    }

    #[test]
    fn opencode_is_switched_on_and_off_in_the_config_text() {
        let text = "// mine
{
  \"listen\": { \"port\": 1 },
  \"providers\": {}
}
";
        let read =
            |t: &str| jsonc_parser::parse_to_serde_value::<Value>(t, &Default::default()).unwrap();
        let on = set_enabled(text, true).unwrap();
        assert!(on.starts_with("// mine\n"), "{on}");
        assert_eq!(read(&on)["sources"]["opencode"], true);
        assert_eq!(read(&on)["listen"]["port"], 1);
        assert_eq!(set_enabled(&on, true).unwrap(), on);
        let off = set_enabled(&on, false).unwrap();
        assert_eq!(read(&off)["sources"]["opencode"], false);
        // Options mean on, and stay when it is turned on again.
        let with_command = "{ \"sources\": { \"opencode\": { \"command\": \"/x/opencode\" } } }";
        assert_eq!(set_enabled(with_command, true).unwrap(), with_command);
        assert_eq!(
            read(&set_enabled(with_command, false).unwrap())["sources"]["opencode"],
            false
        );
        assert_eq!(
            read(&set_enabled("{}", true).unwrap())["sources"]["opencode"],
            true
        );
    }

    #[test]
    fn a_subscription_token_gets_what_anthropic_asks_for_it() {
        let models = vec![
            json!({ "providerID": "claude-agent", "modelID": "claude-sonnet-5-5", "name": "S", "package": "@opencode/claude-agent", "settings": {}, "limit": { "context": 10, "output": 5 } }),
            json!({ "providerID": "claude-agent", "modelID": "default", "name": "D", "package": "@opencode/claude-agent", "settings": {} }),
        ];
        let c = build(&models, &[], &[], None);
        let p = &c["providers"]["opencode:claude-agent:anthropic"];
        assert_eq!(p["auth"]["credential"], "claude-code");
        assert_eq!(p["auth"]["header"], "authorization");
        assert_eq!(p["headers"]["anthropic-beta"]["add"][0], "oauth-2025-04-20");
        assert_eq!(p["systemPrefix"], CLAUDE_CODE_SYSTEM);
        assert!(c["models"]["opencode/claude-agent/default"].is_null());
    }

    #[test]
    fn copilot_gets_the_headers_opencodes_plugin_adds() {
        let models = vec![
            json!({ "providerID": "github-copilot", "modelID": "claude-x", "name": "X", "package": "@opencode/ai/providers/anthropic",
            "settings": { "baseURL": "https://api.githubcopilot.com" } }),
        ];
        let c = build(&models, &[], &[], None);
        let p = &c["providers"]["opencode:github-copilot:anthropic"];
        assert_eq!(p["headers"]["Openai-Intent"], "conversation-edits");
        assert_eq!(p["initiatorHeader"], "x-initiator");
        assert_eq!(p["sessionHeaders"][0], "X-Interaction-Id");
    }
    /// A release of opencode that changes a field's type must cost the user those models, not the router:
    /// this runs in the router's refresh loop, and a panic there aborts the whole process.
    #[test]
    fn opencode_output_of_any_shape_never_panics() {
        fn pointers(v: &Value, here: String, out: &mut Vec<String>) {
            out.push(here.clone());
            match v {
                Value::Object(m) => m.iter().for_each(|(k, v)| {
                    pointers(
                        v,
                        format!("{here}/{}", k.replace('~', "~0").replace('/', "~1")),
                        out,
                    )
                }),
                Value::Array(a) => a
                    .iter()
                    .enumerate()
                    .for_each(|(i, v)| pointers(v, format!("{here}/{i}"), out)),
                _ => {}
            }
        }
        let wrong = [
            json!(null),
            json!(0),
            json!(-1),
            json!(u64::MAX),
            json!(1.5),
            json!(""),
            json!("x"),
            json!("${HOME}"),
            json!("http://"),
            json!([]),
            json!([1, "a"]),
            json!({}),
            json!({ "a": {} }),
            json!(true),
            json!("\u{1F600}"),
            json!("@opencode/ai/providers/openai-compatible"),
            json!("@ai-sdk/anthropic"),
            json!("https://x.example/v1"),
        ];
        let tree = json!({ "models": models(), "providers": providers(), "credentials": credentials(), "v1": v1_providers() });
        let mut at = vec![];
        pointers(&tree, String::new(), &mut at);
        let mut rng = crate::testkit::Rng(0x9E3779B97F4A7C15);
        let mut next = |n: usize| rng.below(n);
        let base = config(r#"{ "sources": { "codex": false, "opencode": true } }"#);
        let mut with_models = 0;
        for round in 0..1500 {
            let mut t = tree.clone();
            for _ in 0..1 + next(3) {
                let ptr = at[next(at.len())].clone();
                if let Some(slot) = t.pointer_mut(&ptr) {
                    *slot = wrong[next(wrong.len())].clone();
                }
            }
            let arr = |k: &str| t[k].as_array().cloned().unwrap_or_default();
            let (m, p, c, v1) = (
                arr("models"),
                arr("providers"),
                arr("credentials"),
                arr("v1"),
            );
            let v2 = std::panic::catch_unwind(|| build(&m, &p, &c, Some("2.4.6")));
            let v1 = std::panic::catch_unwind(|| assemble(entries_v1(&v1).0, None));
            for built in [v2, v1] {
                let built = built.unwrap_or_else(|_| panic!("round {round} panicked on {t}"));
                let mut config = base.clone();
                merge_list(&mut config, &built);
                with_models += usize::from(!config.models.is_empty());
            }
        }
        // Most rounds change one field of an otherwise good list: the code behind the first check is reached.
        assert!(
            with_models > 1500,
            "only {with_models} of 3000 builds kept a model"
        );
    }
}
