//! Codex (the CLI and the ChatGPT app's engine). It speaks OpenAI Responses, which the router serves at
//! `/v1/responses`, so Codex is pointed at the router with `-c` overrides on its command line: nothing in
//! its own config file changes, and without mmate it runs as before. One of them names a model catalog written
//! for the launch ([ADR 0049](../../docs/adr/0049-codex-reads-a-model-catalog.md)): your models, each with its
//! context window and effort levels, and Codex's own, so `/model` lists them and Codex compacts at the right size.

use super::Check;
use crate::config::{Api, Config, Resolved, state_dir};
use crate::harness::claude::shim;
use crate::harness::vscode::label;
use crate::launch;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub use crate::options::CodexSettings;

/// Whether Codex is installed: it needs nothing else, since `mmate codex` points it at the router.
pub fn doctor() -> Check {
    match launch::find_real("codex") {
        Some(p) => Check::ok(format!("codex: {}", p.display())),
        None => Check::info("Codex is not installed (no codex on the PATH)"),
    }
}

/// `-c key=value` pairs that point Codex at the router. Values are TOML.
fn overrides(url: &str, model: Option<&str>, catalog: Option<&Path>) -> Vec<OsString> {
    let mut args: Vec<String> = [
        "model_provider=\"mmate\"".to_string(),
        "model_providers.mmate.name=\"mmate\"".into(),
        format!("model_providers.mmate.base_url=\"{url}/v1\""),
        "model_providers.mmate.wire_api=\"responses\"".into(),
        "model_providers.mmate.supports_websockets=false".into(),
        "model_providers.mmate.requires_openai_auth=false".into(),
    ]
    .into();
    if let Some(m) = model {
        args.push(format!("model=\"{m}\""));
    }
    if let Some(path) = catalog {
        // A JSON string is a TOML string: the backslashes of a Windows path are escaped.
        args.push(format!(
            "model_catalog_json={}",
            Value::from(path.to_string_lossy())
        ));
    }
    args.into_iter()
        .flat_map(|a| ["-c".to_string(), a])
        .map(OsString::from)
        .collect()
}

fn names_a_model(args: &[OsString]) -> bool {
    args.iter().any(|a| {
        let t = a.to_string_lossy();
        t == "-m" || t == "--model" || t.starts_with("--model=") || t.starts_with("model=")
    })
}

/// What Codex tells a model it does not know, as 0.180.0 sends it (its instructions without the `update_plan`
/// sections, since that tool is off by default), from openai/codex (Apache-2.0, `codex-instructions.LICENSE`).
/// A catalog must give each model its instructions, and Codex strips nothing from a catalog's.
const INSTRUCTIONS: &str = include_str!("codex-instructions.md");

/// Codex's metadata for a model it does not know (`model_info_from_slug` in openai/codex), without the window.
fn unknown() -> Value {
    json!({
        "supported_reasoning_levels": [], "shell_type": "unified_exec", "base_instructions": INSTRUCTIONS,
        "support_verbosity": false, "truncation_policy": { "mode": "bytes", "limit": 10000 },
        "include_apps_usage_instructions": false, "experimental_supported_tools": [],
    })
}

/// The entry of `own` that Codex reads a name with when it has no catalog (`find_model_from_candidates` in
/// openai/codex): the longest slug the name starts with, else the same after one `namespace/`.
fn lookup<'a>(own: &'a [Value], name: &str) -> Option<&'a Value> {
    let longest = |name: &str| {
        own.iter()
            .filter_map(|e| Some((e["slug"].as_str()?, e)))
            .filter(|(slug, _)| name.starts_with(slug))
            .max_by_key(|(slug, _)| slug.len())
            .map(|(_, e)| e)
    };
    longest(name).or_else(|| {
        let (namespace, rest) = name.split_once('/')?;
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
        (!rest.contains('/') && !namespace.is_empty() && namespace.chars().all(plain))
            .then(|| longest(rest))
            .flatten()
    })
}

