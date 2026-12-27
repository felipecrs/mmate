//! What Claude Code (in a terminal and in Claude Desktop's Code tab) adds to the shared providers and models.

use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::num::NonZeroUsize;

fn default_anthropic() -> String {
    "https://api.anthropic.com".into()
}

/// Claude Code's aliases, each with the id an earlier mmate gave its sessions for it (`mmate-sonnet`, still
/// answered; `fable` came later and only follows the pattern). Sessions now keep Claude Code's own ids and the
/// router matches them by family.
pub const DELEGATE_IDS: [(&str, &str); 4] = [
    ("haiku", "mmate-haiku"),
    ("sonnet", "mmate-sonnet"),
    ("opus", "mmate-opus"),
    ("fable", "mmate-fable"),
];

/// The Claude models the aliases mean in `native` mode, and when `fallbackToNative` applies.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeIds {
    #[serde(default = "haiku")]
    pub haiku: String,
    #[serde(default = "sonnet")]
    pub sonnet: String,
    #[serde(default = "opus")]
    pub opus: String,
    #[serde(default = "fable")]
    pub fable: String,
}

fn haiku() -> String {
    "claude-haiku-5-5".into()
}
fn sonnet() -> String {
    "claude-sonnet-5-6".into()
}
fn opus() -> String {
    "claude-opus-5-6".into()
}
fn fable() -> String {
    "claude-fable-5-2".into()
}

impl Default for ClaudeIds {
    fn default() -> Self {
        ClaudeIds {
            haiku: haiku(),
            sonnet: sonnet(),
            opus: opus(),
            fable: fable(),
        }
    }
}

impl ClaudeIds {
    pub fn get(&self, alias: &str) -> Option<&String> {
        match alias {
            "haiku" => Some(&self.haiku),
            "sonnet" => Some(&self.sonnet),
            "opus" => Some(&self.opus),
            "fable" => Some(&self.fable),
            _ => None,
        }
    }
}

/// A way to open Claude Code on one of your models: `mmate run <name>`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// The model that answers the session: the one it starts on, and every Claude model Claude Code asks
    /// for on its own (subagents, background requests, web search). Your own model names stay as asked.
    pub model: String,
    /// Arguments for Claude Code, put before yours.
    #[serde(default)]
    pub args: Vec<String>,
    /// Exceptions: a Claude Code alias (`haiku`, `sonnet`, `opus`, `fable`) or a Claude model id, mapped to the
    /// model that answers for it in this profile instead of `model`.
    #[serde(default)]
    pub models: BTreeMap<String, String>,
    /// Per request, never from the config: a model your `stuck` rule put in it, which stays as asked.
    #[serde(skip)]
    pub keep: Option<String>,
}

fn default_classifier_timeout() -> u64 {
    30
}

