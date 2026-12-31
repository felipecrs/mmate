//! mmate's pure core for the VS Code extension: JSON in, JSON out, no network and no files. The extension keeps what
//! only VS Code can do (the providers, `fetch`, the settings, the secret storage); everything that decides what is sent
//! to a model and what its answer means is here, the same code the router runs (docs/adr/0020).
//!
//! ```text
//! const core = new Core(configText); core.setSecrets({ OPENROUTER_API_KEY: "..." })
//! const { url, headers, body, api } = JSON.parse(core.prepare(handle, JSON.stringify(anthropicRequest)))
//! const res = await fetch(url, { method: "POST", headers, body })
//! const stream = core.stream(handle)               // api "messages": res.body is already Anthropic's
//! for await (const chunk of res.body) emit(stream.feed(chunk)); emit(stream.finish())
//! ```

use mmate::config::{Api, Config};
use mmate::translate::{self, chat, gemini, responses};
use mmate::upstream;
use mmate::vscode_plan;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use wasm_bindgen::prelude::*;

fn err(e: impl std::fmt::Display) -> JsError {
    JsError::new(&e.to_string())
}

/// The config, and the keys the host holds for it: a variable name or a credential name to its value.
#[wasm_bindgen]
pub struct Core {
    config: Config,
    secrets: BTreeMap<String, String>,
}

#[wasm_bindgen]
impl Core {
    /// Parses `config.jsonc` text. A config that would not load says why.
    #[wasm_bindgen(constructor)]
    pub fn new(config: &str) -> Result<Core, JsError> {
        Ok(Core {
            config: Config::parse(config).map_err(err)?,
            secrets: BTreeMap::new(),
        })
    }

    /// The keys, as `{ "NAME": "value" }`: what a provider's `auth.env` and `auth.credential` name.
    #[wasm_bindgen(js_name = setSecrets)]
    pub fn set_secrets(&mut self, secrets: &str) -> Result<(), JsError> {
        self.secrets = serde_json::from_str(secrets).map_err(err)?;
        Ok(())
    }

    /// What VS Code's model picker needs of each model: the same as the router's `GET /__models`.
    pub fn models(&self) -> String {
        Value::Array(
            self.config
                .models
                .iter()
                .map(|(h, m)| vscode_plan::describe(h, m))
                .collect(),
        )
        .to_string()
    }

    /// Which model suits which job and the VS Code settings that follow: the same as `GET /__vscode/plan`.
    pub fn plan(&self) -> String {
        let c = &self.config;
        json!({
            "roles": vscode_plan::roles(c),
            "models": c.models.iter().map(|(h, m)| vscode_plan::describe(h, m)).collect::<Vec<_>>(),
            "settings": vscode_plan::settings(c).iter().map(|s| json!({ "key": s.key, "label": s.label, "detail": s.detail, "value": s.value })).collect::<Vec<_>>(),
        })
        .to_string()
    }

    /// The keys the providers ask for, `[{ name, provider }]`: a variable (`auth.env`) or a credential name, whichever the
    /// provider has, so the host can ask for each one and keep it in its secret storage.
    pub fn keys(&self) -> String {
        let mut out: Vec<Value> = vec![];
        for (provider, p) in &self.config.providers {
            if let Some(name) = p.auth.env.as_ref().or(p.auth.credential.as_ref()) {
                out.push(json!({ "name": name, "provider": provider }));
            }
        }
        Value::Array(out).to_string()
    }

    /// Why a model has no key (and what to do), `undefined` when it has one or needs none.
    #[wasm_bindgen(js_name = missingKey)]
    pub fn missing_key(&self, handle: &str) -> Option<String> {
        let r = self.config.resolve(handle)?;
        let name = &r.model.provider;
        upstream::missing_key(name, r.provider, &|k| self.secret(k), &|k| self.secret(k))
    }

    /// What to send for an Anthropic Messages request to this model:
    /// `{ url, headers, body, api, dropped }`, `body` a string, `api` one of `messages`, `chat`, `responses`, `gemini`,
    /// `dropped` what this provider cannot be sent, as the router's audit line has it.
    pub fn prepare(&self, handle: &str, request: &str, count: bool) -> Result<String, JsError> {
        let r = self
            .config
            .resolve(handle)
            .ok_or_else(|| err(format!("no model \"{handle}\"")))?;
        let mut body: Value = serde_json::from_str(request).map_err(err)?;
        // Before the cache is marked, which is not the caller's.
        let mut dropped = translate::gaps(&body, r.provider.api, r.provider.cache_control).dropped;
        if upstream::reads_as_claude(r.provider, r.model) {
            dropped.extend(translate::for_anthropic(&mut body));
        }
        // A chat (streamed) marks no prompt cache of its own, and Claude caches only what is marked.
        if body["stream"] == true {
            upstream::mark_cache(&r, &mut body);
        }
        let p = upstream::prepare(
            &r,
            &body,
            &http::HeaderMap::new(),
            &|k| self.secret(k),
            &|k| self.secret(k),
            count,
        );
        let mut headers = serde_json::Map::new();
        for (k, v) in &p.headers {
            if let Ok(v) = v.to_str() {
                headers.insert(k.as_str().to_string(), json!(v));
            }
        }
        Ok(json!({
            "url": p.url, "headers": headers, "body": p.body.to_string(), "api": api_name(p.api), "dropped": dropped,
        })
        .to_string())
    }

