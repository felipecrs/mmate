//! The VS Code extension (`vscode/` in this repository): the router's models in VS Code's chat model
//! picker. It is a release asset, so installing downloads `mmate.vsix` (this version's, or the latest
//! when this is a development build) and hands it to VS Code's own command line.

use super::{Check, Harness, Outcome};
use crate::config::{Config, Model};
use crate::launch;
use crate::process;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct VsCode;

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
    /// Inline code completions (ghost text).
    pub completions: Option<String>,
    /// Next edit suggestions.
    pub next_edit: Option<String>,
}

impl Roles {
    /// Each role by its name in the config, and the model set for it.
    pub fn each_mut(&mut self) -> [(&'static str, &mut Option<String>); 7] {
        [
            ("chat", &mut self.chat),
            ("implement", &mut self.implement),
            ("explore", &mut self.explore),
            ("search", &mut self.search),
            ("execution", &mut self.execution),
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
            "completions" => self.completions.as_ref(),
            "nextEdit" => self.next_edit.as_ref(),
            _ => None,
        }
    }
}

/// The roles the extension can assign, and whether a small fast model or a large one suits them.
const ROLES: [(&str, bool); 7] = [
    ("chat", false),
    ("implement", false),
    ("explore", true),
    ("search", true),
    ("execution", true),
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
        "context": m.context, "maxOutput": m.max_output, "vision": m.vision,
        "reasoning": m.reasoning.as_ref().map(|r| json!({ "levels": r.levels, "off": r.off.is_some() })),
    })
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

/// VS Code's user `settings.json` files that exist (stable, then Insiders).
pub fn settings_files() -> Vec<PathBuf> {
    let home = crate::config::home();
    #[cfg(windows)]
    let base =
        std::env::var_os("APPDATA").map_or_else(|| home.join("AppData/Roaming"), PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = home.join("Library/Application Support");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = home.join(".config");
    ["Code", "Code - Insiders"]
        .iter()
        .map(|d| base.join(d).join("User").join("settings.json"))
        .filter(|p| p.is_file())
        .collect()
}

fn input(v: &Value) -> jsonc_parser::cst::CstInputValue {
    use jsonc_parser::cst::CstInputValue as I;
    match v {
        Value::Null => I::Null,
        Value::Bool(b) => I::Bool(*b),
        Value::Number(n) => I::Number(n.to_string()),
        Value::String(s) => I::String(s.clone()),
        Value::Array(a) => I::Array(a.iter().map(input).collect()),
        Value::Object(o) => I::Object(o.iter().map(|(k, v)| (k.clone(), input(v))).collect()),
    }
}

/// Writes `settings` into a `settings.json`, keeping its comments and everything else in it. Objects (the capability
/// overrides) are merged with what the file has, so entries of other models stay.
pub fn apply_settings(path: &Path, settings: &[Setting]) -> Result<usize, String> {
    use jsonc_parser::cst::CstRootNode;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = crate::config::without_bom(&text);
    let root = CstRootNode::parse(text, &Default::default()).map_err(|e| e.to_string())?;
    let existing: Value =
        jsonc_parser::parse_to_serde_value(text, &Default::default()).map_err(|e| e.to_string())?;
    let obj = root.object_value_or_set();
    let mut changed = 0;
    for s in settings {
        let mut value = s.value.clone();
        if let (Value::Object(new), Some(Value::Object(old))) = (&mut value, existing.get(s.key)) {
            let mut merged = old.clone();
            for (k, v) in new.iter() {
                match (merged.get_mut(k), v) {
                    (Some(Value::Object(have)), Value::Object(add)) => have.extend(add.clone()),
                    _ => {
                        merged.insert(k.clone(), v.clone());
                    }
                }
            }
            value = Value::Object(merged);
        }
        if existing.get(s.key) == Some(&value) {
            continue;
        }
        match obj.get(s.key) {
            Some(prop) => prop.set_value(input(&value)),
            None => {
                obj.append(s.key, input(&value));
            }
        }
        changed += 1;
    }
    if changed > 0 {
        std::fs::write(path, root.to_string()).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(changed)
}

/// The `enable-proposed-api` entry the extension needs in VS Code's `argv.json`: the proposed APIs it uses (the
/// completion model picker, thinking parts) work only for extensions listed there.
fn argv_files() -> Vec<PathBuf> {
    let home = crate::config::home();
    [".vscode", ".vscode-insiders"]
        .iter()
        .map(|d| home.join(d).join("argv.json"))
        .collect()
}

fn enable_proposed_api(path: &Path, on: bool) -> Result<String, String> {
    use jsonc_parser::cst::CstRootNode;
    let text = std::fs::read_to_string(path).unwrap_or_else(|_| "{}".into());
    let root = CstRootNode::parse(crate::config::without_bom(&text), &Default::default())
        .map_err(|e| e.to_string())?;
    let obj = root.object_value_or_set();
    let list = obj.array_value_or_set("enable-proposed-api");
    let present = list.elements().iter().any(|e| {
        e.as_string_lit()
            .and_then(|s| s.decoded_value().ok())
            .as_deref()
            == Some(EXTENSION)
    });
    match (on, present) {
        (true, false) => {
            list.append(jsonc_parser::json!(EXTENSION));
        }
        (false, true) => {
            for e in list.elements() {
                if e.as_string_lit()
                    .and_then(|s| s.decoded_value().ok())
                    .as_deref()
                    == Some(EXTENSION)
                {
                    e.remove();
                }
            }
        }
        _ => return Ok("already so".into()),
    }
    std::fs::write(path, root.to_string()).map_err(|e| e.to_string())?;
    Ok(if on {
        "enabled".into()
    } else {
        "removed".into()
    })
}

const EXTENSION: &str = "felipecrs.mmate";
/// The command lines of the editors that take the extension.
const EDITORS: [&str; 2] = ["code", "code-insiders"];

fn vsix_url(version: &str) -> String {
    let base = "https://github.com/felipecrs/mmate/releases";
    if version.contains("development") {
        format!("{base}/latest/download/mmate.vsix")
    } else {
        format!("{base}/download/v{version}/mmate.vsix")
    }
}

fn download(url: &str) -> Result<PathBuf, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let bytes = runtime.block_on(async {
        let res = reqwest::get(url).await.map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("{url}: {}", res.status()));
        }
        res.bytes().await.map_err(|e| e.to_string())
    })?;
    let path = std::env::temp_dir().join(format!("mmate-{}.vsix", std::process::id()));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

