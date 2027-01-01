//! The configuration: providers (an endpoint speaking one API), models (served by a provider), the
//! sources other models come from, and what each harness adds on top.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

pub use crate::options::claude::Profile;

/// Claude Code's effort levels, lowest to highest. A model's `reasoning.levels` is spread over them.
pub const CLAUDE_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Compress {
    Zstd,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Api {
    /// The Anthropic Messages API: `<baseUrl>/v1/messages`.
    Messages,
    /// OpenAI chat completions: `<baseUrl>/chat/completions`. Requests and replies are translated.
    Chat,
    /// OpenAI Responses: `<baseUrl>/responses`, always streamed. The ChatGPT subscription's Codex
    /// backend speaks only this. Requests and replies are translated.
    Responses,
    /// Google's Gemini API: `<baseUrl>/models/<model>:generateContent`, streamed as
    /// `:streamGenerateContent`. Requests and replies are translated.
    Gemini,
}

impl Api {
    /// The API is not the Messages API Claude Code speaks, so requests and replies are translated.
    pub fn translated(self) -> bool {
        self != Api::Messages
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum CountTokens {
    /// Ask the provider, and count locally when it does not answer with success.
    #[default]
    Auto,
    /// Never ask: for providers without the endpoint or that rate limit bursts.
    Local,
    /// Relay the provider's answer, whatever it is.
    Provider,
}

/// Where a provider's key comes from. When both are set, `env` wins while the variable is set.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Auth {
    /// Environment variable holding the key, read from the router's environment: a router that
    /// Claude Desktop or an editor started does not see your shell's variables. Prefer `credential`.
    pub env: Option<String>,
    /// Name of a key stored with `mmate auth add NAME`, kept in mmate's state folder or the OS keychain.
    pub credential: Option<String>,
    /// Header carrying the key: `x-api-key` for the Messages API, `x-goog-api-key` for Gemini,
    /// `authorization` (as a bearer token) for the others and for the `claude-code` login.
    pub header: Option<String>,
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
    pub(crate) fn removes(&self, entry: &str) -> bool {
        self.remove
            .iter()
            .any(|pattern| match pattern.strip_suffix('*') {
                Some(prefix) => entry.starts_with(prefix),
                None => entry == pattern,
            })
    }

    pub fn apply(&self, list: &str) -> String {
        let mut entries: Vec<&str> = list
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty() && !self.removes(e))
            .collect();
        for a in &self.add {
            if !entries.contains(&a.as_str()) {
                entries.push(a);
            }
        }
        entries.join(",")
    }
}

fn default_timeout() -> u64 {
    300
}

fn default_forward_headers() -> Vec<String> {
    vec!["content-type".into()]
}

fn default_drop() -> Vec<String> {
    // They carry the working directory, git state and account ids.
    vec!["safeguards".into(), "metadata".into()]
}

impl Provider {
    /// `path` under the base URL, ahead of any query the base URL carries (Azure's `?api-version=`).
    /// A `path` with a query of its own joins it.
    pub fn url(&self, path: &str) -> String {
        let (base, query) = match self.base_url.split_once('?') {
            Some((base, query)) => (base.trim_end_matches('/'), Some(query)),
            None => (self.base_url.as_str(), None),
        };
        match (path.split_once('?'), query) {
            (Some((path, own)), Some(query)) => format!("{base}{path}?{query}&{own}"),
            (None, Some(query)) => format!("{base}{path}?{query}"),
            _ => format!("{base}{path}"),
        }
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provider {
    /// The API the provider speaks.
    pub api: Api,
    /// Messages API: the host root (`https://api.anthropic.com`). Gemini: the root with the version
    /// (`https://generativelanguage.googleapis.com/v1beta`). The others: the root the OpenAI SDKs
    /// take (`https://api.openai.com/v1`). A query on it (Azure's `?api-version=`) is kept, after the endpoint.
    pub base_url: String,
    /// Where the key comes from.
    #[serde(default)]
    pub auth: Auth,
    /// Extra request headers. A string is sent as is (`${VAR}` is replaced from the environment).
    /// `null` drops the header from the request instead (for a gateway that rejects one the client
    /// sends). An object edits the comma-separated list in the header the client sent, with no
    /// need to list it in `forwardHeaders`, for example `{ "remove": ["oauth-*"] }` on `anthropic-beta`.
    #[serde(default)]
    pub headers: HashMap<String, Option<HeaderSetting>>,
    /// Headers of the client's request passed on to this provider. Nothing else of the client's
    /// is, and never its credentials (`authorization`, `x-api-key`, `x-goog-api-key`, `cookie`).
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
    /// Messages API: text the first system block must start with. A subscription token (OAuth) is
    /// only accepted for requests that say they come from Claude Code; a request that already starts
    /// with it is left as it is.
    pub system_prefix: Option<String>,
    /// How Claude Code's token counts are answered.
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
    /// Text added at the end of the system prompt of a request that carries tools, for models that
    /// need telling how to work with a harness's tools. A model's own `instructions` replaces it; an
    /// empty one turns it off for that model. Not added to what Codex sends a `responses` provider,
    /// nor to a request that sets `tool_choice` to `none`.
    pub instructions: Option<String>,
    /// Seconds to wait for the provider's reply to start: its headers, and for a request translated to
    /// another API its first token too, or the whole reply when it is not streamed (OpenRouter
    /// answers at once and sends only comments while it waits for a host). After that the request ends as
    /// a 504, which a model's `fallback` treats as a failure. An error's body has this long to arrive too,
    /// after which the error goes on without it. A model that thinks for minutes before it streams anything
    /// needs more.
    #[serde(default = "default_timeout")]
    pub timeout_seconds: u64,
    /// Pass Anthropic's `cache_control` markers on to the provider, as content parts of the chat API
    /// (OpenRouter takes them for Anthropic and Gemini models). Without it they are left out.
    #[serde(default)]
    pub cache_control: bool,
    /// Ask the provider which models it has (`GET <baseUrl>/models`), at `mmate refresh` and every
    /// few hours. `false` for a provider with no such endpoint: list its models in `models`.
    #[serde(default = "yes")]
    pub discover: bool,
    /// Models of this provider by upstream id, as `provider/<provider>/<id>`. They add to the
    /// discovered ones, and what they set wins over what discovery found.
    #[serde(default)]
    pub models: BTreeMap<String, ModelInput>,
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
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Off {
    /// This value in the effort parameter (for example `none`).
    Level(String),
    /// A different parameter, set to a value (for example `thinking` to `{"type":"disabled"}`).
    Param { param: String, value: Value },
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reasoning {
    /// Where the level goes, as a dotted path in the request body. Default `output_config.effort`
    /// for the Messages API, `reasoning_effort` for chat, `reasoning.effort` for Responses and
    /// `generationConfig.thinkingConfig.thinkingLevel` for Gemini.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub param: Option<String>,
    /// The model's levels, lowest reasoning first. A level that names one of them is sent as it is;
    /// Claude Code's other levels are spread over them by position. Empty: Claude Code's level
    /// names are sent as they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<String>,
    /// Overrides for single Claude Code levels (`{"high": "medium"}`).
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub map: HashMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub off: Option<Off>,
    /// Pins the effort of every request to this model, whatever it asks for: a level of the model's own, one of
    /// Claude Code's (resolved through `levels` and `map`), or `off`, which sends what `off` says. The model is
    /// then this model at this effort and its effort menu is not shown, for the harness slots that take a model
    /// name and nothing else (VS Code's `chat.utilityModel`, Auto mode's judge).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl Reasoning {
    /// What a request that asked for `asked` is sent: the pinned effort, else the model's level for it.
    pub fn sent_for(&self, asked: &str) -> String {
        match (&self.effort, &self.off) {
            (Some(e), Some(Off::Level(v))) if e == "off" => v.clone(),
            (Some(e), _) if e == "off" => "off".into(),
            (Some(e), _) => self.level_for(e),
            (None, _) => self.level_for(asked),
        }
    }

    /// The model's level for what the caller asked: one of Claude Code's levels, or a level of the
    /// model's own that VS Code's effort menu picked.
    pub fn level_for(&self, asked: &str) -> String {
        if let Some(v) = self.map.get(asked) {
            return v.clone();
        }
        // A level the model itself has goes as it is: what the effort menu picked, and a Claude
        // Code level that names one.
        if self.levels.iter().any(|l| l == asked) {
            return asked.into();
        }
        let Some(pos) = CLAUDE_LEVELS.iter().position(|l| *l == asked) else {
            return asked.into();
        };
        if self.levels.is_empty() {
            return asked.into();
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
    /// The upstream id: the provider's own name for the model.
    pub id: String,
    /// What harnesses show for the model. Default: the last part of the upstream id.
    pub name: Option<String>,
    /// The well-known model this one answers as, which Copilot and VS Code tune their prompts and
    /// tools for (`claude-sonnet-4.6`, `gpt-5.4`). Default: derived from the upstream id.
    pub family: Option<String>,
    /// Context window in tokens. The shim hands it to Claude Code.
    pub context: Option<u64>,
    /// The largest `max_tokens` the provider accepts: bigger requests are lowered to it.
    pub max_output: Option<u64>,
    /// `false` replaces images with a text note instead of failing.
    #[serde(default = "yes")]
    pub vision: bool,
    /// The model that takes over a request whose current turn carries an image, when this one has
    /// `vision: false`. Without it the image is replaced by a text note.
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
    /// Replaces the provider's `instructions` for this model; empty turns them off.
    pub instructions: Option<String>,
    /// Replaces the provider's `timeoutSeconds` for this model: a small model with a `fallback` wants a faster
    /// switch-over than a large patient one on the same provider.
    pub timeout_seconds: Option<u64>,
}

impl Model {
    /// What harnesses show for the model: its `name`, else the last part of the upstream id.
    pub fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .unwrap_or_else(|| self.id.rsplit('/').next().unwrap_or(&self.id))
    }

    /// The context window in tokens: the known one, else [`ASSUMED_CONTEXT`].
    pub fn context_or_assumed(&self) -> u64 {
        self.context.unwrap_or(ASSUMED_CONTEXT)
    }

    /// The well-known model this one answers as: its `family`, else the one its upstream id names.
    pub fn family(&self) -> String {
        self.family
            .clone()
            .unwrap_or_else(|| crate::vscode_plan::family_of(&self.id))
    }
}

/// What a `models` entry or a provider's `models` entry sets. Every field is optional: a provider's
/// models get `provider` and `id` from where they are written, and an entry of `models` that names
/// an existing model changes only the fields it sets.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelInput {
    /// Key of an entry in `providers`. With `id`, this entry is a model of its own.
    pub provider: Option<String>,
    /// The upstream id: the provider's own name for the model.
    pub id: Option<String>,
    /// What harnesses show for the model. Default: the last part of the upstream id.
    pub name: Option<String>,
    /// The well-known model this one answers as, which Copilot and VS Code tune their prompts and
    /// tools for (`claude-sonnet-4.6`, `gpt-5.4`). Default: derived from the upstream id.
    pub family: Option<String>,
    /// Context window in tokens. The shim hands it to Claude Code. Default: what the provider's
    /// model list says, else 128000 (shown as assumed by `mmate check`).
    pub context: Option<u64>,
    /// The largest `max_tokens` the provider accepts: bigger requests are lowered to it.
    pub max_output: Option<u64>,
    /// `false` replaces images with a text note instead of failing.
    pub vision: Option<bool>,
    /// The model that takes over a request whose current turn carries an image, when this one has
    /// `vision: false`. Without it the image is replaced by a text note.
    pub image_model: Option<String>,
    /// Models to try, in order, when this one answers 429 (rate limited), 402 (out of quota) or a 5xx, or
    /// cannot be reached: the request goes on to the next one and the session carries on.
    pub fallback: Option<Vec<String>>,
    pub reasoning: Option<Reasoning>,
    /// Name of the output limit field, when it is not `max_tokens` (for example `max_completion_tokens`).
    pub max_tokens_param: Option<String>,
    /// Replaces the provider's `drop` for this model.
    pub drop: Option<Vec<String>>,
    /// Merged over the provider's `body`.
    pub body: Option<Value>,
    /// Replaces the provider's `instructions` for this model; empty turns them off.
    pub instructions: Option<String>,
    /// Replaces the provider's `timeoutSeconds` for this model: a small model with a `fallback` wants a faster
    /// switch-over than a large patient one on the same provider.
    pub timeout_seconds: Option<u64>,
}

impl Model {
    /// A model of `provider` named `id` upstream, with what `input` sets.
    pub fn from_input(provider: &str, id: &str, input: &ModelInput) -> Model {
        let mut m = Model {
            provider: provider.into(),
            id: id.into(),
            name: None,
            family: None,
            context: None,
            max_output: None,
            vision: true,
            image_model: None,
            fallback: vec![],
            reasoning: None,
            max_tokens_param: None,
            drop: None,
            body: None,
            instructions: None,
            timeout_seconds: None,
        };
        m.apply(input);
        m
    }

    /// Takes the fields `input` sets, leaving the others as they are.
    pub fn apply(&mut self, input: &ModelInput) {
        fn set<T: Clone>(field: &mut Option<T>, value: &Option<T>) {
            if value.is_some() {
                *field = value.clone();
            }
        }
        set(&mut self.name, &input.name);
        set(&mut self.family, &input.family);
        set(&mut self.context, &input.context);
        set(&mut self.max_output, &input.max_output);
        set(&mut self.image_model, &input.image_model);
        set(&mut self.reasoning, &input.reasoning);
        set(&mut self.max_tokens_param, &input.max_tokens_param);
        set(&mut self.drop, &input.drop);
        set(&mut self.body, &input.body);
        set(&mut self.instructions, &input.instructions);
        set(&mut self.timeout_seconds, &input.timeout_seconds);
        if let Some(v) = input.vision {
            self.vision = v;
        }
        if let Some(f) = &input.fallback {
            self.fallback = f.clone();
        }
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Listen {
    /// An IPv4 loopback address or `localhost`: the router serves this machine only.
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    /// More names the router answers to, on any port, such as `host.docker.internal` for a program in a container. It
    /// refuses a request that names any other host than `localhost` or a loopback address, so that a web page cannot
    /// reach it by DNS rebinding, and whoever controls the DNS of a name listed here can. Bare names and addresses only:
    /// no scheme, port, path, wildcard or brackets.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
}

impl Default for Listen {
    fn default() -> Self {
        Listen {
            host: default_host(),
            port: default_port(),
            allowed_hosts: Vec::new(),
        }
    }
}

fn default_host() -> String {
    "127.0.0.1".into()
}
fn default_port() -> u16 {
    8789
}

/// `true`, `false`, or opencode's options (which also mean on).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum OpencodeSource {
    On(bool),
    With(crate::options::Opencode),
}

impl Default for OpencodeSource {
    fn default() -> Self {
        OpencodeSource::On(false)
    }
}

impl OpencodeSource {
    /// The options, when opencode's models are on.
    pub fn options(&self) -> Option<crate::options::Opencode> {
        match self {
            OpencodeSource::On(true) => Some(Default::default()),
            OpencodeSource::On(false) => None,
            OpencodeSource::With(o) => Some(o.clone()),
        }
    }
}

/// Where models come from besides your own `models`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sources {
    /// The models and credentials of your installed opencode, as `opencode/<provider>/<model>`. The router
    /// runs `opencode serve` to read them.
    #[serde(default)]
    pub opencode: OpencodeSource,
    /// The models of your Codex login (`codex login`), as `codex/<model>`. On when you are signed in.
    #[serde(default = "yes")]
    pub codex: bool,
}

impl Default for Sources {
    fn default() -> Self {
        Sources {
            opencode: OpencodeSource::default(),
            codex: true,
        }
    }
}

/// What each harness adds on top of the shared models.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Harnesses {
    /// Claude Code, in a terminal and in Claude Desktop.
    #[serde(default)]
    pub claude: crate::options::claude::ClaudeSettings,
    #[serde(default)]
    pub codex: crate::options::CodexSettings,
    /// GitHub Copilot CLI.
    #[serde(default)]
    pub copilot: crate::options::CopilotSettings,
    /// Antigravity CLI (`agy`), in API-key mode.
    #[serde(default)]
    pub agy: crate::options::AgySettings,
    #[serde(default)]
    pub vscode: crate::vscode_plan::VscodeSettings,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    /// Where the JSON schema for editors lives. Not read.
    #[serde(rename = "$schema")]
    #[allow(dead_code)]
    schema: Option<String>,
    /// The model every harness starts on when it is given none; a harness's own `model` wins. Default: the
    /// first of your models (a large one first), else the first model of any source.
    pub default_model: Option<String>,
    /// Your providers by name. Once the config is read, also those of the sources.
    #[serde(default)]
    pub providers: BTreeMap<String, Provider>,
    /// Changes to models, and models of your own, by handle. A key that is the handle of a model
    /// (`provider/openrouter/z-ai/glm-5`, `opencode/anthropic/claude-sonnet-5-5`) changes the fields
    /// it sets. Any other key is a model of yours, named as you like, and needs a `provider` and an
    /// `id`; so does a key that gives both, which replaces that model.
    #[serde(default, rename = "models")]
    pub user_models: BTreeMap<String, ModelInput>,
    /// Every model once the config is read, by handle: those of your providers
    /// (`provider/<provider>/<id>`), `opencode/<provider>/<model>`, `codex/<model>` and your own.
    #[serde(skip)]
    #[schemars(skip)]
    pub models: BTreeMap<String, Model>,
    /// What was taken from Codex's files. The router reloads when this changes, not each time Codex writes them.
    #[serde(skip)]
    #[schemars(skip)]
    pub codex_login: Value,
    /// Where models come from besides your own.
    #[serde(default)]
    pub sources: Sources,
    /// What each harness adds on top of the shared models.
    #[serde(default)]
    pub harnesses: Harnesses,
    /// Named ways to open Claude Code on one of your models (`mmate run <name>`). A name is lowercase
    /// letters, digits, `-` and `_`.
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    /// Lets Claude Code, Codex and Copilot CLI hand a task to the installed Antigravity CLI (`agy`), after
    /// `mmate install antigravity`. Antigravity's models are never among yours: its terms forbid that. Default: false.
    #[serde(default)]
    pub antigravity_subagent: bool,
    /// Where the router listens. The shim starts it on demand on the first session and reuses a
    /// running one, so a fixed port, not 0.
    #[serde(default)]
    pub listen: Listen,
    /// JSON lines, one per model request. Empty string turns it off. At 10 MiB the file starts
    /// over, and the full one is kept as `<file>.1` (replacing the one before).
    pub audit_log: Option<String>,
    /// How long, in seconds, later requests skip a model that answered 429, 402 or 5xx, or did not answer in time,
    /// and go to its fallback. The provider's `retry-after` wins. Never more than an hour. 0 turns it off. Default: 60.
    pub cooldown_seconds: Option<u64>,
}

/// The context window assumed for a model whose provider and config do not say: small enough to be
/// safe for most models, and shown as assumed by `mmate models` and `mmate check`.
pub const ASSUMED_CONTEXT: u64 = 128_000;

/// The handle prefix of the models of a provider you define.
pub const PROVIDER: &str = "provider";

pub struct Resolved<'a> {
    pub handle: &'a str,
    pub provider_name: &'a str,
    pub provider: &'a Provider,
    pub model: &'a Model,
}

/// The credential name that stands for the Claude subscription `claude auth login` signed in.
pub const CLAUDE_CODE: &str = "claude-code";

/// First line of the system prompt Anthropic requires for a subscription token.
pub const CLAUDE_CODE_SYSTEM: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

/// The beta Claude Code sends with its subscription token.
pub const OAUTH_BETA: &str = "oauth-2025-04-20";

/// The credential name that stands for the ChatGPT sign-in of the Codex CLI (`codex login`).
pub const CODEX: &str = "codex";

/// The credential name that stands for the API key a Codex CLI signed in with (`codex login --with-api-key`).
pub const CODEX_API_KEY: &str = "codex-api-key";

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
    // WebAssembly has no home folder.
    #[cfg(not(any(unix, windows)))]
    return PathBuf::from("/");
}

/// Windows' per-user folder for program data that is not settings (`%LOCALAPPDATA%`).
#[cfg(windows)]
pub fn local_app_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

/// The folder of mmate's config: `~/.config/mmate` on every system. Not `%APPDATA%` on Windows: a Microsoft
/// Store program (Claude Desktop) sees its own copy of that folder, so its shim would read another config.
fn config_dir() -> PathBuf {
    // One segment at a time: a `/` inside a string stays a `/` in a Windows path.
    home().join(".config").join("mmate")
}

/// The folder of mmate's state, files no one is meant to edit: `~/.local/state/mmate` on every system, for
/// the same reason (`%LOCALAPPDATA%` is private to a Store program too).
fn state_root() -> PathBuf {
    home().join(".local").join("state").join("mmate")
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

/// Edit distance between two names, for "did you mean".
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (row[j + 1] + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(ca != *cb));
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// The text of a JSON file without the byte order mark that PowerShell 5 and some Windows editors write,
/// which the parsers refuse ("Unexpected token on line 1 column 1").
pub fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// The config text with the string at `path` set to `value` (`["defaultModel"]`,
/// `["harnesses", "claude", "models", "opus"]`), created with the objects above it when missing.
/// Comments and layout stay as they are.
pub fn set_string(text: &str, path: &[&str], value: &str) -> Result<String, String> {
    use jsonc_parser::cst::{CstInputValue, CstRootNode};
    let (last, parents) = path.split_last().ok_or("an empty path")?;
    let root =
        CstRootNode::parse(without_bom(text), &Default::default()).map_err(|e| e.to_string())?;
    let mut object = root.object_value_or_set();
    for key in parents {
        object = object.object_value_or_set(key);
    }
    let value = CstInputValue::String(value.to_string());
    match object.get(last) {
        Some(prop) => prop.set_value(value),
        None => {
            object.append(last, value);
        }
    }
    Ok(root.to_string())
}

/// What the dashboard writes for a provider: the three settings it asks for. Everything else the
/// provider has in the file (headers, models, `auth.env`) stays as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderEdit<'a> {
    pub api: &'a str,
    pub base_url: &'a str,
    /// The name of the stored key (`auth.credential`); `None` leaves the provider without one.
    pub credential: Option<&'a str>,
}

/// The config text with provider `name` added, or its `api`, `baseUrl` and `auth.credential` set when it
/// exists. Comments and layout stay as they are.
pub fn set_provider(text: &str, name: &str, edit: &ProviderEdit) -> Result<String, String> {
    use jsonc_parser::cst::{CstInputValue, CstRootNode};
    let root =
        CstRootNode::parse(without_bom(text), &Default::default()).map_err(|e| e.to_string())?;
    let providers = root.object_value_or_set().object_value_or_set("providers");
    let string = |v: &str| CstInputValue::String(v.to_string());
    let Some(existing) = providers.get(name) else {
        let mut fields = vec![
            ("api".to_string(), string(edit.api)),
            ("baseUrl".to_string(), string(edit.base_url)),
        ];
        if let Some(c) = edit.credential {
            fields.push((
                "auth".to_string(),
                CstInputValue::Object(vec![("credential".to_string(), string(c))]),
            ));
        }
        providers.append(name, CstInputValue::Object(fields));
        return Ok(root.to_string());
    };
    let provider = existing.object_value_or_set();
    for (key, value) in [("api", edit.api), ("baseUrl", edit.base_url)] {
        match provider.get(key) {
            Some(prop) => prop.set_value(string(value)),
            None => {
                provider.append(key, string(value));
            }
        }
    }
    set_auth_credential(&provider, edit.credential);
    Ok(root.to_string())
}

/// Sets `auth.credential` of a provider object, or takes it out (and the `auth` left empty with it).
fn set_auth_credential(provider: &jsonc_parser::cst::CstObject, credential: Option<&str>) {
    use jsonc_parser::cst::CstInputValue;
    match credential {
        Some(c) => {
            let auth = provider.object_value_or_set("auth");
            let value = CstInputValue::String(c.to_string());
            match auth.get("credential") {
                Some(prop) => prop.set_value(value),
                None => {
                    auth.append("credential", value);
                }
            }
        }
        None => {
            if let Some(auth) = provider.object_value("auth") {
                if let Some(prop) = auth.get("credential") {
                    prop.remove();
                }
                if auth.properties().is_empty()
                    && let Some(prop) = provider.get("auth")
                {
                    prop.remove();
                }
            }
        }
    }
}

/// The config text with only `auth.credential` of provider `name` set: its `api` and `baseUrl` are
/// not touched, not even to write them as they were read.
pub fn set_credential(text: &str, name: &str, credential: &str) -> Result<String, String> {
    use jsonc_parser::cst::CstRootNode;
    let root =
        CstRootNode::parse(without_bom(text), &Default::default()).map_err(|e| e.to_string())?;
    let provider = root
        .object_value()
        .and_then(|o| o.object_value("providers"))
        .and_then(|p| p.get(name))
        .and_then(|p| p.object_value())
        .ok_or_else(|| format!("the config has no provider \"{name}\""))?;
    set_auth_credential(&provider, Some(credential));
    Ok(root.to_string())
}

/// The config text without provider `name`. What still points at it (a model's `provider`) is for
/// `Config::parse` to refuse.
pub fn remove_provider(text: &str, name: &str) -> Result<String, String> {
    use jsonc_parser::cst::CstRootNode;
    let root =
        CstRootNode::parse(without_bom(text), &Default::default()).map_err(|e| e.to_string())?;
    let prop = root
        .object_value()
        .and_then(|o| o.object_value("providers"))
        .and_then(|p| p.get(name))
        .ok_or_else(|| format!("the config has no provider \"{name}\""))?;
    prop.remove();
    Ok(root.to_string())
}

/// The providers the config file itself defines, which are the ones the dashboard can change: the
/// loaded config also has the ones opencode and the Codex login bring.
pub fn own_provider_names(text: &str) -> std::collections::BTreeSet<String> {
    jsonc_parser::parse_to_serde_value::<Value>(without_bom(text), &Default::default())
        .ok()
        .and_then(|v| match v.get("providers") {
            Some(Value::Object(o)) => Some(o.keys().cloned().collect()),
            _ => None,
        })
        .unwrap_or_default()
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let value: Value =
            jsonc_parser::parse_to_serde_value(without_bom(text), &Default::default())
                .map_err(|e| e.to_string())?;
        let mut config: Config = serde_path_to_error::deserialize(value).map_err(|e| {
            match e.path().to_string().as_str() {
                "." => e.inner().to_string(),
                path => format!("{path}: {}", e.inner()),
            }
        })?;
        let host = &config.listen.host;
        if host.parse::<std::net::Ipv6Addr>().is_ok() {
            // `host:port` is how the router's address is written everywhere, which IPv6 breaks.
            return Err(format!(
                "listen.host: \"{host}\" is an IPv6 address, which mmate does not listen on; use \"127.0.0.1\""
            ));
        }
        if host != "localhost"
            && !host
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|a| a.is_loopback())
        {
            return Err(format!(
                "listen.host: \"{host}\" is not a loopback address; the router serves this machine only (use \"127.0.0.1\")"
            ));
        }
        let bare = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_');
        if let Some(name) = config.listen.allowed_hosts.iter().find(|name| {
            name.parse::<std::net::Ipv6Addr>().is_err()
                && (name.is_empty() || !name.bytes().all(bare))
        }) {
            return Err(format!(
                "listen.allowedHosts: \"{name}\" is not a bare host name; give the name alone, such as \"host.docker.internal\", with no scheme, port, path, wildcard or brackets"
            ));
        }
        config.harnesses.claude.anthropic = config
            .harnesses
            .claude
            .anthropic
            .trim_end_matches('/')
            .to_string();
        for (name, p) in config.providers.iter_mut() {
            p.base_url = p.base_url.trim_end_matches('/').to_string();
            for h in p.forward_headers.iter_mut() {
                *h = h.to_ascii_lowercase();
                if ["authorization", "x-api-key", "x-goog-api-key", "cookie"].contains(&h.as_str())
                {
                    return Err(format!(
                        "providers.{name}.forwardHeaders: cannot include \"{h}\", the client's credentials never go to a provider"
                    ));
                }
                if http::HeaderName::try_from(h.as_str()).is_err() {
                    return Err(format!(
                        "providers.{name}.forwardHeaders: \"{h}\" is not a header name"
                    ));
                }
            }
        }
        for (name, profile) in &config.profiles {
            let plain = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_');
            if name.is_empty() || !name.bytes().all(plain) {
                return Err(format!(
                    "profiles.{name}: a profile name is lowercase letters, digits, - and _"
                ));
            }
            // A key that no request could match would be an exception that never applies.
            if let Some(key) = profile.models.keys().find(|k| {
                !["haiku", "sonnet", "opus", "fable"].contains(&k.as_str())
                    && !k.starts_with("claude-")
            }) {
                return Err(format!(
                    "profiles.{name}.models.{key}: a key is haiku, sonnet, opus, fable or a Claude model id"
                ));
            }
        }
        config.add_provider_models()?;
        #[cfg(feature = "native")]
        crate::opencode::merge(&mut config);
        #[cfg(feature = "native")]
        crate::chatgpt::merge(&mut config);
        config.add_user_models()?;
        config.check()?;
        Ok(config)
    }

    /// The models of the providers you define: what the last discovery found (`mmate refresh`),
    /// then what each provider's `models` sets.
    fn add_provider_models(&mut self) -> Result<(), String> {
        // One read for every provider.
        #[cfg(feature = "native")]
        let cache = crate::discover::read_cache();
        for (name, p) in &self.providers {
            #[cfg(feature = "native")]
            let mut found = if p.discover {
                crate::discover::cached(&cache, name, p)
            } else {
                BTreeMap::new()
            };
            // Without a disk to read, there is no earlier discovery (WebAssembly).
            #[cfg(not(feature = "native"))]
            let mut found: BTreeMap<String, Model> = BTreeMap::new();
            for (id, input) in &p.models {
                if input.provider.is_some() || input.id.is_some() {
                    return Err(format!(
                        "providers.{name}.models.{id}: \"provider\" and \"id\" are the provider's and the key"
                    ));
                }
                let entry = found
                    .entry(id.clone())
                    .or_insert_with(|| Model::from_input(name, id, &ModelInput::default()));
                entry.apply(input);
            }
            for (id, mut model) in found {
                model.provider = name.clone();
                model.id = id.clone();
                self.models.insert(format!("{PROVIDER}/{name}/{id}"), model);
            }
        }
        Ok(())
    }

    /// Your `models`: a key that is a model's handle changes it, any other key is a model of yours.
    fn add_user_models(&mut self) -> Result<(), String> {
        let mut own = std::mem::take(&mut self.user_models);
        // First your changes to listed models, so that every model of yours starts from them.
        own.retain(|handle, input| match self.models.get_mut(handle) {
            // A `provider` and an `id` other than the model's replace it instead.
            Some(m)
                if input
                    .provider
                    .as_ref()
                    .zip(input.id.as_ref())
                    .is_none_or(|named| named == (&m.provider, &m.id)) =>
            {
                m.apply(input);
                false
            }
            _ => true,
        });
        // Added at the end, so that none of yours starts from another, whatever their names sort as.
        let mut new = BTreeMap::new();
        for (handle, input) in own {
            let (Some(provider), Some(id)) = (&input.provider, &input.id) else {
                return Err(format!(
                    "models.{handle}: no model has this handle, so it needs a \"provider\" and an \"id\" ({})",
                    self.no_model(&handle)
                ));
            };
            // The same model of the same provider that discovery or opencode already lists keeps what
            // they found (its context window, output size, reasoning levels) and your changes under
            // its name; what this entry sets goes over them.
            let mut model = self
                .models
                .values()
                .find(|m| &m.provider == provider && is_same_model(&m.id, id))
                .cloned()
                .unwrap_or_else(|| Model::from_input(provider, id, &ModelInput::default()));
            // A change to the listed model may name this one as its `fallback`.
            model.fallback.retain(|f| *f != handle);
            model.apply(&input);
            new.insert(handle, model);
        }
        self.models.extend(new);
        Ok(())
    }

    pub fn load(path: &std::path::Path) -> Result<Config, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "no config at {}: run 'mmate setup'",
                    path.display()
                ));
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Every setting that names a model, with its key path.
    fn references(&mut self) -> Vec<(String, &mut String)> {
        let mut out: Vec<(String, &mut String)> = vec![];
        out.extend(
            self.default_model
                .as_mut()
                .map(|m| ("defaultModel".into(), m)),
        );
        for (handle, m) in self.models.iter_mut() {
            for (i, f) in m.fallback.iter_mut().enumerate() {
                out.push((format!("models.{handle}.fallback[{i}]"), f));
            }
            if let Some(im) = m.image_model.as_mut() {
                out.push((format!("models.{handle}.imageModel"), im));
            }
        }
        let t = &mut self.harnesses;
        out.extend(
            t.claude
                .model
                .as_mut()
                .map(|m| ("harnesses.claude.model".into(), m)),
        );
        for (k, v) in t.claude.models.iter_mut() {
            out.push((format!("harnesses.claude.models.{k}"), v));
        }
        if let Some(c) = t.claude.auto_mode.as_mut() {
            out.push(("harnesses.claude.autoMode".into(), &mut c.model));
        }
        if let Some(s) = t.claude.stuck.as_mut()
            && !s.model.starts_with("claude-")
        {
            out.push(("harnesses.claude.stuck.model".into(), &mut s.model));
        }
        if let Some(c) = t.claude.claim_check.as_mut() {
            out.push(("harnesses.claude.claimCheck".into(), &mut c.model));
        }
        out.extend(
            t.claude
                .on_usage_limit
                .as_mut()
                .map(|m| ("harnesses.claude.onUsageLimit".into(), m)),
        );
        out.extend(
            t.codex
                .model
                .as_mut()
                .map(|m| ("harnesses.codex.model".into(), m)),
        );
        for (k, v) in t.codex.models.iter_mut() {
            out.push((format!("harnesses.codex.models.{k}"), v));
        }
        out.extend(
            t.copilot
                .model
                .as_mut()
                .map(|m| ("harnesses.copilot.model".into(), m)),
        );
        out.extend(
            t.agy
                .model
                .as_mut()
                .map(|m| ("harnesses.agy.model".into(), m)),
        );
        for (k, v) in t.agy.models.iter_mut() {
            out.push((format!("harnesses.agy.models.{k}"), v));
        }
        for (role, h) in t.vscode.roles.each_mut() {
            if let Some(h) = h {
                out.push((format!("harnesses.vscode.roles.{role}"), h));
            }
        }
        for (name, profile) in self.profiles.iter_mut() {
            out.push((format!("profiles.{name}.model"), &mut profile.model));
            for (k, v) in profile.models.iter_mut() {
                out.push((format!("profiles.{name}.models.{k}"), v));
            }
        }
        out
    }

    /// One pass over the loaded config: every model a setting names exists (short names become
    /// the model they stand for), and every model's own settings make sense.
    fn check(&mut self) -> Result<(), String> {
        let known: BTreeSet<String> = self.models.keys().cloned().collect();
        let mut missing = None;
        for (path, name) in self.references() {
            if missing.is_none() && !known.contains(name.as_str()) {
                missing = Some((path, name.clone()));
            }
        }
        if let Some((path, name)) = missing {
            return Err(format!("{path}: {}", self.no_model(&name)));
        }
        // Only the router routes Claude Code; the WebAssembly build has no `harness`.
        #[cfg(feature = "native")]
        {
            if let Some(s) = &self.harnesses.claude.stuck
                && s.model.starts_with("claude-")
                && self.resolve(&s.model).is_none()
                && let Some(to) = crate::harness::claude::route::users_model(self, &s.model, None)
            {
                return Err(format!(
                    "harnesses.claude.stuck.model: harnesses.claude.models sends \"{}\" to {to}: name {to}, or a Claude model it does not map",
                    s.model
                ));
            }
        }
        for (handle, m) in &self.models {
            let key = format!("models.{handle}");
            if !self.providers.contains_key(&m.provider) {
                return Err(format!(
                    "{key}.provider: no provider \"{}\" in \"providers\"",
                    m.provider
                ));
            }
            if m.fallback.contains(handle) {
                return Err(format!(
                    "{key}.fallback: a model cannot fall back to itself"
                ));
            }
            if m.timeout_seconds == Some(0) {
                return Err(format!("{key}.timeoutSeconds: must be above 0"));
            }
            if let Some(target) = &m.image_model
                && !self.models[target].vision
            {
                return Err(format!(
                    "{key}.imageModel: {target} has \"vision\": false, so it cannot take images"
                ));
            }
            if let Some(r) = &m.reasoning {
                if let Some(e) = &r.effort {
                    if e == "off" {
                        if r.off.is_none() {
                            return Err(format!(
                                "{key}.reasoning.effort: \"off\" needs \"off\" to say what switches thinking off"
                            ));
                        }
                    } else if !r.levels.is_empty()
                        && !r.levels.contains(e)
                        && !CLAUDE_LEVELS.contains(&e.as_str())
                    {
                        return Err(format!(
                            "{key}.reasoning.effort: \"{e}\" is neither \"off\", one of its \"levels\" nor a Claude Code level"
                        ));
                    }
                }
                for v in r.map.values() {
                    if !r.levels.is_empty() && !r.levels.contains(v) {
                        return Err(format!(
                            "{key}.reasoning.map: \"{v}\" is not one of its \"levels\""
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// What to say about a name that is no model: the nearest one, when there is one close enough.
    pub fn no_model(&self, name: &str) -> String {
        let candidates = self.models.keys().map(|h| (h.as_str(), h.as_str()));
        let ends = format!("/{name}");
        let near = candidates
            .map(|(text, handle)| {
                let d = if text.ends_with(&ends) {
                    0
                } else {
                    distance(name, text)
                };
                (d, handle)
            })
            .filter(|(d, _)| *d <= (name.chars().count() / 3).max(2))
            .min();
        match near {
            Some((_, handle)) => {
                format!("no model \"{name}\"; did you mean {handle}? (mmate models)")
            }
            None if name.starts_with("provider/") => format!(
                "no model \"{name}\"; see 'mmate models', and run 'mmate refresh' if its provider's model list is new"
            ),
            None => format!("no model \"{name}\"; see 'mmate models'"),
        }
    }

    pub fn audit_path(&self) -> Option<PathBuf> {
        match self.audit_log.as_deref() {
            Some("") => None,
            Some(p) => Some(PathBuf::from(p)),
            None => Some(default_audit_path()),
        }
    }

    /// The handle of the model a name is, when there is one.
    pub fn canonical(&self, name: &str) -> Option<&str> {
        self.models.get_key_value(name).map(|(k, _)| k.as_str())
    }

    /// A model of yours (a provider you define, or an entry of `models`), not one of a source's.
    pub fn is_own(handle: &str) -> bool {
        !handle.starts_with("opencode/") && !handle.starts_with("codex/")
    }

    /// The model a harness starts on when it is given none: the harness's own `model`, else `defaultModel`,
    /// else the first of your models (a large one before a small one), else the first of any source's.
    pub fn default_for<'a>(&'a self, harness: Option<&'a String>) -> Option<&'a str> {
        if let Some(m) = harness.or(self.default_model.as_ref()) {
            return Some(m);
        }
        let own = |h: &&String| Config::is_own(h);
        let large = |h: &&String| !crate::vscode_plan::is_small(&self.models[*h].id);
        let keys = || self.models.keys();
        keys()
            .filter(own)
            .find(large)
            .or_else(|| keys().find(own))
            .or_else(|| keys().find(large))
            .or_else(|| keys().next())
            .map(String::as_str)
    }

    pub fn handle(&self, handle: &str) -> Option<Resolved<'_>> {
        let (key, model) = self.models.get_key_value(self.canonical(handle)?)?;
        let (provider_name, provider) = self.providers.get_key_value(&model.provider)?;
        Some(Resolved {
            handle: key,
            provider_name,
            provider,
            model,
        })
    }

    /// A request's model: a model or short name, or the one model whose upstream id it is.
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

/// Whether `listed` is the model `asked` names: the same id, or the dated snapshot of an alias (`claude-haiku-4-5` is
/// `claude-haiku-4-5-20251001`).
fn is_same_model(listed: &str, asked: &str) -> bool {
    listed == asked
        || listed.strip_prefix(asked).is_some_and(|rest| {
            rest.strip_prefix('-')
                .is_some_and(|d| d.len() == 8 && d.bytes().all(|b| b.is_ascii_digit()))
        })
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
    #[cfg(windows)]
    #[test]
    fn the_default_folders_use_one_kind_of_separator() {
        for dir in [config_dir(), state_root()] {
            assert!(!dir.to_string_lossy().contains('/'), "{}", dir.display());
        }
    }

    use super::*;

    const BASE: &str = r#"{ // jsonc on purpose
        "sources": { "codex": false },
        "providers": { "p": { "api": "chat", "baseUrl": "http://x/v1/" } },
        "models": { "m": { "provider": "p", "id": "vendor/m", "reasoning": { "levels": ["low", "high", "medium", "max"], "map": { "xhigh": "max" } } } }
    }"#;

    fn with(extra: &str) -> Result<Config, String> {
        Config::parse(&BASE.replace("\"sources\"", &format!("{extra}, \"sources\"")))
    }

    #[test]
    fn parses_jsonc_and_defaults() {
        let c = Config::parse(BASE).unwrap();
        assert_eq!(c.providers["p"].base_url, "http://x/v1");
        assert_eq!(c.providers["p"].drop, ["safeguards", "metadata"]);
        assert_eq!(c.listen.port, 8789);
        assert_eq!(c.harnesses.claude.native.sonnet, "claude-sonnet-5-6");
        assert!(c.models["m"].vision);
    }

    #[test]
    fn image_model_must_exist_and_see() {
        let with = |m: &str| {
            Config::parse(&format!(
                r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "http://x" }} }}, "models": {{ "a": {{ "provider": "p", "id": "a", "vision": false, "imageModel": "b" }}{m} }} }}"#
            ))
        };
        assert!(with("").is_err());
        assert!(with(r#", "b": { "provider": "p", "id": "b", "vision": false }"#).is_err());
        assert!(with(r#", "b": { "provider": "p", "id": "b" }"#).is_ok());
    }

    #[test]
    fn levels_are_spread_by_position_and_overridable() {
        let r = Config::parse(BASE).unwrap().models["m"]
            .reasoning
            .clone()
            .unwrap();
        let got: Vec<String> = CLAUDE_LEVELS.iter().map(|l| r.level_for(l)).collect();
        // A level that names one of the model's goes as it is; xhigh is overridden, max lands on max.
        assert_eq!(got, ["low", "medium", "high", "max", "max"]);
        assert_eq!(r.level_for("unheard-of"), "unheard-of");
    }

    #[test]
    fn a_level_of_the_models_own_goes_as_it_is() {
        // What VS Code's effort menu picks is already one of the model's levels.
        let r = Config::parse(BASE).unwrap().models["m"]
            .reasoning
            .clone()
            .unwrap();
        assert_eq!(r.level_for("medium"), "medium");
    }

    #[test]
    fn a_pinned_effort_is_shown_as_what_the_provider_gets() {
        let r = |effort: &str, levels: &str, off: &str| -> Reasoning {
            serde_json::from_str(&format!(
                r#"{{ "effort": "{effort}", "levels": {levels}, "off": {off} }}"#
            ))
            .unwrap()
        };
        // `off` shows what switches thinking off, `max` the level of the model's own it is spread to.
        assert_eq!(r("off", "[]", r#""none""#).sent_for("high"), "none");
        assert_eq!(
            r("off", "[]", r#"{"param":"thinking","value":{}}"#).sent_for("high"),
            "off"
        );
        assert_eq!(
            r("max", r#"["low","high"]"#, "null").sent_for("low"),
            "high"
        );
        assert_eq!(Reasoning::default().sent_for("high"), "high");
    }

    #[test]
    fn a_pinned_model_has_no_effort_menu_and_a_zero_timeout_is_refused() {
        let with = |model: &str| {
            Config::parse(&format!(
                r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "http://x" }} }}, "models": {{ "m": {{ "provider": "p", "id": "m", {model} }} }} }}"#
            ))
        };
        let menu = |model: &str| {
            crate::vscode_plan::describe("m", &with(model).unwrap().models["m"])["reasoning"]
                .clone()
        };
        assert!(menu(r#""reasoning": { "levels": ["low", "high"] }"#).is_object());
        assert!(menu(r#""reasoning": { "levels": ["low", "high"], "effort": "low" }"#).is_null());
        assert!(
            with(r#""timeoutSeconds": 0"#)
                .unwrap_err()
                .contains("above 0")
        );
        assert!(with(r#""timeoutSeconds": 5"#).is_ok());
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
    fn models_and_ids_resolve() {
        let c = Config::parse(BASE).unwrap();
        // The model, its short name, and the upstream id.
        for name in ["m", "m", "vendor/m"] {
            assert_eq!(c.resolve(name).unwrap().handle, "m", "{name}");
        }
        assert!(c.resolve("other").is_none());
        assert_eq!(c.canonical("m"), Some("m"));
        assert_eq!(c.canonical("m"), Some("m"));
        assert_eq!(c.canonical("nope"), None);
    }

    #[test]
    fn settings_may_name_a_model_by_its_short_name_and_are_read_as_the_model() {
        let c = Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x" } },
                 "models": { "a": { "provider": "p", "id": "a", "fallback": ["b"] }, "b": { "provider": "p", "id": "b", "vision": true } },
                 "defaultModel": "b",
                 "harnesses": { "claude": { "model": "a", "models": { "haiku": "a", "claude-x": "b" }, "autoMode": "b" },
                            "codex": { "model": "a" }, "copilot": { "model": "b" },
                            "vscode": { "roles": { "chat": "a", "nextEdit": "b" } } } }"#,
        )
        .unwrap();
        assert_eq!(c.models["a"].fallback, ["b"]);
        assert_eq!(c.default_model.as_deref(), Some("b"));
        let claude = &c.harnesses.claude;
        assert_eq!(claude.model.as_deref(), Some("a"));
        assert_eq!(claude.delegate("haiku").map(String::as_str), Some("a"));
        assert_eq!(claude.models["claude-x"], "b");
        assert_eq!(claude.auto_mode.as_ref().unwrap().model, "b");
        assert_eq!(c.harnesses.codex.model.as_deref(), Some("a"));
        assert_eq!(c.harnesses.copilot.model.as_deref(), Some("b"));
        assert_eq!(c.harnesses.vscode.roles.chat.as_deref(), Some("a"));
        assert_eq!(c.harnesses.vscode.roles.next_edit.as_deref(), Some("b"));
    }

    const P: &str = r#""providers": { "p": { "api": "chat", "baseUrl": "http://x", "discover": false,
        "models": { "vendor/m": { "context": 5, "vision": false }, "n": { "name": "N" } } } }"#;

    fn layered(models: &str) -> Result<Config, String> {
        Config::parse(&format!(
            r#"{{ "sources": {{ "codex": false }}, {P}, "models": {{ {models} }} }}"#
        ))
    }

    #[test]
    fn a_provider_defines_models_under_its_own_handles() {
        let c = layered("").unwrap();
        let m = &c.models["provider/p/vendor/m"];
        assert_eq!((m.provider.as_str(), m.id.as_str()), ("p", "vendor/m"));
        assert_eq!((m.context, m.vision), (Some(5), false));
        assert_eq!(c.models["provider/p/n"].name.as_deref(), Some("N"));
        assert_eq!(c.models.len(), 2);
    }

    #[test]
    fn a_key_that_is_a_handle_changes_that_model_and_any_other_key_is_yours() {
        let c = layered(
            r#""provider/p/vendor/m": { "context": 9, "fallback": ["mine"] },
               "mine": { "provider": "p", "id": "other" },
               "a/b c": { "provider": "p", "id": "x", "vision": false }"#,
        )
        .unwrap();
        let m = &c.models["provider/p/vendor/m"];
        assert_eq!((m.context, m.vision), (Some(9), false));
        assert_eq!(m.fallback, ["mine"]);
        assert_eq!(c.models["mine"].id, "other");
        assert!(!c.models["a/b c"].vision);
    }

    #[test]
    fn a_key_with_a_provider_and_an_id_replaces_the_model_it_clashes_with() {
        let c =
            layered(r#""provider/p/vendor/m": { "provider": "p", "id": "elsewhere" }"#).unwrap();
        let m = &c.models["provider/p/vendor/m"];
        assert_eq!((m.id.as_str(), m.context), ("elsewhere", None));
    }

    #[test]
    fn a_key_that_names_no_model_needs_a_provider_and_an_id() {
        let e = layered(r#""provider/p/typo": { "context": 1 }"#).unwrap_err();
        assert!(e.starts_with("models.provider/p/typo:"), "{e}");
        assert!(e.contains("\"provider\" and an \"id\""), "{e}");
    }

    #[test]
    fn a_providers_models_are_keyed_by_id_so_they_name_no_provider() {
        let e = Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x",
               "models": { "m": { "provider": "p" } } } } }"#,
        )
        .unwrap_err();
        assert!(e.starts_with("providers.p.models.m:"), "{e}");
    }

    #[test]
    fn a_missing_model_names_the_setting_and_the_nearest_model() {
        let e =
            with(r#""harnesses": { "vscode": { "roles": { "nextEdit": "gone" } } }"#).unwrap_err();
        assert_eq!(
            e,
            "harnesses.vscode.roles.nextEdit: no model \"gone\"; see 'mmate models'"
        );
        let e = with(r#""harnesses": { "claude": { "models": { "haiku": "n" } } }"#).unwrap_err();
        assert_eq!(
            e,
            "harnesses.claude.models.haiku: no model \"n\"; did you mean m? (mmate models)"
        );
        for (setting, path) in [
            (r#""defaultModel": "zz""#, "defaultModel"),
            (
                r#""harnesses": { "claude": { "model": "zz" } }"#,
                "harnesses.claude.model",
            ),
            (
                r#""harnesses": { "claude": { "autoMode": "zz" } }"#,
                "harnesses.claude.autoMode",
            ),
            (
                r#""harnesses": { "codex": { "model": "zz" } }"#,
                "harnesses.codex.model",
            ),
            (
                r#""harnesses": { "copilot": { "model": "zz" } }"#,
                "harnesses.copilot.model",
            ),
            (
                r#""harnesses": { "agy": { "models": { "gemini-x": "zz" } } }"#,
                "harnesses.agy.models.gemini-x",
            ),
        ] {
            assert!(with(setting).unwrap_err().starts_with(path), "{setting}");
        }
    }

    #[test]
    fn did_you_mean_finds_typos_and_upstream_names() {
        let c = Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x" } },
                 "models": { "big": { "provider": "p", "id": "z-ai/glm-5" }, "fast": { "provider": "p", "id": "f" } } }"#,
        )
        .unwrap();
        assert!(c.no_model("bgi").contains("did you mean big?"));
        assert!(c.no_model("fsat").contains("did you mean fast?"));
        assert!(!c.no_model("something-else").contains("did you mean"));
    }

    #[test]
    fn unknown_keys_are_refused_everywhere_with_their_path() {
        for (extra, path) in [
            (
                r#""harnesses": { "vscode": { "roles": { "ask": "m" } } }"#,
                "harnesses.vscode.roles",
            ),
            (
                r#""harnesses": { "vscode": { "completion": "m" } }"#,
                "harnesses.vscode",
            ),
            (
                r#""harnesses": { "codex": { "login": false } }"#,
                "harnesses.codex",
            ),
            (
                r#""harnesses": { "copilot": { "modelId": "x" } }"#,
                "harnesses.copilot",
            ),
            (
                r#""harnesses": { "claude": { "picker": {} } }"#,
                "harnesses.claude",
            ),
            (r#""tools": {}"#, "tools"),
        ] {
            let e = with(extra).unwrap_err();
            assert!(
                e.starts_with(path) && e.contains("unknown field"),
                "{extra}: {e}"
            );
        }
    }

    #[test]
    fn the_router_listens_on_loopback_only() {
        for host in ["127.0.0.1", "localhost", "127.0.0.2"] {
            assert!(
                with(&format!(r#""listen": {{ "host": "{host}" }}"#)).is_ok(),
                "{host}"
            );
        }
        for host in ["::1", "0.0.0.0", "::", "192.168.1.2", "example.com"] {
            let e = with(&format!(r#""listen": {{ "host": "{host}" }}"#)).unwrap_err();
            assert!(e.starts_with("listen.host:"), "{host}: {e}");
        }
    }

    #[test]
    fn allowed_hosts_are_bare_names() {
        let hosts = |list: &str| with(&format!(r#""listen": {{ "allowedHosts": {list} }}"#));
        assert!(hosts(r#"["host.docker.internal", "My_Box", "192.168.1.2", "fd00::1"]"#).is_ok());
        for name in [
            "",
            "http://box",
            "box:8789",
            "box/v1",
            "*.internal",
            "*",
            " box",
            "[::1]",
        ] {
            let e = hosts(&format!(r#"["ok", "{name}"]"#)).unwrap_err();
            assert!(
                e.starts_with(&format!("listen.allowedHosts: \"{name}\"")),
                "{name}: {e}"
            );
        }
    }

    #[test]
    fn a_missing_file_says_to_run_setup() {
        let path = std::env::temp_dir().join("mmate-no-such-config.jsonc");
        let e = Config::load(&path).unwrap_err();
        assert_eq!(
            e,
            format!("no config at {}: run 'mmate setup'", path.display())
        );
    }

    #[test]
    fn the_default_model_is_yours_and_large_first() {
        let c = Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x" } },
                 "models": { "a-mini": { "provider": "p", "id": "gpt-5-mini" }, "b": { "provider": "p", "id": "glm-5" } } }"#,
        )
        .unwrap();
        assert_eq!(c.default_for(None), Some("b"));
        let harness = "a-mini".to_string();
        assert_eq!(c.default_for(Some(&harness)), Some("a-mini"));
        // A source's model sorts before yours, and is still not chosen while you have your own.
        let mut c = c;
        let mut other = c.models["b"].clone();
        other.id = "gpt-5.6".into();
        c.models.insert("codex/gpt-5.6".into(), other);
        assert_eq!(c.default_for(None), Some("b"));
        c.default_model = Some("codex/gpt-5.6".into());
        assert_eq!(c.default_for(None), Some("codex/gpt-5.6"));
    }

    #[test]
    fn mistakes_are_named() {
        let bad = |t: &str| Config::parse(t).unwrap_err();
        assert!(
            bad(r#"{ "models": { "m": { "provider": "nope", "id": "x" } } }"#)
                .starts_with("models.m.provider: no provider \"nope\"")
        );
        assert!(
            bad(r#"{ "providers": { "p": { "api": "chat", "baseUrl": "x", "oops": 1 } } }"#)
                .contains("oops")
        );
        assert!(
            bad(r#"{ "providers": { "p": { "api": "chat", "baseUrl": "x", "forwardHeaders": ["Authorization"] } } }"#)
                .starts_with("providers.p.forwardHeaders")
        );
        assert!(
            bad(r#"{ "providers": { "p": { "api": "openai", "baseUrl": "x" } } }"#)
                .starts_with("providers.p.api")
        );
    }

    #[test]
    fn expands_env() {
        let env = |n: &str| (n == "USER").then(|| "me".to_string());
        assert_eq!(expand_env("u-${USER}-${NOPE}!", &env), "u-me-!");
    }

    #[test]
    fn a_string_is_set_in_place_with_the_comments_kept_and_the_objects_made() {
        let text =
            "{\n  // my models\n  \"defaultModel\": \"a\", // for now\n  \"harnesses\": {}\n}";
        let new = set_string(text, &["defaultModel"], "b").unwrap();
        assert!(
            new.contains("// my models") && new.contains("// for now"),
            "{new}"
        );
        let new = set_string(&new, &["harnesses", "claude", "models", "opus"], "m").unwrap();
        let v: Value = jsonc_parser::parse_to_serde_value(&new, &Default::default()).unwrap();
        assert_eq!(v["defaultModel"], "b");
        assert_eq!(v["harnesses"]["claude"]["models"]["opus"], "m");
        assert_eq!(
            set_string("{}", &["defaultModel"], "x")
                .unwrap()
                .replace([' ', '\n'], ""),
            "{\"defaultModel\":\"x\"}"
        );
    }

    #[test]
    fn a_provider_is_added_edited_and_removed_in_place_with_everything_else_kept() {
        let text = r#"{
  // mine
  "providers": {
    // the gateway
    "gw": { "api": "messages", "baseUrl": "http://gw", "auth": { "env": "GW_KEY" }, "headers": { "x-user": "me" } }
  }
}"#;
        let edit = ProviderEdit {
            api: "chat",
            base_url: "https://openrouter.ai/api/v1",
            credential: Some("openrouter"),
        };
        let added = set_provider(text, "openrouter", &edit).unwrap();
        let v: Value = jsonc_parser::parse_to_serde_value(&added, &Default::default()).unwrap();
        assert_eq!(v["providers"]["openrouter"]["api"], "chat");
        assert_eq!(
            v["providers"]["openrouter"]["auth"]["credential"],
            "openrouter"
        );
        assert!(
            added.contains("// mine") && added.contains("// the gateway"),
            "{added}"
        );
        assert_eq!(v["providers"]["gw"]["headers"]["x-user"], "me");

        // An edit changes the three settings and leaves `auth.env` and the headers alone.
        let edited = set_provider(
            &added,
            "gw",
            &ProviderEdit {
                api: "chat",
                base_url: "http://gw2",
                credential: Some("gw"),
            },
        )
        .unwrap();
        let v: Value = jsonc_parser::parse_to_serde_value(&edited, &Default::default()).unwrap();
        let gw = &v["providers"]["gw"];
        assert_eq!(
            (&gw["api"], &gw["baseUrl"]),
            (&"chat".into(), &"http://gw2".into())
        );
        assert_eq!(
            gw["auth"],
            serde_json::json!({ "env": "GW_KEY", "credential": "gw" })
        );
        assert_eq!(gw["headers"]["x-user"], "me");

        // No credential takes the name out, and the `auth` that is left empty with it.
        let none = ProviderEdit {
            credential: None,
            ..edit
        };
        let cleared = set_provider(&added, "openrouter", &none).unwrap();
        let v: Value = jsonc_parser::parse_to_serde_value(&cleared, &Default::default()).unwrap();
        assert!(
            v["providers"]["openrouter"].get("auth").is_none(),
            "{cleared}"
        );
        let kept = set_provider(&edited, "gw", &none).unwrap();
        let v: Value = jsonc_parser::parse_to_serde_value(&kept, &Default::default()).unwrap();
        assert_eq!(
            v["providers"]["gw"]["auth"],
            serde_json::json!({ "env": "GW_KEY" })
        );

        // Only the credential is set: a base URL written with a slash stays as it is.
        let slash = r#"{ "providers": { "p": { "api": "chat", "baseUrl": "http://x/v1/" } } }"#;
        let named = set_credential(slash, "p", "p").unwrap();
        assert!(named.contains(r#""http://x/v1/""#), "{named}");
        assert_eq!(
            jsonc_parser::parse_to_serde_value::<Value>(&named, &Default::default()).unwrap()["providers"]
                ["p"]["auth"]["credential"],
            "p"
        );
        assert!(set_credential(slash, "nope", "p").is_err());

        let removed = remove_provider(&added, "gw").unwrap();
        let v: Value = jsonc_parser::parse_to_serde_value(&removed, &Default::default()).unwrap();
        assert!(v["providers"].get("gw").is_none() && v["providers"].get("openrouter").is_some());
        assert!(removed.contains("// mine"), "{removed}");
        assert!(
            remove_provider(&removed, "gw")
                .unwrap_err()
                .contains("no provider")
        );

        // From nothing: the file gets its `providers`.
        let first = set_provider("{}", "ollama", &none).unwrap();
        assert_eq!(
            own_provider_names(&first).into_iter().collect::<Vec<_>>(),
            ["ollama"]
        );
        assert!(own_provider_names("not json").is_empty());
    }

    #[test]
    fn an_endpoint_goes_before_the_query_of_the_base_url() {
        let url = |base: &str, path: &str| {
            let p: Provider =
                serde_json::from_value(serde_json::json!({ "api": "chat", "baseUrl": base }))
                    .unwrap();
            p.url(path)
        };
        assert_eq!(
            url("http://x/v1", "/chat/completions"),
            "http://x/v1/chat/completions"
        );
        assert_eq!(
            url(
                "http://x/openai?api-version=2025-01-01",
                "/chat/completions"
            ),
            "http://x/openai/chat/completions?api-version=2025-01-01"
        );
        assert_eq!(url("http://x/v1/?a=1", "/models"), "http://x/v1/models?a=1");
        assert_eq!(
            url("http://x/v1?a=1", "/models?limit=5"),
            "http://x/v1/models?a=1&limit=5"
        );
        assert_eq!(
            url("http://x", "/models?limit=5"),
            "http://x/models?limit=5"
        );
    }

    #[test]
    fn a_config_saved_by_notepad_loads() {
        // A byte order mark and CRLF line ends are what Windows editors write.
        let text = format!("\u{feff}{}", BASE.replace('\n', "\r\n"));
        assert!(
            Config::parse(&text).is_ok(),
            "{:?}",
            Config::parse(&text).err()
        );
        let set = set_string(&text, &["defaultModel"], "m").unwrap();
        assert!(Config::parse(&set).is_ok(), "{set}");
        assert!(set.contains("\r\n"), "the line ends stay as they were");
    }

    #[test]
    fn a_model_of_yours_keeps_what_is_known_of_the_same_model_of_its_provider() {
        let c = Config::parse(
            r#"{ "sources": { "codex": false, "opencode": false },
                "providers": { "p": { "api": "messages", "baseUrl": "http://x",
                    "models": { "claude-x": { "context": 500000, "maxOutput": 32000 } } } },
                "models": {
                    "mine": { "provider": "p", "id": "claude-x" },
                    "mine-small": { "provider": "p", "id": "claude-x", "context": 100000 },
                    "other": { "provider": "p", "id": "claude-y" } } }"#,
        )
        .unwrap();
        assert_eq!(c.models["mine"].context, Some(500000));
        assert_eq!(c.models["mine"].max_output, Some(32000));
        assert_eq!(c.models["mine-small"].context, Some(100000), "yours wins");
        assert_eq!(c.models["mine-small"].max_output, Some(32000));
        assert_eq!(
            c.models["other"].context, None,
            "nothing known, so it is assumed"
        );
    }

    #[test]
    fn yours_take_your_changes_to_the_listed_model_and_nothing_from_each_other() {
        let c = Config::parse(
            r#"{ "sources": { "codex": false, "opencode": false },
                "providers": { "p": { "api": "messages", "baseUrl": "http://x", "models": { "claude-x": {}, "claude-z": {} } } },
                "models": {
                    "a-set": { "provider": "p", "id": "claude-x", "body": { "temperature": 0.2 }, "fallback": ["zzz"] },
                    "aaa": { "provider": "p", "id": "claude-x" },
                    "mine": { "provider": "p", "id": "claude-z" },
                    "provider/p/claude-x": { "vision": false, "imageModel": "big", "fallback": ["aaa"] },
                    "provider/p/claude-z": { "provider": "p", "id": "claude-z", "context": 9 },
                    "zzz": { "provider": "p", "id": "claude-x" },
                    "big": { "provider": "p", "id": "claude-y" } } }"#,
        )
        .unwrap();
        for name in ["aaa", "zzz"] {
            let m = &c.models[name];
            assert_eq!(
                (m.vision, m.image_model.as_deref()),
                (false, Some("big")),
                "{name}"
            );
            assert_eq!(m.body, None, "{name}");
        }
        assert!(c.models["aaa"].fallback.is_empty(), "not itself");
        assert_eq!(c.models["zzz"].fallback, ["aaa"]);
        assert_eq!(c.models["mine"].context, Some(9));
    }
}