/// The model that answers `name` in `on` mode, found as the router finds it: `harnesses.codex.models`, then the model
/// of that name or upstream id.
fn answering<'a>(cfg: &'a Config, name: &str) -> Option<Resolved<'a>> {
    let target = cfg.harnesses.codex.models.get(name);
    cfg.resolve(target.map_or(name, String::as_str))
}

/// Sets what Codex takes from the model that answers `name`: its window and effort levels. A name of Codex's own gets
/// no more than Codex gives it, since `native` mode, which a running session can switch to, answers it with Codex's
/// model. Codex's default effort stays: the router maps it to a level the model has, as before.
fn fit(entry: &mut Value, cfg: &Config, own: &[Value], name: &str) {
    let Some(r) = answering(cfg, name) else {
        return;
    };
    let m = r.model;
    let window = m.context_or_assumed();
    let codexs = own.iter().find(|e| e["slug"] == name);
    // How far a `model_context_window` of yours may widen it: the ChatGPT plan's own models as far as without mmate.
    let ceiling = entry["max_context_window"]
        .as_u64()
        .or(entry["context_window"].as_u64())
        .unwrap_or(0);
    let max = match r.handle.strip_prefix("codex/") {
        Some(slug) if codexs.is_none() || slug == name => ceiling.max(window),
        _ if codexs.is_some() => ceiling.min(window),
        _ => window,
    };
    let context = codexs.and_then(|e| e["context_window"].as_u64());
    entry["description"] = json!(format!("{} · {}", m.provider, m.id));
    entry["context_window"] = json!(context.map_or(window, |c| c.min(window)));
    entry["max_context_window"] = json!(max);
    // Codex's own threshold is for its own window; without one it compacts at 90% of this one.
    entry["auto_compact_token_limit"] = Value::Null;
    // For a model that has `tool_search` Codex puts the MCP tools behind it, and only a `responses` provider is sent
    // it (ADR 0018): without it they are declared to the model. In code mode the model reaches them through `exec`
    // anyway, and declaring them would only lengthen every request.
    if r.provider.api != Api::Responses && entry["tool_mode"] != "code_mode_only" {
        entry["supports_search_tool"] = json!(false);
    }
    let reasoning = m.reasoning.as_ref();
    // A pinned effort is the only choice. A `responses` provider gets what Codex sends, so it has to be the pin.
    let pinned = reasoning.and_then(|r| r.effort.as_deref().map(|e| (r, e)));
    let pinned = pinned.map(|(r, e)| match e {
        "off" => "none".to_string(),
        e => r.level_for(e),
    });
    let mut levels: Vec<&str> = match &pinned {
        Some(pin) => vec![pin],
        None => reasoning.map_or_else(Vec::new, |r| r.levels.iter().map(String::as_str).collect()),
    };
    // With no level listed, `/model` picks `none`, which the router sends no `messages` model: one that takes no
    // effort refuses any other. Elsewhere `medium`, since `none` would turn a reasoning model's thinking off.
    let listed = entry["supported_reasoning_levels"].as_array();
    if levels.is_empty() && listed.is_none_or(Vec::is_empty) && r.provider.api != Api::Messages {
        levels = vec!["medium"];
    }
    // `native` mode sends Codex's own model the effort picked here.
    if let Some(theirs) = codexs.and_then(|e| e["supported_reasoning_levels"].as_array()) {
        levels.retain(|l| theirs.iter().any(|t| t["effort"] == *l));
    }
    if !levels.is_empty() {
        entry["supported_reasoning_levels"] = levels
            .iter()
            .map(|l| json!({ "effort": l, "description": "" }))
            .collect();
    }
}

