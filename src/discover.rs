//! The models a provider says it has: `GET <baseUrl>/models`, read at `mmate refresh` and every few
//! hours, and kept in `provider-models.json` in the state folder. A config load only reads that file, so
//! it never waits for the network, and a provider that cannot be reached keeps the models of its last
//! answer (with the error shown by `mmate check`).
//!
//! The list endpoints differ. What is read, and where it was seen:
//! - OpenAI and most gateways: `data[].id`.
//! - OpenRouter: `name`, `context_length`, `top_provider.max_completion_tokens`,
//!   `architecture.input_modalities` (`image` or not).
//! - Anthropic: `display_name`, `max_input_tokens`, `max_tokens`, `capabilities.image_input.supported`
//!   and `capabilities.effort`, from <https://docs.anthropic.com/en/api/models-list>.
//! - Gemini's own API: `models[].name` (`models/<id>`), `displayName`, `inputTokenLimit`, `outputTokenLimit`,
//!   `supportedGenerationMethods`, from <https://ai.google.dev/api/models>.
//!
//! Whatever is missing stays unknown: nothing is refused for lacking metadata.

use crate::config::{Api, Config, Model, ModelInput, Provider, state_dir};
use crate::{auth, router, upstream};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How old a provider's list may get before the router asks again.
const MAX_AGE_MS: u64 = 6 * 60 * 60 * 1000;
/// How often the router looks for a list that is missing or too old.
const TICK: Duration = Duration::from_secs(2 * 60);

pub fn cache_path() -> PathBuf {
    state_dir().join("provider-models.json")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// What `provider-models.json` holds: the last answer of each provider.
pub fn read_cache() -> Map<String, Value> {
    std::fs::read_to_string(cache_path())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn write_cache(cache: &Map<String, Value>) -> Result<(), String> {
    let path = cache_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = serde_json::to_string_pretty(cache).map_err(|e| e.to_string())? + "\n";
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The entry of the last answer, when it was for this endpoint: a changed `baseUrl` or `api` starts over.
fn entry<'a>(cache: &'a Map<String, Value>, name: &str, p: &Provider) -> Option<&'a Value> {
    cache
        .get(name)
        .filter(|e| e["baseUrl"] == p.base_url && e["api"] == format!("{:?}", p.api))
}

/// The models of the last answer of a provider in `cache`, as models of it.
pub fn cached(cache: &Map<String, Value>, name: &str, p: &Provider) -> BTreeMap<String, Model> {
    let Some(e) = entry(cache, name, p) else {
        return BTreeMap::new();
    };
    e["models"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, v)| {
            let input: ModelInput = serde_json::from_value(v.clone()).unwrap_or_default();
            (id.clone(), Model::from_input(name, id, &input))
        })
        .collect()
}

/// Why the last request for a provider's model list failed, when it did.
pub fn last_error(name: &str, p: &Provider) -> Option<String> {
    let cache = read_cache();
    entry(&cache, name, p)?["error"]
        .as_str()
        .map(str::to_string)
}

/// What `mmate check` says about a provider's list: its last error, or that there is none yet.
pub fn problem(name: &str, p: &Provider, used: bool) -> Option<String> {
    if !p.discover {
        return None;
    }
    let cache = read_cache();
    match entry(&cache, name, p) {
        None if p.models.is_empty() && !used => Some(format!(
            "provider \"{name}\": no model list yet; run 'mmate refresh', or list its models under providers.{name}.models and set \"discover\": false"
        )),
        None => None,
        Some(e) => e["error"].as_str().map(|err| {
            format!("provider \"{name}\": the model list could not be read ({err}); the last one is used. Set \"discover\": false if it has none")
        }),
    }
}

fn url_of(p: &Provider) -> String {
    match p.api {
        Api::Messages => p.url("/v1/models?limit=1000"),
        // shortcut: one page of the most Gemini gives, so follow `nextPageToken` if a provider ever lists more.
        Api::Gemini => p.url("/models?pageSize=1000"),
        _ => p.url("/models"),
    }
}

