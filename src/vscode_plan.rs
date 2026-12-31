//! What mmate recommends for VS Code, from the config alone: the model of each job, the settings that follow from it
//! and how a model is described to the extension. No files and no processes, so the library builds it for
//! WebAssembly too (ADR 0020); `harness::vscode` applies it to a machine.

use crate::config::{Config, Model};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VscodeSettings {
    /// Which model fills each job in VS Code. A role left out gets mmate's choice: the default model
    /// for `chat` and `implement`, a small fast model (a haiku, mini or flash) for the others.
    #[serde(default)]
    pub roles: Roles,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Roles {
    /// The chat's default model, and the Ask agent's.
    pub chat: Option<String>,
    /// Implementation after planning.
    pub implement: Option<String>,
    /// The Explore agent and subagent.
    pub explore: Option<String>,
    /// The search subagent.
    pub search: Option<String>,
    /// The execution subagent.
    pub execution: Option<String>,
    /// Copilot Chat's utility features: commit messages, tool arguments, background classifiers.
    pub utility: Option<String>,
    /// Inline code completions (ghost text).
    pub completions: Option<String>,
    /// Next edit suggestions.
    pub next_edit: Option<String>,
}

impl Roles {
    /// Each role by its name in the config, and the model set for it.
    pub fn each_mut(&mut self) -> [(&'static str, &mut Option<String>); 8] {
        [
            ("chat", &mut self.chat),
            ("implement", &mut self.implement),
            ("explore", &mut self.explore),
            ("search", &mut self.search),
            ("execution", &mut self.execution),
            ("utility", &mut self.utility),
            ("completions", &mut self.completions),
            ("nextEdit", &mut self.next_edit),
        ]
    }

    fn get(&self, role: &str) -> Option<&String> {
        match role {
            "chat" => self.chat.as_ref(),
            "implement" => self.implement.as_ref(),
            "explore" => self.explore.as_ref(),
            "search" => self.search.as_ref(),
            "execution" => self.execution.as_ref(),
            "utility" => self.utility.as_ref(),
            "completions" => self.completions.as_ref(),
            "nextEdit" => self.next_edit.as_ref(),
            _ => None,
        }
    }
}

/// The roles the extension can assign, and whether a small fast model or a large one suits them.
const ROLES: [(&str, bool); 8] = [
    ("chat", false),
    ("implement", false),
    ("explore", true),
    ("search", true),
    ("execution", true),
    ("utility", true),
    ("completions", true),
    ("nextEdit", true),
];

/// The known model family a model answers as, which Copilot Chat keys its tuned prompts and tools on:
/// the upstream id without its vendor path and date, with dots between version numbers (`claude-haiku-4-5-20251001`
/// is `claude-haiku-4.5`).
pub fn family_of(id: &str) -> String {
    let id = id.rsplit('/').next().unwrap_or(id).to_lowercase();
    let parts: Vec<&str> = id.split('-').collect();
    let mut out: Vec<String> = vec![];
    for p in parts {
        // A date suffix (20251001) says nothing about the family.
        if p.len() == 8 && p.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        match out.last_mut() {
            Some(last)
                if p.chars().all(|c| c.is_ascii_digit())
                    && last.chars().last().is_some_and(|c| c.is_ascii_digit())
                    && p.len() <= 2 =>
            {
                last.push('.');
                last.push_str(p);
            }
            _ => out.push(p.to_string()),
        }
    }
    out.join("-")
}

/// Whether a model is one of the small, fast kind, from a whole word of its id (`gemini` is not `mini`).
pub fn is_small(id: &str) -> bool {
    id.to_lowercase().split(['-', '/', '.', '_', ':']).any(|w| {
        [
            "haiku", "mini", "flash", "luna", "nano", "lite", "small", "fast", "instant",
        ]
        .contains(&w)
    })
}

/// Which model fills each role: the config's choice, else the default model for a large role and the
/// first small model (yours first) for a small one.
pub fn roles(cfg: &Config) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let small = || {
        // Your own models come first: they are the ones you chose to have.
        let own = cfg.models.iter().filter(|(h, _)| Config::is_own(h));
        let rest = cfg.models.iter().filter(|(h, _)| !Config::is_own(h));
        own.chain(rest)
            .find(|(_, m)| is_small(&m.id))
            .map(|(h, _)| h.as_str())
            .or_else(|| cfg.default_for(None))
    };
    for (role, wants_small) in ROLES {
        let chosen = cfg.harnesses.vscode.roles.get(role).map(String::as_str);
        let fallback = if wants_small {
            small()
        } else {
            cfg.default_for(None)
        };
        if let Some(h) = chosen.or(fallback) {
            out.insert(role.to_string(), h.to_string());
        }
    }
    out
}

/// What VS Code and Copilot show for a model: its name, then the model itself, which keeps two
/// models of one name apart.
pub fn label(handle: &str, m: &Model) -> String {
    match m.display_name() {
        name if name == handle => name.to_string(),
        name => format!("{name} · {handle}"),
    }
}

/// The vendor id of the language model provider: VS Code writes a model into its settings as `<name> (<vendor>)`.
pub const VENDOR: &str = "mmate";

/// What the extension needs to describe a model to VS Code: its sizes and looks, and the levels of
/// its effort menu when it has a `reasoning` setup.
pub fn describe(handle: &str, m: &Model) -> Value {
    json!({
        "handle": handle, "id": m.id, "name": m.name, "label": label(handle, m), "family": m.family(), "provider": m.provider,
        "context": m.context, "maxOutput": m.max_output,
        // Takes images, itself or through its `imageModel`: Copilot Chat drops an image itself for a model that says it
        // takes none, and the router would never get one to hand on.
        "vision": m.vision || m.image_model.is_some(),
        "reasoning": m.reasoning.as_ref().filter(|r| r.effort.is_none()).map(|r| json!({ "levels": r.levels, "off": r.off.is_some() })),
    })
}

pub const UTILITY_MODEL: &str = "chat.utilityModel";
pub const UTILITY_SMALL_MODEL: &str = "chat.utilitySmallModel";

/// How the utility settings name a model: `<vendor>/<id>`, where the extension's model id is the handle.
pub fn utility_value(handle: &str) -> String {
    format!("{VENDOR}/{handle}")
}

/// One VS Code setting mmate recommends, and what it is for.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub key: &'static str,
    pub label: &'static str,
    /// The handle behind the value (empty when the value spans several models).
    pub detail: String,
    pub value: Value,
}

