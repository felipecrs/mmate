//! The ChatGPT sign-in of the Codex CLI as models of mmate: `codex/<model>` for every model Codex lists
//! for the account (`~/.codex/models_cache.json`), sent to the Codex backend with the token of
//! `~/.codex/auth.json` (see `auth::CODEX`). Nothing to configure after `codex login`.

use crate::config::{Config, Model, Provider, home};
use serde_json::{Value, json};
use std::path::PathBuf;

fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"))
}

/// Whether Codex's login file holds a ChatGPT sign-in. It may hold an API key beside its tokens.
pub fn signed_in() -> bool {
    std::fs::read_to_string(codex_home().join("auth.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| v["tokens"]["access_token"].is_string())
}

/// Adds the provider and models of the Codex login to the config, unless it opts out
/// (`sources.codex: false`) or the user defined the same names.
pub fn merge(config: &mut Config) {
    if !config.sources.codex {
        return;
    }
    // A Codex signed in with an API key has no model list of its own: `native` mode sends what Codex
    // asks for to the OpenAI API with that key.
    if crate::auth::codex_api_key().is_some()
        && let Ok(p) = serde_json::from_value::<Provider>(json!({
            "api": "responses",
            "baseUrl": "https://api.openai.com/v1",
            "auth": { "credential": crate::auth::CODEX_API_KEY },
            "discover": false,
        }))
    {
        config.providers.entry("codex-api".into()).or_insert(p);
    }
    if !signed_in() {
        return;
    }
    let Some(list) = std::fs::read_to_string(codex_home().join("models_cache.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return;
    };
    merge_list(config, &list);
}

fn merge_list(config: &mut Config, list: &Value) {
    let built = build(list);
    if let Ok(p) = serde_json::from_value::<Provider>(built["provider"].clone()) {
        config.providers.entry("codex".into()).or_insert(p);
    }
    for (handle, m) in built["models"].as_object().into_iter().flatten() {
        if let Ok(m) = serde_json::from_value::<Model>(m.clone()) {
            config.models.entry(handle.clone()).or_insert(m);
        }
    }
}

fn build(list: &Value) -> Value {
    let mut models = serde_json::Map::new();
    for m in list["models"].as_array().into_iter().flatten() {
        let (Some(slug), "list") = (m["slug"].as_str(), m["visibility"].as_str().unwrap_or(""))
        else {
            continue;
        };
        let levels: Vec<&str> = m["supported_reasoning_levels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l["effort"].as_str())
            .collect();
        let mut model = json!({ "provider": "codex", "id": slug, "name": m["display_name"] });
        if let Some(c) = m["context_window"].as_u64() {
            model["context"] = c.into();
        }
        if !levels.is_empty() {
            model["reasoning"] = json!({ "levels": levels });
        }
        if m["input_modalities"]
            .as_array()
            .is_some_and(|i| !i.iter().any(|x| x == "image"))
        {
            model["vision"] = false.into();
        }
        models.insert(format!("codex/{slug}"), model);
    }
    json!({
        "provider": {
            "api": "responses",
            "baseUrl": "https://chatgpt.com/backend-api/codex",
            "auth": { "credential": crate::auth::CODEX },
            "headers": { "originator": "codex_cli_rs", "chatgpt-account-id": "${CODEX_ACCOUNT_ID}" },
            "drop": ["max_output_tokens"],
            "sessionBody": "prompt_cache_key",
            "sessionHeaders": ["session-id"],
            "compress": "zstd",
        },
        "models": models,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_models_of_the_login_become_codex_handles() {
        let b = build(&json!({ "models": [
            { "slug": "gpt-x", "display_name": "GPT X", "visibility": "list", "context_window": 272000,
              "supported_reasoning_levels": [{ "effort": "low" }, { "effort": "high" }], "input_modalities": ["text"] },
            { "slug": "old", "visibility": "hide" } ] }));
        let m = &b["models"]["codex/gpt-x"];
        assert_eq!(m["id"], "gpt-x");
        assert_eq!(m["reasoning"]["levels"][1], "high");
        assert_eq!(m["vision"], false);
        assert!(b["models"]["codex/old"].is_null());
        assert_eq!(b["provider"]["auth"]["credential"], "codex");
        assert!(serde_json::from_value::<Provider>(b["provider"].clone()).is_ok());
    }
}
