//! What the Claude harness (Claude Desktop's Code tab and Claude Code) adds to the shared providers and models.

use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};

use crate::config::Model;

fn yes() -> bool {
    true
}

fn default_anthropic() -> String {
    "https://api.anthropic.com".into()
}

/// Model ids Claude Code gets for its `haiku`, `sonnet` and `opus` aliases. The router resolves
/// them per request, which lets a session switch back to Claude without a restart.
pub const DELEGATE_IDS: [(&str, &str); 3] = [
    ("haiku", "modmate-haiku"),
    ("sonnet", "modmate-sonnet"),
    ("opus", "modmate-opus"),
];

/// Claude Code aliases and the model each runs. Any subset.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Delegate {
    pub haiku: Option<String>,
    pub sonnet: Option<String>,
    pub opus: Option<String>,
}

impl Delegate {
    pub fn get(&self, alias: &str) -> Option<&String> {
        match alias {
            "haiku" => self.haiku.as_ref(),
            "sonnet" => self.sonnet.as_ref(),
            "opus" => self.opus.as_ref(),
            _ => None,
        }
    }
}

/// The Claude models the aliases mean in `claude` mode, and when `fallbackToClaude` applies.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaudeIds {
    #[serde(default = "haiku")]
    pub haiku: String,
    #[serde(default = "sonnet")]
    pub sonnet: String,
    #[serde(default = "opus")]
    pub opus: String,
}

fn haiku() -> String {
    "claude-haiku-5-5".into()
}
fn sonnet() -> String {
    "claude-sonnet-5-5".into()
}
fn opus() -> String {
    "claude-opus-5-5".into()
}

impl Default for ClaudeIds {
    fn default() -> Self {
        ClaudeIds {
            haiku: haiku(),
            sonnet: sonnet(),
            opus: opus(),
        }
    }
}

impl ClaudeIds {
    pub fn get(&self, alias: &str) -> Option<&String> {
        match alias {
            "haiku" => Some(&self.haiku),
            "sonnet" => Some(&self.sonnet),
            "opus" => Some(&self.opus),
            _ => None,
        }
    }
}

fn default_classifier_timeout() -> u64 {
    30
}

/// A handle, or this object. Claude Code's own Auto mode check runs on Anthropic's servers and does
/// not exist for other endpoints: this model judges each tool call in its place, in a hook.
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
    #[serde(default = "yes")]
    inherit_claude_rules: bool,
    #[serde(default = "default_classifier_timeout")]
    timeout_seconds: u64,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(from = "ClassifierSpec")]
pub struct Classifier {
    /// Handle of the model that judges tool calls.
    pub model: String,
    /// Extra policy text appended to the built-in one.
    pub rules: Option<String>,
    /// Also apply the `autoMode` rules from Claude Code's settings files.
    pub inherit_claude_rules: bool,
    pub timeout_seconds: u64,
}

impl From<ClassifierSpec> for Classifier {
    fn from(spec: ClassifierSpec) -> Self {
        match spec {
            ClassifierSpec::Handle(model) => Classifier {
                model,
                rules: None,
                inherit_claude_rules: true,
                timeout_seconds: default_classifier_timeout(),
            },
            ClassifierSpec::Full(f) => Classifier {
                model: f.model,
                rules: f.rules,
                inherit_claude_rules: f.inherit_claude_rules,
                timeout_seconds: f.timeout_seconds,
            },
        }
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaudeSettings {
    /// Claude Code's `haiku`, `sonnet` and `opus` run these.
    pub delegate: Option<Delegate>,
    /// The Claude models the aliases mean in `claude` mode, and when `fallbackToClaude` applies.
    #[serde(default)]
    pub native: ClaudeIds,
    /// A delegate request fails when its provider does. `true`: answer from Claude instead (spends the Claude subscription unasked).
    #[serde(default)]
    pub fallback_to_claude: bool,
    /// Entries Claude Desktop's picker already lists -> the model they run. Desktop lists Claude models only.
    #[serde(default)]
    pub picker: HashMap<String, String>,
    pub classifier: Option<Classifier>,
    /// Where requests for models that are not configured go, with the client's own login.
    #[serde(default = "default_anthropic")]
    pub anthropic: String,
}

impl Default for ClaudeSettings {
    fn default() -> Self {
        ClaudeSettings {
            delegate: None,
            native: ClaudeIds::default(),
            fallback_to_claude: false,
            picker: HashMap::new(),
            classifier: None,
            anthropic: default_anthropic(),
        }
    }
}

impl ClaudeSettings {
    pub fn validate(&self, models: &BTreeMap<String, Model>) -> Result<(), String> {
        let known = |what: String, handle: &str| -> Result<(), String> {
            if models.contains_key(handle) {
                Ok(())
            } else {
                Err(format!(
                    "harnesses.claude.{what} \"{handle}\" is not a key of `models`"
                ))
            }
        };
        for (alias, handle) in self
            .delegate
            .iter()
            .flat_map(|d| {
                [
                    ("haiku", &d.haiku),
                    ("sonnet", &d.sonnet),
                    ("opus", &d.opus),
                ]
            })
            .filter_map(|(a, h)| h.as_ref().map(|h| (a, h)))
        {
            known(format!("delegate.{alias}"), handle)?;
        }
        for (claude_id, handle) in &self.picker {
            known(format!("picker \"{claude_id}\""), handle)?;
        }
        if let Some(c) = &self.classifier {
            known("classifier".into(), &c.model)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    const BASE: &str = r#"{ "providers": { "p": { "format": "openai", "baseUrl": "http://x/v1" } }, "models": { "m": { "provider": "p", "id": "x" } } }"#;

    fn claude(settings: &str) -> Result<crate::harness::claude::ClaudeSettings, String> {
        Config::parse(&BASE.replace(
            "\"models\"",
            &format!("\"harnesses\": {{ \"claude\": {settings} }}, \"models\""),
        ))
        .map(|c| c.harnesses.claude)
    }

    #[test]
    fn classifier_takes_a_handle_or_an_object() {
        let with = |c: &str| {
            claude(&format!("{{ \"classifier\": {c} }}"))
                .unwrap()
                .classifier
                .unwrap()
        };
        assert_eq!(with("\"m\"").timeout_seconds, 30);
        assert_eq!(
            with("{ \"model\": \"m\", \"timeoutSeconds\": 5 }").timeout_seconds,
            5
        );
    }

    #[test]
    fn picker_and_delegate_must_name_models() {
        assert!(
            claude(r#"{ "picker": { "claude-x": "m" }, "delegate": { "haiku": "m" } }"#).is_ok()
        );
        assert!(
            claude(r#"{ "picker": { "claude-x": "zz" } }"#)
                .unwrap_err()
                .contains("picker")
        );
    }
}