fn editor(name: &str, args: &[&str]) -> Result<String, String> {
    let real = launch::find_real(name).ok_or_else(|| format!("{name} is not on the PATH"))?;
    let mut command = Command::new(real);
    command.args(args);
    // Never a console window: this runs from places that have none (a Claude session, an extension).
    let out = process::hidden(command)
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(text)
    } else {
        Err(
            format!("{text} {}", String::from_utf8_lossy(&out.stderr).trim())
                .trim()
                .to_string(),
        )
    }
}

impl Harness for VsCode {
    fn name(&self) -> &'static str {
        "vscode"
    }

    /// `vsix` is the file to install, instead of the release's.
    fn install(&self, vsix: Option<&Path>) -> Vec<Outcome> {
        let present: Vec<&str> = EDITORS
            .into_iter()
            .filter(|e| launch::find_real(e).is_some())
            .collect();
        if present.is_empty() {
            return vec![Outcome {
                target: "VS Code".into(),
                result: Err("`code` is not on the PATH".into()),
            }];
        }
        // A file named with `--vsix`, or by `MMATE_VSIX` (what `mise run install` builds), else the release's.
        let local = vsix
            .map(Path::to_path_buf)
            .or_else(|| std::env::var_os("MMATE_VSIX").map(PathBuf::from));
        let file = match local {
            Some(p) => Ok(p),
            None => download(&vsix_url(env!("CARGO_PKG_VERSION"))),
        };
        let mut outcomes: Vec<Outcome> = argv_files()
            .into_iter()
            .filter(|f| f.parent().is_some_and(Path::is_dir))
            .map(|f| Outcome {
                target: format!("{} (proposed APIs)", f.display()),
                result: enable_proposed_api(&f, true),
            })
            .collect();
        outcomes.extend(present.into_iter().map(|name| Outcome {
            target: name.to_string(),
            result: file.clone().and_then(|f| {
                editor(
                    name,
                    &["--install-extension", &f.display().to_string(), "--force"],
                )
                .map(|t| t.lines().last().unwrap_or("installed").to_string())
            }),
        }));
        outcomes
    }

    fn uninstall(&self, _target: Option<&Path>) -> Vec<Outcome> {
        let mut outcomes: Vec<Outcome> = argv_files()
            .into_iter()
            .filter(|f| f.is_file())
            .map(|f| Outcome {
                target: format!("{} (proposed APIs)", f.display()),
                result: enable_proposed_api(&f, false),
            })
            .collect();
        outcomes.extend(
            EDITORS
                .into_iter()
                .filter(|e| launch::find_real(e).is_some())
                .map(|name| Outcome {
                    target: name.to_string(),
                    result: editor(name, &["--uninstall-extension", EXTENSION])
                        .map(|t| t.lines().last().unwrap_or("removed").to_string()),
                }),
        );
        outcomes
    }

    fn doctor(&self, _cfg: Option<&Config>) -> Vec<Check> {
        let found = extension_in();
        if found.is_empty() {
            return vec![Check::info(
                "VS Code is not on the PATH, so there is no extension to check",
            )];
        }
        let mut out: Vec<Check> = found
            .iter()
            .map(|(name, has)| {
                if *has {
                    Check::ok(format!("the mmate extension is installed in {name}"))
                } else {
                    Check::info(format!(
                        "the mmate extension is not installed in {name}; 'mmate install vscode' adds it"
                    ))
                }
            })
            .collect();
        // The proposed APIs matter only where the extension runs.
        if found.iter().any(|(_, has)| *has) {
            out.extend(argv_files().into_iter().filter(|f| f.is_file()).map(|f| {
                if std::fs::read_to_string(&f).is_ok_and(|t| t.contains(EXTENSION)) {
                    Check::ok(format!("{} lets the extension use proposed APIs", f.display()))
                } else {
                    Check::fail(format!("{} does not list {EXTENSION} in enable-proposed-api. Fix: run 'mmate install vscode', then restart VS Code", f.display()))
                }
            }));
        }
        out
    }
}