/// The catalog: your models, then those of Codex's own (`own`) that something answers, in `on` or `native` mode.
/// Codex picks models for itself among what a catalog lists, such as the one that reviews approvals.
fn catalog(cfg: &Config, own: &[Value]) -> Value {
    // A name only `harnesses.codex.models` has is not in the picker, but Codex reads its window here too.
    let aliases = cfg.harnesses.codex.models.keys().filter(|name| {
        !cfg.models.contains_key(*name) && !own.iter().any(|e| e["slug"] == name.as_str())
    });
    let first = -(cfg.models.len() as i64);
    let mut models: Vec<Value> = cfg
        .models
        .keys()
        .chain(aliases)
        .zip(first..)
        .map(|(name, priority)| {
            let mut entry = lookup(own, name).cloned().unwrap_or_else(unknown);
            let mine = cfg.models.get(name);
            // The ChatGPT plan's `codex/<model>` that Codex's own name already picks is not listed twice.
            let twice = name.strip_prefix("codex/").is_some_and(|slug| {
                own.iter()
                    .any(|e| e["slug"] == slug && e["visibility"] == "list")
                    && answering(cfg, slug).is_some_and(|r| r.handle == name)
            });
            entry["slug"] = json!(name);
            entry["display_name"] = json!(mine.map_or_else(|| name.clone(), |m| label(name, m)));
            entry["priority"] = json!(priority);
            entry["visibility"] = json!(if mine.is_some() && !twice {
                "list"
            } else {
                "hide"
            });
            entry["supported_in_api"] = json!(true);
            // Codex would offer to move from a model of yours to one of its own.
            entry["upgrade"] = Value::Null;
            entry["availability_nux"] = Value::Null;
            fit(&mut entry, cfg, own, name);
            entry
        })
        .collect();
    for entry in own {
        let Some(slug) = entry["slug"].as_str().filter(|s| {
            !cfg.models.contains_key(*s)
                && (answering(cfg, s).is_some() || cfg.models.contains_key(&format!("codex/{s}")))
        }) else {
            continue;
        };
        let mut entry = entry.clone();
        fit(&mut entry, cfg, own, slug);
        models.push(entry);
    }
    json!({ "models": models })
}

/// Writes the catalog for this launch and returns where it is. Codex's own models come from the Codex that runs, so
/// their metadata is that version's: a `model_catalog_json` replaces the whole list.
fn write_catalog(real: &Path, cfg: &Config) -> Result<PathBuf, String> {
    let mut command = launch::command(real);
    command
        .args(["debug", "models", "--bundled"])
        .stdin(Stdio::null());
    let out = crate::process::hidden(command)
        .output()
        .map_err(|e| e.to_string())?;
    let own = serde_json::from_slice::<Value>(&out.stdout)
        .ok()
        .and_then(|v| v["models"].as_array().cloned())
        .filter(|models| !models.is_empty())
        .ok_or_else(|| {
            let why = String::from_utf8_lossy(&out.stderr);
            format!(
                "`codex debug models --bundled` gave no catalog: {}",
                why.trim()
            )
        })?;
    let catalog = catalog(cfg, &own);
    // Codex does not start with an empty one.
    if catalog["models"].as_array().is_none_or(Vec::is_empty) {
        return Err("you have none".into());
    }
    let path = state_dir().join("codex-models.json");
    super::write_if_changed(&path, &catalog.to_string())?;
    Ok(path)
}