/// Reads a model list in any of the shapes above: id to what is known about the model, as a
/// `ModelInput`'s JSON.
pub fn parse_list(list: &Value) -> BTreeMap<String, Value> {
    let items = list["data"]
        .as_array()
        .or_else(|| list["models"].as_array())
        .or_else(|| list.as_array());
    let mut out = BTreeMap::new();
    for m in items.into_iter().flatten() {
        // Gemini lists embedding and other models too, and says what each one does.
        if m["supportedGenerationMethods"]
            .as_array()
            .is_some_and(|a| !a.iter().any(|x| x == "generateContent"))
        {
            continue;
        }
        let Some(id) = m["id"]
            .as_str()
            .or_else(|| m["name"].as_str().map(|n| n.trim_start_matches("models/")))
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let mut o = Map::new();
        let number = |keys: &[&Value]| keys.iter().find_map(|v| v.as_u64()).filter(|n| *n > 0);
        // A display name other than the id: Anthropic's `display_name`, OpenRouter's `name`.
        if let Some(name) = m["display_name"]
            .as_str()
            .or(m["displayName"].as_str())
            .or_else(|| m["id"].as_str().and(m["name"].as_str()))
            .filter(|n| *n != id)
        {
            o.insert("name".into(), name.into());
        }
        if let Some(n) = number(&[
            &m["context_length"],
            &m["max_input_tokens"],
            &m["context_window"],
            &m["max_model_len"],
            &m["inputTokenLimit"],
            &m["top_provider"]["context_length"],
        ]) {
            o.insert("context".into(), n.into());
        }
        if let Some(n) = number(&[
            &m["top_provider"]["max_completion_tokens"],
            &m["max_tokens"],
            &m["max_output_tokens"],
            &m["outputTokenLimit"],
        ]) {
            o.insert("maxOutput".into(), n.into());
        }
        let vision = match (
            m["capabilities"]["image_input"]["supported"].as_bool(),
            m["architecture"]["input_modalities"].as_array(),
        ) {
            (Some(v), _) => Some(v),
            (None, Some(modes)) => Some(modes.iter().any(|x| x == "image")),
            _ => None,
        };
        if let Some(v) = vision {
            o.insert("vision".into(), v.into());
        }
        if let Some(levels) = effort_levels(&m["capabilities"]["effort"]) {
            o.insert("reasoning".into(), json!({ "levels": levels }));
        }
        out.insert(id.to_string(), Value::Object(o));
    }
    out
}

/// Anthropic's `capabilities.effort`: the levels the model supports, lowest first.
fn effort_levels(effort: &Value) -> Option<Vec<&'static str>> {
    if effort["supported"] != true {
        return None;
    }
    let levels: Vec<&str> = crate::config::CLAUDE_LEVELS
        .into_iter()
        .filter(|l| effort[*l]["supported"] == true)
        .collect();
    (!levels.is_empty()).then_some(levels)
}

/// Asks one provider for its models.
async fn fetch(name: &str, p: &Provider) -> Result<BTreeMap<String, Value>, String> {
    let env = |n: &str| auth::env(n);
    let credential = |n: &str| auth::api_key(n);
    let mut headers = upstream::headers(&Default::default(), None, p, &env, &credential);
    if p.api == Api::Messages && !headers.contains_key("anthropic-version") {
        headers.insert("anthropic-version", "2023-06-01".parse().unwrap());
    }
    let res = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?
        .get(url_of(p))
        .headers(headers)
        .send()
        .await
        .map_err(|e| format!("{name}: {}", upstream::why(&e)))?;
    let status = res.status();
    let body = res
        .bytes()
        .await
        .map_err(|e| format!("{name}: {}", upstream::why(&e)))?;
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    let list: Value = serde_json::from_slice(&body).map_err(|e| format!("not JSON: {e}"))?;
    let models = parse_list(&list);
    if models.is_empty() {
        return Err("the answer lists no models".into());
    }
    Ok(models)
}

/// What a refresh found for one provider.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub provider: String,
    pub models: usize,
    pub error: Option<String>,
    pub changed: bool,
}

impl Outcome {
    pub fn to_json(&self) -> Value {
        json!({ "provider": self.provider, "models": self.models, "error": self.error, "changed": self.changed })
    }
}

/// Asks the providers whose list is missing or older than six hours (every one when `force`) and
/// writes the answers. A provider that fails keeps its last list, with the error beside it.
pub async fn refresh(config: &Config, force: bool) -> Vec<Outcome> {
    let mut cache = read_cache();
    let mut outcomes = vec![];
    let now = now_ms();
    for (name, p) in config.providers.iter().filter(|(_, p)| p.discover) {
        // A source's provider (opencode's, the Codex login's) lists its own models.
        if name.starts_with("opencode:") || name.starts_with("codex") {
            continue;
        }
        let old = entry(&cache, name, p).cloned();
        let fresh = old.as_ref().is_some_and(|e| {
            e["error"].is_null()
                && now.saturating_sub(e["fetchedAt"].as_u64().unwrap_or(0)) < MAX_AGE_MS
        });
        if fresh && !force {
            continue;
        }
        let old_models = old.as_ref().map(|e| e["models"].clone());
        let mut e = Map::new();
        e.insert("baseUrl".into(), p.base_url.clone().into());
        e.insert("api".into(), format!("{:?}", p.api).into());
        let outcome = match fetch(name, p).await {
            Ok(models) => {
                let value = json!(models);
                let changed = old_models.as_ref() != Some(&value);
                let count = models.len();
                e.insert("fetchedAt".into(), now.into());
                e.insert("models".into(), value);
                Outcome {
                    provider: name.clone(),
                    models: count,
                    error: None,
                    changed,
                }
            }
            Err(err) => {
                let kept = old_models.unwrap_or_else(|| json!({}));
                let count = kept.as_object().map_or(0, Map::len);
                // The last list stays, and so does its age: the next look is a few minutes away.
                e.insert(
                    "fetchedAt".into(),
                    old.as_ref().map_or(Value::Null, |o| o["fetchedAt"].clone()),
                );
                e.insert("models".into(), kept);
                e.insert("error".into(), err.clone().into());
                Outcome {
                    provider: name.clone(),
                    models: count,
                    error: Some(err),
                    changed: false,
                }
            }
        };
        cache.insert(name.clone(), Value::Object(e));
        outcomes.push(outcome);
    }
    // Providers that are gone from the config leave the file.
    cache.retain(|name, _| config.providers.get(name).is_some_and(|p| p.discover));
    if let Err(e) = write_cache(&cache) {
        eprintln!("mmate: provider models: {e}");
    }
    outcomes
}

