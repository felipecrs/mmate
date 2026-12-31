//! The ChatGPT sign-in of the Codex CLI as models of mmate: `codex/<model>` for every model Codex lists
//! for the account (`~/.codex/models_cache.json`), sent to the Codex backend with the token of
//! `~/.codex/auth.json` (see `auth::CODEX`). Nothing to configure after `codex login`.

use crate::config::{Config, Model, Provider, Resolved, home};
use serde_json::{Value, json};
use std::path::PathBuf;

pub(crate) fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"))
}

/// The files of Codex that `merge` reads: its login, and its account's models.
pub fn files() -> [PathBuf; 2] {
    ["auth.json", "models_cache.json"].map(|name| codex_home().join(name))
}

/// Whether the model list is not half written: Codex rewrites it in place (its login it replaces whole).
pub fn list_whole() -> bool {
    match std::fs::read(files()[1].as_path()) {
        Ok(text) => serde_json::from_slice::<serde::de::IgnoredAny>(&text).is_ok(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Whether Codex's login file holds a ChatGPT sign-in. It may hold an API key beside its tokens.
pub fn signed_in() -> bool {
    std::fs::read_to_string(codex_home().join("auth.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| v["tokens"]["access_token"].is_string())
}

/// Codex's own model for the name it asks for: the ChatGPT plan's `codex/<name>`, or the OpenAI API with the key it
/// signed in with. `native` mode and `fallbackToNative` answer from it.
pub struct Own {
    handle: String,
    plan: Model,
    key: Model,
}

impl Own {
    pub fn new(asked: &str) -> Own {
        Own {
            handle: format!("codex/{asked}"),
            plan: Model::from_input("codex", asked, &Default::default()),
            key: Model::from_input("codex-api", asked, &Default::default()),
        }
    }

    pub fn resolve<'a>(&'a self, config: &'a Config) -> Option<Resolved<'a>> {
        // Only the login's own provider: `resolve` also finds a model by its upstream id, and a handle can be
        // overridden.
        let found = config.resolve(&self.handle);
        if found.as_ref().is_some_and(|r| r.provider_name == "codex") {
            return found;
        }
        // A ChatGPT sign-in saves an API key beside its tokens and never uses it. Its plan still has a name whose
        // handle a `models` entry moved elsewhere.
        let (provider_name, model) = match signed_in() {
            true => ("codex", found.map(|_| &self.plan)?),
            false => ("codex-api", &self.key),
        };
        Some(Resolved {
            handle: &self.handle,
            provider_name,
            provider: config.providers.get(provider_name)?,
            model,
        })
    }
}

/// The names in `codex.models` that `fallbackToNative` cannot answer for, each with why, as `doctor` says it.
pub fn fallback_gaps(config: &Config) -> Vec<String> {
    let codex = &config.harnesses.codex;
    if !codex.fallback_to_native {
        return Vec::new();
    }
    let gap = |asked: &String| {
        let login = Own::new(asked);
        let why = match login.resolve(config) {
            Some(own) => crate::auth::missing_key(own.provider_name, own.provider)?,
            None if !config.sources.codex => "\"sources.codex\" is off".into(),
            None if !signed_in() => "there is no `codex login`".into(),
            None => format!("`mmate models` lists no \"codex/{asked}\""),
        };
        Some(format!(
            "harnesses.codex.fallbackToNative: no fallback for \"{asked}\": {why}"
        ))
    };
    codex.models.keys().filter_map(gap).collect()
}

/// Adds the provider and models of the Codex login to the config, unless it opts out
/// (`sources.codex: false`) or the user defined the same names.
pub fn merge(config: &mut Config) {
    if !config.sources.codex {
        return;
    }
    // A Codex signed in with an API key has no model list of its own: `native` mode sends what Codex
    // asks for to the OpenAI API with that key.
    let api_key = crate::auth::codex_api_key().is_some();
    if api_key
        && let Ok(p) = serde_json::from_value::<Provider>(json!({
            "api": "responses",
            "baseUrl": "https://api.openai.com/v1",
            "auth": { "credential": crate::auth::CODEX_API_KEY },
            "discover": false,
        }))
    {
        config.providers.entry("codex-api".into()).or_insert(p);
    }
    // A fresh sign-in has no list cached yet. Its backend is there all the same, to ask for one.
    let built = signed_in().then(|| {
        let list = std::fs::read_to_string(codex_home().join("models_cache.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .unwrap_or_default();
        build(&list)
    });
    config.codex_login = json!([api_key, built]);
    if let Some(built) = built {
        merge_built(config, &built);
    }
}

fn merge_built(config: &mut Config, built: &Value) {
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
