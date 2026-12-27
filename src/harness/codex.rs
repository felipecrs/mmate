//! Codex (the CLI and the ChatGPT app's engine). It speaks OpenAI Responses, which the router serves at
//! `/v1/responses`, so Codex is pointed at the router with `-c` overrides on its command line: nothing in
//! its own config file changes, and without mmate it runs as before. One of them names a model catalog written
//! for the launch ([ADR 0049](../../docs/adr/0049-codex-reads-a-model-catalog.md)): your models, each with its
//! context window and effort levels, and Codex's own, so `/model` lists them and Codex compacts at the right size.

use super::Check;
use crate::config::{Config, Model, state_dir};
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

/// Sets what Codex takes from the model that answers: its window and its effort levels. `ceiling` is how far a
/// `model_context_window` of yours may widen it.
fn fit(entry: &mut Value, m: &Model, ceiling: Option<u64>) {
    let window = m.context_or_assumed();
    entry["description"] = json!(format!("{} · {}", m.provider, m.id));
    entry["context_window"] = json!(window);
    entry["max_context_window"] = json!(ceiling.unwrap_or(0).max(window));
    // Codex's own threshold is for its own window; without one it compacts at 90% of this one.
    entry["auto_compact_token_limit"] = Value::Null;
    let pinned = m.reasoning.as_ref().is_some_and(|r| r.effort.is_some());
    let levels = m.reasoning.as_ref().map_or(&[][..], |r| &r.levels);
    // With no level listed, `/model` picks `none`, which not every provider takes; a pinned effort replaces any.
    let none = entry["supported_reasoning_levels"]
        .as_array()
        .is_none_or(Vec::is_empty);
    let levels: Vec<&str> = match levels {
        _ if pinned => vec!["medium"],
        [] if none => vec!["medium"],
        levels => levels.iter().map(String::as_str).collect(),
    };
    if !levels.is_empty() {
        if !levels
            .iter()
            .any(|l| entry["default_reasoning_level"] == **l)
        {
            entry["default_reasoning_level"] = Value::Null;
        }
        entry["supported_reasoning_levels"] = levels
            .iter()
            .map(|l| json!({ "effort": l, "description": "" }))
            .collect();
    }
}

/// The catalog: your models, then Codex's own (`own`), which `native` mode and the requests Codex makes for itself
/// still need. A name `harnesses.codex.models` maps gets the window and levels of the model that answers it.
fn catalog(cfg: &Config, own: &[Value]) -> Value {
    let first = -(cfg.models.len() as i64);
    let mut models: Vec<Value> = cfg
        .models
        .iter()
        .zip(first..)
        .map(|((handle, m), priority)| {
            let base = lookup(own, handle);
            let mut entry = base.cloned().unwrap_or_else(unknown);
            // The ChatGPT plan's own models may be widened as far as in Codex without mmate.
            let ceiling = handle
                .starts_with("codex/")
                .then(|| entry["max_context_window"].as_u64())
                .flatten();
            entry["slug"] = json!(handle);
            entry["display_name"] = json!(label(handle, m));
            entry["priority"] = json!(priority);
            entry["visibility"] = json!("list");
            entry["supported_in_api"] = json!(true);
            // Codex would offer to move from a model of yours to one of its own.
            entry["upgrade"] = Value::Null;
            entry["availability_nux"] = Value::Null;
            fit(&mut entry, m, ceiling);
            entry
        })
        .collect();
    for entry in own {
        let Some(slug) = entry["slug"]
            .as_str()
            .filter(|s| !cfg.models.contains_key(*s))
        else {
            continue;
        };
        let mut entry = entry.clone();
        let target = cfg.harnesses.codex.models.get(slug);
        if let Some(m) = target.and_then(|handle| cfg.models.get(handle)) {
            fit(&mut entry, m, None);
        }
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
    let path = state_dir().join("codex-models.json");
    super::write_if_changed(&path, &catalog(cfg, &own).to_string())?;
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
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "messages", "baseUrl": "http://x" } },
                 "models": {
                   "big": { "provider": "p", "id": "v/big", "context": 1000000, "reasoning": { "levels": ["low", "max"] } },
                   "codex/gpt-9": { "provider": "p", "id": "gpt-9", "context": 300000 },
                   "pinned": { "provider": "p", "id": "v/pin", "reasoning": { "levels": ["low", "high"], "effort": "high" } } },
                 "harnesses": { "codex": { "models": { "gpt-9-mini": "pinned" } } } }"#,
        )
        .unwrap();
        let own = [
            json!({ "slug": "gpt-9", "priority": 1, "visibility": "list", "context_window": 272000,
                "max_context_window": 872000, "auto_compact_token_limit": 200000, "tool_mode": "code_mode_only",
                "default_reasoning_level": "low", "upgrade": { "model": "gpt-10" },
                "supported_reasoning_levels": [{ "effort": "low", "description": "Fast" }] }),
            json!({ "slug": "gpt-9-mini", "priority": 2, "context_window": 272000 }),
        ];
        let out = catalog(&cfg, &own);
        let models = out["models"].as_array().unwrap();
        let slugs: Vec<&str> = models.iter().map(|m| m["slug"].as_str().unwrap()).collect();
        assert_eq!(
            slugs,
            ["big", "codex/gpt-9", "pinned", "gpt-9", "gpt-9-mini"]
        );
        let levels = |i: usize| -> Vec<&str> {
            let list = models[i]["supported_reasoning_levels"].as_array().unwrap();
            list.iter().map(|l| l["effort"].as_str().unwrap()).collect()
        };
        // A model Codex does not know: its fallback metadata, with the window and levels of yours.
        let big = &models[0];
        assert_eq!(big["context_window"], 1000000);
        assert_eq!(big["max_context_window"], 1000000);
        assert_eq!(big["base_instructions"], INSTRUCTIONS);
        assert_eq!(
            (levels(0), big["priority"].as_i64()),
            (vec!["low", "max"], Some(-3))
        );
        // One Codex reads with a model of its own keeps that metadata.
        let plan = &models[1];
        assert_eq!(plan["tool_mode"], "code_mode_only");
        assert_eq!(plan["context_window"], 300000);
        assert_eq!(plan["max_context_window"], 872000);
        assert!(plan["auto_compact_token_limit"].is_null() && plan["upgrade"].is_null());
        assert_eq!(plan["default_reasoning_level"], "low");
        assert_eq!(levels(1), ["low"]);
        // An unknown window is assumed, and a pinned effort offers no choice.
        assert_eq!(models[2]["context_window"], crate::config::ASSUMED_CONTEXT);
        assert_eq!(levels(2), ["medium"]);
        // Codex's own are as they were, except a name that another model answers.
        assert_eq!(models[3], own[0]);
        assert_eq!(models[4]["context_window"], crate::config::ASSUMED_CONTEXT);
        assert_eq!(
            models[4]["max_context_window"],
            crate::config::ASSUMED_CONTEXT
        );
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