/// Refreshes, and reloads the router's config when a list changed.
pub async fn sync(app: &router::App, force: bool) -> Vec<Outcome> {
    static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = BUSY.lock().await;
    let outcomes = refresh(&app.cfg(), force).await;
    if outcomes.iter().any(|o| o.changed) {
        match Config::load(&crate::config::default_config_path()) {
            Ok(cfg) => {
                app.reload(cfg);
                eprintln!("mmate: provider model lists changed, config reloaded");
            }
            Err(e) => eprintln!("mmate: keeping the previous config, {e}"),
        }
    }
    outcomes
}

/// Looks every few minutes for a list that is missing or old, for as long as the router runs.
pub async fn keep(app: Arc<router::App>) {
    loop {
        for o in sync(&app, false).await {
            if let Some(e) = o.error {
                eprintln!("mmate: models of provider {}: {e}", o.provider);
            }
        }
        tokio::time::sleep(TICK).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openrouter_gives_context_output_and_images() {
        let list = json!({ "data": [
            { "id": "z-ai/glm-5.4", "name": "Z.ai: GLM 5.4", "context_length": 1048576,
              "architecture": { "input_modalities": ["text", "image"] },
              "top_provider": { "context_length": 1048576, "max_completion_tokens": 943718 } },
            { "id": "text/only", "name": "text/only", "architecture": { "input_modalities": ["text"] } } ] });
        let m = parse_list(&list);
        assert_eq!(m["z-ai/glm-5.4"]["name"], "Z.ai: GLM 5.4");
        assert_eq!(m["z-ai/glm-5.4"]["context"], 1048576);
        assert_eq!(m["z-ai/glm-5.4"]["maxOutput"], 943718);
        assert_eq!(m["z-ai/glm-5.4"]["vision"], true);
        assert_eq!(m["text/only"]["vision"], false);
        assert!(m["text/only"].get("name").is_none());
    }

    #[test]
    fn anthropic_gives_limits_images_and_effort_levels() {
        let list = json!({ "data": [{ "id": "claude-x", "display_name": "Claude X", "max_input_tokens": 200000, "max_tokens": 64000,
            "capabilities": { "image_input": { "supported": true },
              "effort": { "supported": true, "low": { "supported": true }, "high": { "supported": true }, "max": { "supported": false } } } }] });
        let m = &parse_list(&list)["claude-x"];
        assert_eq!(m["name"], "Claude X");
        assert_eq!(m["context"], 200000);
        assert_eq!(m["maxOutput"], 64000);
        assert_eq!(m["vision"], true);
        assert_eq!(m["reasoning"]["levels"], json!(["low", "high"]));
    }

    #[test]
    fn a_bare_id_list_and_gemini_names_are_read_and_the_rest_stays_unknown() {
        let m = parse_list(&json!({ "data": [{ "id": "gpt-x" }] }));
        assert_eq!(m["gpt-x"], json!({}));
        let g = parse_list(
            &json!({ "models": [{ "name": "models/gemini-x", "inputTokenLimit": 1000, "outputTokenLimit": 10 }] }),
        );
        assert_eq!(g["gemini-x"]["context"], 1000);
        assert_eq!(g["gemini-x"]["maxOutput"], 10);
    }

    #[test]
    fn a_list_of_another_endpoint_is_not_used() {
        let p: Provider =
            serde_json::from_value(json!({ "api": "chat", "baseUrl": "http://a/v1" })).unwrap();
        let mut cache = Map::new();
        cache.insert(
            "p".into(),
            json!({ "baseUrl": "http://a/v1", "api": "Chat", "models": { "m": {} } }),
        );
        assert!(entry(&cache, "p", &p).is_some());
        let moved: Provider =
            serde_json::from_value(json!({ "api": "chat", "baseUrl": "http://b/v1" })).unwrap();
        assert!(entry(&cache, "p", &moved).is_none());
    }
}
