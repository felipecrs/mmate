//! The configuration: providers (an endpoint speaking one wire format), models (a handle for a
//! model served by a provider), and how Claude Code reaches them.

use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

/// Claude Code's effort levels, lowest to highest. A model's `reasoning.levels` is spread over them.
pub const CLAUDE_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Compress {
    Zstd,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Anthropic Messages API: `<baseUrl>/v1/messages`.
    Anthropic,
    /// OpenAI chat completions: `<baseUrl>/chat/completions`. Requests and replies are translated.
    Openai,
    /// OpenAI Responses: `<baseUrl>/responses`, always streamed. The ChatGPT subscription's Codex
    /// backend speaks only this. Requests and replies are translated.
    Responses,
}

impl Format {
    /// The format is not Anthropic's own, so requests and replies are translated.
    pub fn translated(self) -> bool {
        self != Format::Anthropic
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CountTokens {
    /// Ask the provider, and estimate locally when it does not answer with success.
    #[default]
    Auto,
    /// Never ask: for providers without the endpoint or that rate limit bursts.
    Estimate,
    /// Relay the provider's answer, whatever it is.
    Forward,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum HeaderSetting {
    Value(String),
    Edit(HeaderEdit),
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HeaderEdit {
    /// Entries to take out of the list. A trailing `*` matches any ending (`oauth-*`).
    #[serde(default)]
    pub remove: Vec<String>,
    /// Entries to put in when the list does not have them yet.
    #[serde(default)]
    pub add: Vec<String>,
}

impl HeaderEdit {
    pub fn apply(&self, list: &str) -> String {
        let removed = |entry: &str| {
            self.remove
                .iter()
                .any(|pattern| match pattern.strip_suffix('*') {
                    Some(prefix) => entry.starts_with(prefix),
                    None => entry == pattern,
                })
        };
        let mut entries: Vec<&str> = list
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty() && !removed(e))
            .collect();
        for a in &self.add {
            if !entries.contains(&a.as_str()) {
                entries.push(a);
            }
        }
        entries.join(",")
    }
}

fn default_forward_headers() -> Vec<String> {
    vec!["content-type".into()]
}

fn default_drop() -> Vec<String> {
    // They carry the working directory, git state and account ids.
    vec!["safeguards".into(), "metadata".into()]
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provider {
    pub format: Format,
    /// Anthropic format: the host root (`https://api.anthropic.com`). OpenAI format: the root the
    /// SDKs take (`https://api.openai.com/v1`).
    pub base_url: String,
    /// Environment variable holding the API key.
    pub api_key_env: Option<String>,
    /// Name of a key minted by `mmate login` and kept in mmate's state folder. The environment
    /// variable above wins when it is set.
    pub credential: Option<String>,
    /// Header carrying the key: `x-api-key` for Anthropic format, `authorization` (as a bearer token) for OpenAI.
    pub auth_header: Option<String>,
    /// Extra request headers. A string is sent as is (`${VAR}` is replaced from the environment).
    /// `null` drops the header from the request instead (for a gateway that rejects one the client
    /// sends). An object edits the comma-separated list in the header the client sent, with no
    /// need to list it in `forwardHeaders`, for example `{ "remove": ["oauth-*"] }` on `anthropic-beta`.
    #[serde(default)]
    pub headers: HashMap<String, Option<HeaderSetting>>,
    /// Headers of the client's request passed on to this provider. Nothing else of the client's
    /// is, and never its credentials (`authorization`, `x-api-key`, `cookie`).
    #[serde(default = "default_forward_headers")]
    pub forward_headers: Vec<String>,
    /// Headers that carry the session's id (Claude Code's `x-claude-code-session-id`) to the
    /// provider, for gateways that keep one conversation on one backend so its prompt cache hits.
    #[serde(default)]
    pub session_headers: Vec<String>,
    /// Field of the request body set to the session's id (`prompt_cache_key`, for providers that
    /// cache by a key).
    pub session_body: Option<String>,
    /// Header that says who started the request, for providers that bill by it (GitHub Copilot's
    /// `x-initiator`): `agent` when the last message is not the user's own words (a tool result), else `user`.
    pub initiator_header: Option<String>,
    /// Header set to `true` on a request that carries an image (Copilot's `Copilot-Vision-Request`).
    pub vision_header: Option<String>,
    /// Compress request bodies (`"zstd"`). The ChatGPT backend refuses large bodies uncompressed.
    pub compress: Option<Compress>,
    /// Anthropic format: text the first system block must start with. A subscription token (OAuth) is
    /// only accepted for requests that say they come from Claude Code; a request that already starts
    /// with it is left as it is.
    pub system_prefix: Option<String>,
    #[serde(default)]
    pub count_tokens: CountTokens,
    /// Request fields never sent to this provider.
    #[serde(default = "default_drop")]
    pub drop: Vec<String>,
    /// Merged over every request body for this provider (provider quirks).
    pub body: Option<Value>,
    /// Text replaced in every string of the request body, after the rest is prepared.
    #[serde(default)]
    pub replace: Vec<Replace>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Replace {
    /// Where in the body to replace, as a dotted path (`system.*.text`, where `*` takes every array
    /// element or object key). The whole body when left out.
    pub path: Option<String>,
    pub find: String,
    pub with: String,
}

/// What switches thinking off.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Off {
    /// This value in the effort parameter (for example `none`).
    Level(String),
    /// A different parameter, set to a value (for example `thinking` to `{"type":"disabled"}`).
    Param { param: String, value: Value },
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reasoning {
    /// Where the level goes, as a dotted path in the request body. Default `reasoning_effort` for
    /// OpenAI format and `output_config.effort` for Anthropic format.
    pub param: Option<String>,
    /// The model's levels, lowest reasoning first. Claude Code's five levels are spread over them
    /// by position. Empty: Claude Code's level names are sent as they are.
    #[serde(default)]
    pub levels: Vec<String>,
    /// Overrides for single Claude Code levels (`{"high": "medium"}`).
    #[serde(default)]
    pub map: HashMap<String, String>,
    pub off: Option<Off>,
}

impl Reasoning {
    /// The model's level for one of Claude Code's.
    pub fn level_for(&self, claude: &str) -> String {
        if let Some(v) = self.map.get(claude) {
            return v.clone();
        }
        let Some(pos) = CLAUDE_LEVELS.iter().position(|l| *l == claude) else {
            return claude.into();
        };
        if self.levels.is_empty() {
            return claude.into();
        }
        let top = (self.levels.len() - 1) as f64;
        let idx = (pos as f64 * top / (CLAUDE_LEVELS.len() - 1) as f64).round() as usize;
        self.levels[idx.min(self.levels.len() - 1)].clone()
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Model {
    /// Key of an entry in `providers`.
    pub provider: String,
    /// The model id the provider knows.
    pub id: String,
    pub name: Option<String>,
    /// Context window in tokens. The shim hands it to Claude Code.
    pub context: Option<u64>,
    /// The largest `max_tokens` the provider accepts: bigger requests are lowered to it.
    pub max_output: Option<u64>,
    /// `false` replaces images with a text note instead of failing.
    #[serde(default = "yes")]
    pub vision: bool,
    /// Handle of the model that takes over a request whose last message carries an image, when this
    /// one has `vision: false`. Without it the image is replaced by a text note.
    pub image_model: Option<String>,
    /// Models to try, in order, when this one answers 429 (rate limited), 402 (out of quota) or a 5xx, or
    /// cannot be reached: the request goes on to the next one and the session carries on.
    #[serde(default)]
    pub fallback: Vec<String>,
    pub reasoning: Option<Reasoning>,
    /// Name of the output limit field, when it is not `max_tokens` (for example `max_completion_tokens`).
    pub max_tokens_param: Option<String>,
    /// Replaces the provider's `drop` for this model.
    pub drop: Option<Vec<String>>,
    /// Merged over the provider's `body`.
    pub body: Option<Value>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Listen {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

impl Default for Listen {
    fn default() -> Self {
        Listen {
            host: default_host(),
            port: default_port(),
        }
    }
}

fn default_host() -> String {
    "127.0.0.1".into()
}
fn default_port() -> u16 {
    8789
}
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    /// Where the JSON schema for editors lives. Not read.
    #[serde(rename = "$schema")]
    #[allow(dead_code)]
    schema: Option<String>,
    /// Your own providers and models, next to opencode's: a model named `LARGE-1` here has the handle
    /// `custom/LARGE-1`, which is what `delegate`, `picker`, `classifier`, `probe` and the shim use. The bare name
    /// keeps working as an alias.
    pub custom: Option<Custom>,
    /// Every provider: yours, opencode's and the Codex login's, once the config is read.
    #[serde(skip)]
    #[schemars(skip)]
    pub providers: BTreeMap<String, Provider>,
    /// Every model by handle: `custom/<name>`, `oc/<provider>/<model>`, `codex/<model>`.
    #[serde(skip)]
    #[schemars(skip)]
    pub models: BTreeMap<String, Model>,
    /// The bare names of your own models, which stand for their `custom/` handles.
    #[serde(skip)]
    #[schemars(skip)]
    pub aliases: BTreeMap<String, String>,
    /// What each harness (the coding tool that talks to the router) adds on top of the shared models.
    #[serde(default)]
    pub harnesses: Harnesses,
    /// Where the router listens. The shim starts it on demand on the first session and reuses a running one, so a fixed port, not 0.
    #[serde(default)]
    pub listen: Listen,
    /// JSON lines, one per model request. Empty string turns it off.
    pub audit_log: Option<String>,
    /// Use the models and credentials of the installed opencode: `{}` turns it on. The router runs
    /// `opencode serve`, and adds its models as `oc/<provider>/<model>`.
    pub opencode: Option<crate::opencode::Opencode>,
}

/// The source of your own providers and models (the other sources are `opencode` and the Codex login).
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Custom {
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
    /// Name -> model. The handle is `custom/<name>`.
    #[serde(default)]
    pub models: BTreeMap<String, Model>,
}

/// The prefix of the handles of your own models.
pub const CUSTOM: &str = "custom";

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Harnesses {
    #[serde(default)]
    pub claude: crate::harness::claude::ClaudeSettings,
    #[serde(default)]
    pub codex: crate::harness::codex::CodexSettings,
    #[serde(default)]
    pub copilot: crate::harness::copilot::CopilotSettings,
    #[serde(default)]
    pub vscode: crate::harness::vscode::VscodeSettings,
}

pub struct Resolved<'a> {
    pub handle: &'a str,
    pub provider_name: &'a str,
    pub provider: &'a Provider,
    pub model: &'a Model,
}

/// The user's home folder.
pub fn home() -> PathBuf {
    #[cfg(unix)]
    return std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    #[cfg(windows)]
    return std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\"));
}

/// Windows' per-user folder for program data that is not settings (`%LOCALAPPDATA%`).
#[cfg(windows)]
pub fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// The folder of mmate's config, where each system keeps a user's settings.
fn config_dir() -> PathBuf {
    #[cfg(unix)]
    return home().join(".config/mmate");
    #[cfg(windows)]
    return std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("AppData/Roaming"))
        .join("mmate");
}

/// The folder of mmate's state, files no one is meant to edit.
fn state_root() -> PathBuf {
    #[cfg(unix)]
    return home().join(".local/state/mmate");
    #[cfg(windows)]
    return local_app_data()
        .unwrap_or_else(|| home().join("AppData/Local"))
        .join("mmate");
}

pub fn default_config_path() -> PathBuf {
    match std::env::var_os("MMATE_CONFIG") {
        Some(p) => PathBuf::from(p),
        None => config_dir().join("config.jsonc"),
    }
}

pub fn state_dir() -> PathBuf {
    match std::env::var_os("MMATE_STATE") {
        Some(p) => PathBuf::from(p),
        None => state_root(),
    }
}

pub fn default_audit_path() -> PathBuf {
    state_dir().join("audit.jsonl")
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut config: Config = jsonc_parser::parse_to_serde_value(text, &Default::default())
            .map_err(|e| e.to_string())?;
        config.harnesses.claude.anthropic = config
            .harnesses
            .claude
            .anthropic
            .trim_end_matches('/')
            .to_string();
        if let Some(custom) = config.custom.take() {
            config.providers = custom.providers;
            for (name, model) in custom.models {
                let handle = if name.starts_with("custom/") {
                    name.clone()
                } else {
                    format!("{CUSTOM}/{name}")
                };
                if handle != name {
                    config.aliases.insert(name, handle.clone());
                }
                config.models.insert(handle, model);
            }
        }
        for (name, p) in config.providers.iter_mut() {
            p.base_url = p.base_url.trim_end_matches('/').to_string();
            for h in p.forward_headers.iter_mut() {
                *h = h.to_ascii_lowercase();
                if ["authorization", "x-api-key", "cookie"].contains(&h.as_str()) {
                    return Err(format!(
                        "provider \"{name}\": forwardHeaders cannot include \"{h}\", the client's credentials never go to a provider"
                    ));
                }
                if axum::http::HeaderName::try_from(h.as_str()).is_err() {
                    return Err(format!(
                        "provider \"{name}\": forwardHeaders has \"{h}\", which is not a header name"
                    ));
                }
            }
        }
        crate::opencode::merge(&mut config);
        crate::chatgpt::merge(&mut config);
        config.use_handles();
        for (handle, m) in &config.models {
            if !config.providers.contains_key(&m.provider) {
                return Err(format!(
                    "model \"{handle}\" uses provider \"{}\", which is not a provider (see `custom.providers`)",
                    m.provider
                ));
            }
            for target in &m.fallback {
                if target == handle || !config.models.contains_key(target) {
                    return Err(format!(
                        "model \"{handle}\": fallback \"{target}\" must be another configured model"
                    ));
                }
            }
            if let Some(target) = &m.image_model
                && !config.models.get(target).is_some_and(|t| t.vision)
            {
                return Err(format!(
                    "model \"{handle}\": imageModel \"{target}\" must be a configured model with vision"
                ));
            }
            if let Some(r) = &m.reasoning {
                for v in r.map.values() {
                    if !r.levels.is_empty() && !r.levels.contains(v) {
                        return Err(format!(
                            "model \"{handle}\": reasoning.map sends \"{v}\", which is not in its `levels`"
                        ));
                    }
                }
            }
        }
        config.harnesses.claude.validate(&config.models)?;
        Ok(config)
    }

    pub fn load(path: &std::path::Path) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Config::parse(&text)
    }

    pub fn audit_path(&self) -> Option<PathBuf> {
        match self.audit_log.as_deref() {
            Some("") => None,
            Some(p) => Some(PathBuf::from(p)),
            None => Some(default_audit_path()),
        }
    }

    /// The handle a name stands for: a handle itself, or the bare name of one of your own models.
    pub fn canonical(&self, name: &str) -> Option<&str> {
        self.models
            .get_key_value(name)
            .map(|(k, _)| k.as_str())
            .or_else(|| self.aliases.get(name).map(String::as_str))
    }

    /// Writes the handles settings name by a bare custom name as the handle it stands for, so everything after
    /// parsing compares plain handles.
    fn use_handles(&mut self) {
        let aliases = self.aliases.clone();
        let fix = |h: &mut String| {
            if let Some(handle) = aliases.get(h.as_str()) {
                *h = handle.clone();
            }
        };
        let fix_opt = |h: &mut Option<String>| h.iter_mut().for_each(fix);
        for m in self.models.values_mut() {
            m.fallback.iter_mut().for_each(fix);
            fix_opt(&mut m.image_model);
        }
        let claude = &mut self.harnesses.claude;
        claude.picker.values_mut().for_each(fix);
        if let Some(d) = claude.delegate.as_mut() {
            fix_opt(&mut d.haiku);
            fix_opt(&mut d.sonnet);
            fix_opt(&mut d.opus);
        }
        if let Some(c) = claude.classifier.as_mut() {
            fix(&mut c.model);
        }
        fix_opt(&mut self.harnesses.codex.model);
        fix_opt(&mut self.harnesses.copilot.model);
        fix_opt(&mut self.harnesses.vscode.completion);
        self.harnesses.vscode.roles.values_mut().for_each(fix);
    }

    pub fn handle(&self, handle: &str) -> Option<Resolved<'_>> {
        let (key, model) = self.models.get_key_value(handle).or_else(|| {
            self.models
                .get_key_value(self.aliases.get(handle)?.as_str())
        })?;
        let (provider_name, provider) = self.providers.get_key_value(&model.provider)?;
        Some(Resolved {
            handle: key,
            provider_name,
            provider,
            model,
        })
    }

    /// A request's model: a handle, or the one handle whose provider id it is.
    pub fn resolve(&self, name: &str) -> Option<Resolved<'_>> {
        if let Some(r) = self.handle(name) {
            return Some(r);
        }
        let mut by_id = self.models.iter().filter(|(_, m)| m.id == name);
        match (by_id.next(), by_id.next()) {
            (Some((h, _)), None) => self.handle(h),
            _ => None,
        }
    }
}

/// Replaces `${VAR}` with the value of the environment variable, or nothing when unset.
pub fn expand_env(value: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        match rest[start..].find('}') {
            Some(end) => {
                out.push_str(&env(&rest[start + 2..start + end]).unwrap_or_default());
                rest = &rest[start + end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"{ // jsonc on purpose
        "custom": { "providers": { "p": { "format": "openai", "baseUrl": "http://x/v1/" } }, "models": { "m": { "provider": "p", "id": "vendor/m", "reasoning": { "levels": ["low", "high", "medium", "max"], "map": { "xhigh": "max" } } } } }
        
    }"#;

    #[test]
    fn parses_jsonc_and_defaults() {
        let c = Config::parse(BASE).unwrap();
        assert_eq!(c.providers["p"].base_url, "http://x/v1");
        assert_eq!(c.providers["p"].drop, ["safeguards", "metadata"]);
        assert_eq!(c.listen.port, 8789);
        assert_eq!(c.harnesses.claude.native.sonnet, "claude-sonnet-5-5");
        assert!(c.models["custom/m"].vision);
    }

    #[test]
    fn image_model_must_exist_and_see() {
        let with = |m: &str| {
            Config::parse(&format!(
                r#"{{ "custom": {{ "providers": {{ "p": {{ "format": "openai", "baseUrl": "http://x" }} }}, "models": {{ "a": {{ "provider": "p", "id": "a", "vision": false, "imageModel": "b" }}{m} }} }} }}"#
            ))
        };
        assert!(with("").is_err());
        assert!(with(r#", "b": { "provider": "p", "id": "b", "vision": false }"#).is_err());
        assert!(with(r#", "b": { "provider": "p", "id": "b" }"#).is_ok());
    }

    #[test]
    fn levels_are_spread_by_position_and_overridable() {
        let r = Config::parse(BASE).unwrap().models["custom/m"]
            .reasoning
            .clone()
            .unwrap();
        let got: Vec<String> = CLAUDE_LEVELS.iter().map(|l| r.level_for(l)).collect();
        // Four rungs for five levels: low, medium and high land on distinct rungs, xhigh is overridden.
        assert_eq!(got, ["low", "high", "medium", "max", "max"]);
        assert_eq!(r.level_for("unheard-of"), "unheard-of");
    }

    #[test]
    fn five_rungs_are_the_identity_and_no_levels_pass_names_through() {
        let r = Reasoning {
            levels: CLAUDE_LEVELS.map(String::from).to_vec(),
            ..Default::default()
        };
        assert!(CLAUDE_LEVELS.iter().all(|l| r.level_for(l) == *l));
        assert_eq!(Reasoning::default().level_for("high"), "high");
    }

    #[test]
    fn handles_and_ids_resolve() {
        let c = Config::parse(BASE).unwrap();
        // The handle, the bare name it used to have, and the id the provider knows it by.
        for name in ["custom/m", "m", "vendor/m"] {
            assert_eq!(c.resolve(name).unwrap().handle, "custom/m", "{name}");
        }
        assert!(c.resolve("other").is_none());
        assert_eq!(c.canonical("m"), Some("custom/m"));
        assert_eq!(c.canonical("custom/m"), Some("custom/m"));
        assert_eq!(c.canonical("nope"), None);
    }

    #[test]
    fn settings_may_name_a_model_by_its_bare_name_and_are_read_as_the_handle() {
        let c = Config::parse(
            r#"{ "custom": { "providers": { "p": { "format": "openai", "baseUrl": "http://x" } },
                  "models": { "a": { "provider": "p", "id": "a", "fallback": ["b"] }, "b": { "provider": "p", "id": "b", "vision": true } } },
                "harnesses": { "claude": { "delegate": { "haiku": "a" }, "picker": { "claude-x": "b" }, "classifier": "b" },
                               "vscode": { "completion": "b", "roles": { "ask": "a" } } } }"#,
        )
        .unwrap();
        assert_eq!(c.models["custom/a"].fallback, ["custom/b"]);
        assert_eq!(
            c.harnesses
                .claude
                .delegate
                .as_ref()
                .unwrap()
                .haiku
                .as_deref(),
            Some("custom/a")
        );
        assert_eq!(c.harnesses.claude.picker["claude-x"], "custom/b");
        assert_eq!(
            c.harnesses.claude.classifier.as_ref().unwrap().model,
            "custom/b"
        );
        assert_eq!(c.harnesses.vscode.completion.as_deref(), Some("custom/b"));
        assert_eq!(c.harnesses.vscode.roles["ask"], "custom/a");
    }

    #[test]
    fn a_name_that_already_has_the_prefix_is_not_prefixed_twice() {
        let c = Config::parse(
            r#"{ "custom": { "providers": { "p": { "format": "openai", "baseUrl": "http://x" } },
                  "models": { "custom/a": { "provider": "p", "id": "a" } } } }"#,
        )
        .unwrap();
        assert!(c.models.contains_key("custom/a") && c.aliases.is_empty());
    }

    #[test]
    fn mistakes_are_named() {
        let bad = |t: &str| Config::parse(t).unwrap_err();
        assert!(
            bad(r#"{ "custom": { "models": { "m": { "provider": "nope", "id": "x" } } } }"#)
                .contains("not a provider")
        );
        assert!(
            bad(&BASE.replace(
                "\"custom\"",
                "\"harnesses\": { \"claude\": { \"delegate\": { \"haiku\": \"zz\" } } }, \"custom\""
            ))
            .contains("delegate.haiku")
        );
        assert!(
            bad(&BASE.replace(
                "\"custom\"",
                "\"harnesses\": { \"claude\": { \"classifier\": \"zz\" } }, \"custom\""
            ))
            .contains("classifier")
        );
        assert!(
            bad(r#"{ "custom": { "providers": { "p": { "format": "openai", "baseUrl": "x", "oops": 1 } } } }"#)
                .contains("oops")
        );
        assert!(
            bad(r#"{ "custom": { "providers": { "p": { "format": "openai", "baseUrl": "x", "forwardHeaders": ["Authorization"] } } } }"#)
                .contains("forwardHeaders")
        );
    }

    #[test]
    fn expands_env() {
        let env = |n: &str| (n == "USER").then(|| "me".to_string());
        assert_eq!(expand_env("u-${USER}-${NOPE}!", &env), "u-me-!");
    }
}
