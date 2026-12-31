//! The small structs the config holds for each harness and for opencode. They are only data, so they are here and not
//! beside the code that installs and runs each harness, which keeps the config buildable for WebAssembly (ADR 0020).

use schemars::JsonSchema;
use serde::Deserialize;

pub mod claude;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodexSettings {
    /// The model Codex starts on when you pass none (`-m`). Default: `defaultModel`.
    pub model: Option<String>,
    /// A model Codex asks for on its own (its own picker, `-m gpt-5.5`) -> the model that answers
    /// for it. Names not listed here are looked up as they are.
    #[serde(default)]
    pub models: std::collections::BTreeMap<String, String>,
    /// A request for a name in `models` fails when the model that answers for it does. `true`: answer from Codex's
    /// own login instead (spends the ChatGPT plan, or the OpenAI API key, unasked).
    #[serde(default)]
    pub fallback_to_native: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CopilotSettings {
    /// The model Copilot starts on when you pass none (`--model`). Default: `defaultModel`.
    pub model: Option<String>,
    /// The well-known model Copilot configures its agent for (tools, prompts, limits) for every model
    /// that sets no `family` of its own. Default: each model's family, from its upstream id.
    pub family: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgySettings {
    /// The model `agy` starts on when you pass none (`--model`), and the one that answers for its own Gemini
    /// models. Default: `defaultModel`.
    pub model: Option<String>,
    /// A model `agy` asks for on its own (such as `gemini-3.1-flash-lite` for a subagent) -> the model that
    /// answers for it. A Gemini model not listed here is answered by `model`.
    #[serde(default)]
    pub models: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Opencode {
    /// The opencode executable, when it is not `opencode` on the PATH. A relative path starts at your home folder.
    pub command: Option<String>,
}