    /// A whole (not streamed) reply from the provider as an Anthropic message; an error status as an Anthropic error.
    pub fn reply(&self, handle: &str, status: u16, body: &str) -> Result<String, JsError> {
        let r = self
            .config
            .resolve(handle)
            .ok_or_else(|| err(format!("no model \"{handle}\"")))?;
        if !(200..300).contains(&status) {
            return Ok(chat::error(status, body.as_bytes()).to_string());
        }
        let v: Value = serde_json::from_str(body).map_err(err)?;
        Ok(match r.provider.api {
            Api::Messages => v,
            Api::Chat => chat::response(&v, &r.model.id),
            Api::Responses => responses::response(&v, &r.model.id),
            Api::Gemini => match gemini::response(&v, &r.model.id) {
                Ok((message, _)) => message,
                Err(error) => error,
            },
        }
        .to_string())
    }

    /// Turns the provider's stream into Anthropic's, chunk by chunk.
    // shortcut: a tool name over 64 characters comes back short from a `chat` provider, here and in `reply`, which
    // are not given the request. VS Code caps its MCP names at 64; pass the tools in when another source has longer.
    pub fn stream(&self, handle: &str) -> Result<Stream, JsError> {
        let r = self
            .config
            .resolve(handle)
            .ok_or_else(|| err(format!("no model \"{handle}\"")))?;
        Ok(Stream(match r.provider.api {
            Api::Messages => Inner::Same,
            Api::Chat => Inner::Chat(chat::Stream::new(&r.model.id, false)),
            Api::Responses => Inner::Responses(responses::Stream::new(&r.model.id, false)),
            Api::Gemini => Inner::Gemini(gemini::Stream::new(&r.model.id, false)),
        }))
    }

    /// An inline completion request to the Anthropic body that asks a model for it: `{ model, body }`. The model is the
    /// request's, else the `completions` role.
    #[wasm_bindgen(js_name = completeBody)]
    pub fn complete_body(&self, request: &str) -> Result<String, JsError> {
        let ask: mmate::complete::Request = serde_json::from_str(request).map_err(err)?;
        let model = self
            .pick(ask.model.as_deref(), &["completions"])
            .ok_or_else(|| err("no model to complete with: see the models"))?;
        Ok(json!({ "model": model, "body": mmate::complete::body(&ask, &model) }).to_string())
    }

    /// What belongs at the cursor of the model's answer.
    #[wasm_bindgen(js_name = completeClean)]
    pub fn complete_clean(&self, request: &str, reply: &str) -> Result<String, JsError> {
        let ask: mmate::complete::Request = serde_json::from_str(request).map_err(err)?;
        Ok(mmate::complete::clean(reply, &ask))
    }

    /// A next edit request to the Anthropic body that asks a model for it: `{ model, body }`.
    #[wasm_bindgen(js_name = editBody)]
    pub fn edit_body(&self, request: &str) -> Result<String, JsError> {
        let ask: mmate::edit::Request = serde_json::from_str(request).map_err(err)?;
        let model = self
            .pick(ask.model.as_deref(), &["nextEdit", "completions"])
            .ok_or_else(|| err("no model to predict edits with: see the models"))?;
        Ok(json!({ "model": model, "body": mmate::edit::body(&ask, &model) }).to_string())
    }

    /// The edits in the model's answer, as `[{ startLine, endLine, lines }]`.
    #[wasm_bindgen(js_name = editParse)]
    pub fn edit_parse(&self, request: &str, reply: &str) -> Result<String, JsError> {
        let ask: mmate::edit::Request = serde_json::from_str(request).map_err(err)?;
        serde_json::to_string(&mmate::edit::edits(reply, &ask)).map_err(err)
    }
}

impl Core {
    fn secret(&self, name: &str) -> Option<String> {
        self.secrets.get(name).cloned().filter(|v| !v.is_empty())
    }

    /// The model asked for, else the first of the roles that has one.
    fn pick(&self, asked: Option<&str>, roles: &[&str]) -> Option<String> {
        let mut by_role = vscode_plan::roles(&self.config);
        asked
            .and_then(|m| self.config.canonical(m).map(str::to_string))
            .or_else(|| roles.iter().find_map(|r| by_role.remove(*r)))
    }
}

fn api_name(api: Api) -> &'static str {
    match api {
        Api::Messages => "messages",
        Api::Chat => "chat",
        Api::Responses => "responses",
        Api::Gemini => "gemini",
    }
}

enum Inner {
    Same,
    Chat(chat::Stream),
    Responses(responses::Stream),
    Gemini(gemini::Stream),
}

/// One streamed reply being turned into Anthropic's events.
#[wasm_bindgen]
pub struct Stream(Inner);

#[wasm_bindgen]
impl Stream {
    /// More of the provider's stream in; Anthropic events out (as many as it completed).
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        match &mut self.0 {
            Inner::Same => chunk.to_vec(),
            Inner::Chat(s) => s.feed(chunk),
            Inner::Responses(s) => s.feed(chunk),
            Inner::Gemini(s) => s.feed(chunk),
        }
    }

    /// The provider's stream ended: what is still pending.
    pub fn finish(&mut self) -> Vec<u8> {
        match &mut self.0 {
            Inner::Same => vec![],
            Inner::Chat(s) => s.finish(),
            Inner::Responses(s) => s.finish(),
            Inner::Gemini(s) => s.finish(),
        }
    }
}