/// The settings of VS Code and Copilot Chat that choose a model for a job, by the role it is for. They are spread over
/// several places that nobody keeps up by hand, so mmate computes them all from the roles.
const ROLE_SETTINGS: [(&str, &str, &str); 7] = [
    ("chat", "chat.defaultModel", "Default chat model"),
    ("chat", "github.copilot.chat.askAgent.model", "Ask agent"),
    (
        "implement",
        "github.copilot.chat.implementAgent.model",
        "Implementation after planning",
    ),
    (
        "explore",
        "chat.exploreAgent.defaultModel",
        "Explore agent (VS Code)",
    ),
    (
        "explore",
        "github.copilot.chat.exploreAgent.model",
        "Explore subagent",
    ),
    (
        "search",
        "github.copilot.chat.searchSubagent.model",
        "Search subagent",
    ),
    (
        "execution",
        "github.copilot.chat.executionSubagent.model",
        "Execution subagent",
    ),
];

/// Every setting that points VS Code at the models of `roles`: the model settings, and `modelCapabilityOverrides`, which
/// makes each of those models answer as its known family so Copilot Chat gives it that family's prompts and tools. The
/// overrides name only these models, not every model mmate has.
pub fn settings(cfg: &Config) -> Vec<Setting> {
    let roles = roles(cfg);
    let mut out = Vec::new();
    let mut used: Vec<&String> = Vec::new();
    for (role, key, text) in ROLE_SETTINGS {
        let Some(handle) = roles.get(role) else {
            continue;
        };
        let Some(model) = cfg.models.get(handle) else {
            continue;
        };
        used.push(handle);
        out.push(Setting {
            key,
            label: text,
            detail: handle.clone(),
            value: json!(format!("{} ({VENDOR})", label(handle, model))),
        });
    }
    // Since VS Code 1.150 Copilot Chat's utility features call pinned Copilot endpoints and never consult the
    // chat model, so without a Copilot token they fail silently. These two settings are the only way to
    // reach a BYOK model, and they read `<vendor>/<id>`, not the `<name> (<vendor>)` of the others.
    if let Some(handle) = roles.get("utility").filter(|h| cfg.models.contains_key(*h)) {
        used.push(handle);
        for (key, label) in [
            (UTILITY_MODEL, "Utility model"),
            (UTILITY_SMALL_MODEL, "Small utility model"),
        ] {
            out.push(Setting {
                key,
                label,
                detail: handle.clone(),
                value: json!(utility_value(handle)),
            });
        }
    }
    // `mmate.completions.model` and `mmate.nextEdit.model` stay unset: the extension then asks the
    // router for the role, so a later change to `harnesses.vscode.roles` reaches it.
    used.extend(
        ["completions", "nextEdit"]
            .iter()
            .filter_map(|r| roles.get(*r)),
    );
    used.sort();
    used.dedup();
    let overrides: serde_json::Map<String, Value> = used
        .iter()
        .filter_map(|h| {
            cfg.models
                .get(*h)
                .map(|m| ((*h).clone(), json!({ "family": m.family() })))
        })
        .collect();
    if !overrides.is_empty() {
        out.push(Setting {
            key: "github.copilot.chat.modelCapabilityOverrides",
            label: "Model families",
            detail: String::new(),
            value: Value::Object(overrides),
        });
    }
    // The Agents window lists a language model provider's models only with this on
    // (https://code.visualstudio.com/docs/agents/run/agents-window-configuration).
    if !out.is_empty() {
        out.push(Setting {
            key: "chat.agentHost.byokModels.enabled",
            label: "mmate models in the Agents window",
            detail: String::new(),
            value: json!(true),
        });
    }
    out
}

/// The settings as a JSON object: what a dotfiles repository merges into `settings.json`.
pub fn settings_json(settings: &[Setting]) -> Value {
    Value::Object(
        settings
            .iter()
            .map(|s| (s.key.to_string(), s.value.clone()))
            .collect(),
    )
}