/// Each VS Code command line on the PATH, and whether the extension is installed in it. Asks each
/// editor (`--list-extensions`), so only `doctor` and `setup` call it.
pub fn extension_in() -> Vec<(&'static str, bool)> {
    EDITORS
        .into_iter()
        .filter(|e| launch::find_real(e).is_some())
        .map(|name| {
            let has = editor(name, &["--list-extensions"])
                .is_ok_and(|t| t.lines().any(|l| l.eq_ignore_ascii_case(EXTENSION)));
            (name, has)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config::parse(
            r#"{ "sources": { "codex": false }, "harnesses": { "vscode": { "roles": { "chat": "big" } } },
                 "providers": { "gw": { "api": "messages", "baseUrl": "http://x" }, "other": { "api": "messages", "baseUrl": "http://y" } },
                 "models": { "big": { "provider": "gw", "id": "vendor/claude-opus-4-8", "name": "GLM-5.3", "reasoning": { "levels": ["low", "high"] } },
                             "quick": { "provider": "gw", "id": "claude-haiku-4-5-20251001" },
                             "twin": { "provider": "other", "id": "vendor/glm", "name": "GLM-5.3", "reasoning": { "off": "none" } } } }"#,
        )
        .unwrap()
    }

    #[test]
    fn labels_are_the_name_then_the_model_and_unique() {
        let c = config();
        assert_eq!(label("big", &c.models["big"]), "GLM-5.3 · big");
        assert_eq!(label("twin", &c.models["twin"]), "GLM-5.3 · twin");
        // A model with no name shows the last part of the upstream id; never the provider.
        assert_eq!(
            label("quick", &c.models["quick"]),
            "claude-haiku-4-5-20251001 · quick"
        );
        let mut m = c.models["quick"].clone();
        m.id = "z-ai/glm-5".into();
        assert_eq!(
            label("opencode/zen/glm-5", &m),
            "glm-5 · opencode/zen/glm-5"
        );
        // A name that is the model itself is not said twice.
        m.name = Some("opencode/zen/glm-5".into());
        assert_eq!(label("opencode/zen/glm-5", &m), "opencode/zen/glm-5");
        assert_eq!(describe("big", &c.models["big"])["label"], "GLM-5.3 · big");
    }

    #[test]
    fn the_settings_name_models_the_way_vs_code_reads_them() {
        let s = settings_json(&settings(&config()));
        // Asked for by a short name in the config, written as the model's label with VS Code's vendor once.
        assert_eq!(
            s["github.copilot.chat.askAgent.model"],
            "GLM-5.3 · big (mmate)"
        );
        assert_eq!(s["chat.defaultModel"], "GLM-5.3 · big (mmate)");
        assert_eq!(
            s["github.copilot.chat.exploreAgent.model"],
            "claude-haiku-4-5-20251001 · quick (mmate)"
        );
        // Unset, so the extension follows the router's role when the config changes.
        assert!(s.get("mmate.completions.model").is_none());
        assert!(s.get("mmate.nextEdit.model").is_none());
        // Families of the models in use only, not of every model there is.
        let overrides = s["github.copilot.chat.modelCapabilityOverrides"]
            .as_object()
            .unwrap();
        assert_eq!(overrides["big"]["family"], "claude-opus-4.8");
        assert_eq!(overrides["quick"]["family"], "claude-haiku-4.5");
        assert!(!overrides.contains_key("twin"));
    }

    #[test]
    fn applying_keeps_the_comments_merges_the_overrides_and_is_done_once() {
        let dir = std::env::temp_dir().join(format!("mmate-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(
            &file,
            "{\n  // mine\n  \"editor.fontSize\": 14,\n  \"chat.defaultModel\": \"Old (x)\",\n  \"github.copilot.chat.modelCapabilityOverrides\": { \"other-model\": { \"family\": \"keep\" }, \"big\": { \"thinkingInHistory\": true } }\n}\n",
        )
        .unwrap();
        let wanted = settings(&config());
        let first = apply_settings(&file, &wanted).unwrap();
        assert!(first > 0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("// mine") && text.contains("\"editor.fontSize\": 14"),
            "{text}"
        );
        let v: Value = jsonc_parser::parse_to_serde_value(&text, &Default::default()).unwrap();
        assert_eq!(v["chat.defaultModel"], "GLM-5.3 · big (mmate)");
        let o = &v["github.copilot.chat.modelCapabilityOverrides"];
        assert_eq!(o["other-model"]["family"], "keep");
        assert_eq!(o["big"]["thinkingInHistory"], true);
        assert_eq!(o["big"]["family"], "claude-opus-4.8");
        assert_eq!(
            apply_settings(&file, &wanted).unwrap(),
            0,
            "a second apply changes nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_release_installs_its_own_extension_and_a_development_build_the_latest() {
        assert_eq!(
            vsix_url("0.3.0"),
            "https://github.com/felipecrs/mmate/releases/download/v0.3.0/mmate.vsix"
        );
        assert!(vsix_url("0.0.0-development").contains("/latest/download/"));
    }

    #[test]
    fn the_models_endpoint_says_the_reasoning_levels() {
        let c = config();
        // The levels of the effort menu, and whether thinking can be switched off.
        assert_eq!(
            describe("big", &c.models["big"])["reasoning"],
            json!({ "levels": ["low", "high"], "off": false })
        );
        assert_eq!(
            describe("twin", &c.models["twin"])["reasoning"],
            json!({ "levels": [], "off": true })
        );
        // A model with no reasoning setup has none.
        assert_eq!(
            describe("quick", &c.models["quick"])["reasoning"],
            Value::Null
        );
    }

    #[test]
    fn a_family_is_the_known_name_without_vendor_or_date() {
        assert_eq!(family_of("claude-haiku-4-5-20251001"), "claude-haiku-4.5");
        assert_eq!(family_of("vendor/claude-opus-4-8"), "claude-opus-4.8");
        assert_eq!(family_of("gpt-5.4"), "gpt-5.4");
        assert_eq!(family_of("gemini-3-flash"), "gemini-3-flash");
    }

    #[test]
    fn small_models_are_told_by_whole_words() {
        for small in [
            "claude-haiku-4-5",
            "gpt-5-mini",
            "gemini-3-flash",
            "vendor/gpt-5.4-nano",
            "o4-mini",
        ] {
            assert!(is_small(small), "{small}");
        }
        for large in [
            "claude-opus-4-8",
            "gemini-3-pro",
            "gemini-2.5-pro",
            "minimax-m2",
            "breakfast-1",
        ] {
            assert!(!is_small(large), "{large}");
        }
    }

    #[test]
    fn every_role_gets_a_model_and_unknown_roles_are_refused() {
        let r = roles(&config());
        assert_eq!(r["chat"], "big");
        assert_eq!(r["implement"], "big");
        assert_eq!(r["completions"], "quick");
        assert_eq!(r["nextEdit"], "quick");
        assert_eq!(r.len(), 7);
        let e = Config::parse(r#"{ "harnesses": { "vscode": { "roles": { "nes": "x" } } } }"#)
            .unwrap_err();
        assert!(
            e.starts_with("harnesses.vscode.roles") && e.contains("unknown field `nes`"),
            "{e}"
        );
    }

    #[test]
    fn a_settings_file_with_a_byte_order_mark_is_edited_not_refused() {
        let dir = std::env::temp_dir().join(format!("mmate-settings-bom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(
            &file,
            "\u{feff}{\r\n  // mine\r\n  \"editor.fontSize\": 14\r\n}\r\n",
        )
        .unwrap();
        assert!(apply_settings(&file, &settings(&config())).unwrap() > 0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("// mine") && text.contains("\"editor.fontSize\": 14"),
            "{text}"
        );
        assert!(enable_proposed_api(&file, true).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