/// Never returns: runs the real Codex with its requests going to the router.
pub fn run(rest: Vec<OsString>) -> ! {
    let (real, router) = launch::start("codex");
    let mut command = launch::command(&real);
    if let Some((cfg, url)) = router {
        // In native mode Codex keeps the model it chose and its own list: the router sends it to Codex's own login.
        let native = crate::mode::at_launch("codex") == crate::mode::Mode::Native;
        let model = cfg
            .default_for(cfg.harnesses.codex.model.as_ref())
            .filter(|_| !native && !names_a_model(&rest));
        let catalog = (!native)
            .then(|| write_catalog(&real, &cfg))
            .and_then(|written| {
                written
                    .map_err(|e| eprintln!("mmate: Codex's /model will not list your models: {e}"))
                    .ok()
            });
        command.args(overrides(&url, model, catalog.as_deref()));
        if let Some(bin) = shim::recorded_bin() {
            command.env("MMATE_BIN", bin);
        }
    }
    command.args(rest);
    shim::supervise(command, &real)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_is_pointed_at_the_router_by_command_line_overrides() {
        let catalog = Path::new(r#"C:\Users\O'Brien\"m"\codex-models.json"#);
        let args: Vec<String> = overrides("http://127.0.0.1:1", Some("m"), Some(catalog))
            .iter()
            .map(|a| a.to_string_lossy().into())
            .collect();
        assert!(
            args.contains(&"model_providers.mmate.base_url=\"http://127.0.0.1:1/v1\"".to_string())
        );
        assert!(args.contains(&"model=\"m\"".to_string()));
        assert!(args.contains(
            &r#"model_catalog_json="C:\\Users\\O'Brien\\\"m\"\\codex-models.json""#.to_string()
        ));
        assert_eq!(args.iter().filter(|a| *a == "-c").count(), 8);
        assert!(names_a_model(&["-m".into(), "x".into()]));
        assert!(!names_a_model(&["exec".into(), "hi".into()]));
    }

    #[test]
    fn the_catalog_lists_your_models_with_their_windows_and_levels_before_codexs_own() {
        let cfg = Config::parse(
            r#"{ "sources": { "codex": false },
                 "providers": { "p": { "api": "messages", "baseUrl": "http://x" },
                                "r": { "api": "responses", "baseUrl": "http://y" } },
                 "models": {
                   "big": { "provider": "p", "id": "v/big", "context": 1000000, "reasoning": { "levels": ["low", "max"] } },
                   "codex/gpt-9": { "provider": "p", "id": "gpt-9", "context": 300000 },
                   "codex/gpt-6": { "provider": "p", "id": "v/six" },
                   "gpt-7": { "provider": "p", "id": "v/seven", "context": 900000 },
                   "pinned": { "provider": "p", "id": "v/pin", "reasoning": { "levels": ["low", "high"], "effort": "max" } },
                   "plain": { "provider": "r", "id": "v/plain" },
                   "smart": { "provider": "p", "id": "gpt-8", "context": 50000 } },
                 "harnesses": { "codex": { "models": { "gpt-9-mini": "big", "gpt-7": "smart", "helper": "pinned" } } } }"#,
        )
        .unwrap();
        let efforts = |levels: &[&str]| -> Value {
            levels
                .iter()
                .map(|l| json!({ "effort": l, "description": "" }))
                .collect()
        };
        let codexs = |slug: &str| {
            json!({ "slug": slug, "visibility": "list", "context_window": 272000, "max_context_window": 500000,
                    "supported_reasoning_levels": efforts(&["low", "high"]) })
        };
        let mut plan = codexs("gpt-9");
        plan["max_context_window"] = json!(872000);
        plan["auto_compact_token_limit"] = json!(200000);
        plan["tool_mode"] = json!("code_mode_only");
        plan["default_reasoning_level"] = json!("low");
        plan["upgrade"] = json!({ "model": "gpt-10" });
        let mut mini = codexs("gpt-9-mini");
        mini["default_reasoning_level"] = json!("medium");
        let own = [
            plan,
            mini,
            codexs("gpt-8"),
            codexs("gpt-7"),
            codexs("gpt-6"),
            codexs("codex-auto-review"),
        ];
        let out = catalog(&cfg, &own);
        let models = out["models"].as_array().unwrap();
        let slugs: Vec<&str> = models.iter().map(|m| m["slug"].as_str().unwrap()).collect();
        // Codex's own that nothing answers is left out: it would review approvals with it.
        assert_eq!(
            slugs,
            [
                "big",
                "codex/gpt-6",
                "codex/gpt-9",
                "gpt-7",
                "pinned",
                "plain",
                "smart",
                "helper",
                "gpt-9",
                "gpt-9-mini",
                "gpt-8",
                "gpt-6"
            ]
        );
        let entry = |slug: &str| models.iter().find(|m| m["slug"] == slug).unwrap();
        let window = |slug| {
            let e = entry(slug);
            (
                e["context_window"].as_u64(),
                e["max_context_window"].as_u64(),
            )
        };
        let levels = |slug| -> Vec<&str> {
            let list = entry(slug)["supported_reasoning_levels"]
                .as_array()
                .unwrap();
            list.iter().map(|l| l["effort"].as_str().unwrap()).collect()
        };
        // A model Codex does not know: its fallback metadata, with the window and levels of yours.
        assert_eq!(window("big"), (Some(1000000), Some(1000000)));
        assert_eq!(entry("big")["base_instructions"], INSTRUCTIONS);
        assert_eq!(levels("big"), ["low", "max"]);
        assert_eq!(entry("big")["priority"], -7);
        // One Codex reads with a model of its own keeps that metadata.
        let plan = entry("codex/gpt-9");
        assert_eq!(plan["tool_mode"], "code_mode_only");
        assert_eq!(window("codex/gpt-9"), (Some(300000), Some(872000)));
        assert!(plan["auto_compact_token_limit"].is_null() && plan["upgrade"].is_null());
        // Not listed twice when Codex's own name picks it.
        assert_eq!(plan["visibility"], "hide");
        assert_eq!(entry("codex/gpt-6")["visibility"], "list");
        // An unknown window is assumed, and a pinned effort is the only choice, as the model has it.
        let assumed = Some(crate::config::ASSUMED_CONTEXT);
        assert_eq!(window("pinned").0, assumed);
        assert_eq!(levels("pinned"), ["high"]);
        // No `reasoning` setup: `/model` must ask no `messages` model for an effort.
        assert_eq!(levels("plain"), ["medium"]);
        assert!(levels("smart").is_empty());
        // A name of Codex's own: never more than Codex gives it, and its default effort, which the router maps.
        assert_eq!(window("gpt-9-mini"), (Some(272000), Some(500000)));
        assert_eq!(levels("gpt-9-mini"), ["low"]);
        assert_eq!(entry("gpt-9-mini")["default_reasoning_level"], "medium");
        // By upstream id, and by `models` before a model of yours with the same name.
        assert_eq!(window("gpt-8").0, Some(50000));
        assert_eq!(window("gpt-7").0, Some(50000));
        // A name Codex does not have, only in `models`.
        assert_eq!(window("helper").0, assumed);
        assert_eq!(entry("helper")["visibility"], "hide");
    }

    #[test]
    fn tool_search_is_left_on_only_where_it_reaches_the_model() {
        let cfg = Config::parse(
            r#"{ "sources": { "codex": false },
                 "providers": { "m": { "api": "messages", "baseUrl": "http://x" }, "c": { "api": "chat", "baseUrl": "http://y" },
                                "g": { "api": "gemini", "baseUrl": "http://w" }, "r": { "api": "responses", "baseUrl": "http://z" } },
                 "models": { "m": { "provider": "m", "id": "v/m" }, "c": { "provider": "c", "id": "v/c" },
                             "g": { "provider": "g", "id": "v/g" }, "r": { "provider": "r", "id": "v/r" } },
                 "harnesses": { "codex": { "models": { "gpt-m": "m", "gpt-c": "c", "gpt-g": "g", "gpt-r": "r", "gpt-code": "c" } } } }"#,
        )
        .unwrap();
        let mut own = ["gpt-m", "gpt-c", "gpt-g", "gpt-r", "gpt-code"].map(
            |slug| json!({ "slug": slug, "visibility": "list", "supports_search_tool": true }),
        );
        own[4]["tool_mode"] = json!("code_mode_only");
        let out = catalog(&cfg, &own);
        for (slug, search) in [
            ("gpt-m", false),
            ("gpt-c", false),
            ("gpt-g", false),
            ("gpt-r", true),
            ("gpt-code", true),
        ] {
            let entry = out["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["slug"] == slug);
            assert_eq!(entry.unwrap()["supports_search_tool"], search, "{slug}");
        }
    }

    #[test]
    fn a_name_is_read_with_the_metadata_codex_would_give_it() {
        let own = [json!({ "slug": "gpt-9" }), json!({ "slug": "gpt-9-mini" })];
        let slug = |name| lookup(&own, name).map(|e| e["slug"].as_str().unwrap());
        assert_eq!(slug("gpt-9-mini-2"), Some("gpt-9-mini"));
        assert_eq!(slug("codex/gpt-9"), Some("gpt-9"));
        assert_eq!(slug("provider/p/gpt-9"), None);
        assert_eq!(slug("big"), None);
    }
}