/// A model, or this object. Claude Code's own Auto mode check runs on Anthropic's servers and does
/// not exist for other endpoints: this model judges each tool call of a `safeguards` reply in its
/// place, and the router hands the verdicts back as `safeguard_results`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
enum ClassifierSpec {
    Handle(String),
    Full(ClassifierFull),
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClassifierFull {
    model: String,
    rules: Option<String>,
    #[serde(default = "default_classifier_timeout")]
    timeout_seconds: u64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(from = "ClassifierSpec")]
pub struct Classifier {
    /// The model that judges tool calls.
    pub model: String,
    /// Extra policy text appended to the built-in one.
    pub rules: Option<String>,
    pub timeout_seconds: u64,
}

impl From<ClassifierSpec> for Classifier {
    fn from(spec: ClassifierSpec) -> Self {
        match spec {
            ClassifierSpec::Handle(model) => Classifier {
                model,
                rules: None,
                timeout_seconds: default_classifier_timeout(),
            },
            ClassifierSpec::Full(f) => Classifier {
                model: f.model,
                rules: f.rules,
                timeout_seconds: f.timeout_seconds,
            },
        }
    }
}

fn three() -> NonZeroUsize {
    NonZeroUsize::MIN.saturating_add(2)
}

/// When the same shell command fails `after` times, the next `turns` requests go to `model`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stuck {
    /// The stronger model: one of yours, or a Claude model id such as `claude-opus-5-6` that `models`
    /// does not send elsewhere. A session already on it is left alone.
    pub model: String,
    /// Failures of one command, with no success between, that count as stuck.
    #[serde(default = "three")]
    pub after: NonZeroUsize,
    /// How many requests then go to `model` before the session's own model is back, answered or
    /// not. The same command succeeding sends the session back sooner.
    #[serde(default = "three")]
    pub turns: NonZeroUsize,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaudeSettings {
    /// The model `mmate claude` starts on when you pass no `--model`. Default: none, Claude Code
    /// starts on its own model, which `models` may map to one of yours.
    pub model: Option<String>,
    /// A Claude Code alias (`haiku`, `sonnet`, `opus`, `fable`) or a Claude model id -> the model that answers
    /// for it. The aliases are what Claude Code uses on its own (subagents, `/model sonnet`); the ids
    /// are entries Claude Desktop's model picker already lists, which shows Claude models only.
    #[serde(default)]
    pub models: BTreeMap<String, String>,
    /// The model that stands in for Claude Code's Auto mode check.
    pub auto_mode: Option<Classifier>,
    /// Ask a stronger model while a command keeps failing. Switching costs a prompt cache write, and
    /// no test shows it gets a session unstuck. Default: none.
    pub stuck: Option<Stuck>,
    /// The model that checks each turn's final reply against the tool calls of the conversation and their
    /// results, and flags a claim nothing backs ("tests pass" with no test run). The band and `mmate status`
    /// show the flags. Unset, nothing is checked.
    pub claim_check: Option<Classifier>,
    /// The Claude models the aliases mean in `native` mode, and when `fallbackToNative` applies.
    #[serde(default)]
    pub native: ClaudeIds,
    /// A request for an alias fails when its provider does. `true`: answer from Claude instead
    /// (spends the Claude subscription unasked).
    #[serde(default)]
    pub fallback_to_native: bool,
    /// The model that answers for Claude's own models while your plan's usage limit is reached; they
    /// go to Claude again when the limit resets. Default: none, Claude Code shows the limit.
    pub on_usage_limit: Option<String>,
    /// Where requests for Claude models go, with your Claude login.
    #[serde(default = "default_anthropic")]
    pub anthropic: String,
    /// Windows, Claude Desktop from the Microsoft Store: start Claude Code outside the package's private
    /// copy of AppData, as a child of Explorer. Every process the package runs leaks kernel memory (until
    /// the next restart) when it opens a path through a link under AppData, as uv's Python and nvm's
    /// Node do. Claude Code then sees the real AppData, as in a terminal. `false` starts it as Desktop
    /// does. `mmate mode off` leaves it alone either way. Ignored elsewhere.
    #[serde(default = "default_breakaway")]
    pub breakaway: bool,
}

fn default_breakaway() -> bool {
    true
}

impl Default for ClaudeSettings {
    fn default() -> Self {
        ClaudeSettings {
            model: None,
            models: BTreeMap::new(),
            auto_mode: None,
            stuck: None,
            claim_check: None,
            native: ClaudeIds::default(),
            fallback_to_native: false,
            on_usage_limit: None,
            anthropic: default_anthropic(),
            breakaway: default_breakaway(),
        }
    }
}

impl ClaudeSettings {
    /// The model behind one of Claude Code's aliases (`haiku`, `sonnet`, `opus`, `fable`), when it is mapped.
    pub fn delegate(&self, alias: &str) -> Option<&String> {
        DELEGATE_IDS
            .iter()
            .any(|(a, _)| *a == alias)
            .then(|| self.models.get(alias))
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    const BASE: &str = r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x/v1" } }, "models": { "m": { "provider": "p", "id": "x" } } }"#;

    fn claude(settings: &str) -> Result<crate::harness::claude::ClaudeSettings, String> {
        Config::parse(&BASE.replace(
            "\"sources\"",
            &format!("\"harnesses\": {{ \"claude\": {settings} }}, \"sources\""),
        ))
        .map(|c| c.harnesses.claude)
    }

    #[test]
    fn auto_mode_takes_a_model_or_an_object() {
        let with = |c: &str| {
            claude(&format!("{{ \"autoMode\": {c} }}"))
                .unwrap()
                .auto_mode
                .unwrap()
        };
        assert_eq!(with("\"m\"").timeout_seconds, 30);
        assert_eq!(
            with("{ \"model\": \"m\", \"timeoutSeconds\": 5 }").timeout_seconds,
            5
        );
    }

    #[test]
    fn breakaway_is_on_unless_turned_off() {
        assert!(claude("{}").unwrap().breakaway);
        assert!(!claude(r#"{ "breakaway": false }"#).unwrap().breakaway);
        assert!(claude(r#"{ "breakaway": "off" }"#).is_err());
    }

    #[test]
    fn models_must_name_models_and_only_aliases_delegate() {
        let s = claude(r#"{ "models": { "claude-x": "m", "haiku": "m" } }"#).unwrap();
        assert_eq!(s.delegate("haiku").map(String::as_str), Some("m"));
        assert_eq!(s.delegate("claude-x"), None);
        assert!(
            claude(r#"{ "models": { "claude-x": "zz" } }"#)
                .unwrap_err()
                .starts_with("harnesses.claude.models.claude-x:")
        );
    }
}
