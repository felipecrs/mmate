//! GitHub Copilot CLI. Its own way to use another model is a `providers.json` of BYOK providers and models
//! (`copilot help providers`; the `COPILOT_PROVIDER_*` variables are marked legacy). mmate writes one for the
//! router, with every model of the config, and names it in `COPILOT_PROVIDERS_CONFIG`, so `/model` lists them
//! and the user's own `~/.copilot/providers.json` is never touched. Without mmate Copilot runs as before.

use super::Check;
use crate::config::{Api, Config, Model, state_dir};
use crate::harness::claude::shim;
use crate::harness::vscode::label;
use crate::launch;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::PathBuf;

pub use crate::options::CopilotSettings;

/// Whether Copilot CLI is installed: it needs nothing else, since `mmate copilot` points it at the router.
pub fn doctor() -> Check {
    match launch::find_real("copilot") {
        Some(p) => Check::ok(format!("copilot: {}", p.display())),
        None => Check::info("GitHub Copilot CLI is not installed (no copilot on the PATH)"),
    }
}

/// The provider name in the file mmate writes: Copilot names a model `mmate/<handle>`.
const PROVIDER: &str = "mmate";

/// The effort names Copilot 1.0.129 sends an `anthropic` provider as they are. It also knows `minimal`, which it
/// sends as `high`, and `none`, which turns thinking off and names no effort.
const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// One model of the router as Copilot's `providers.json` describes it. `family` is the tool-wide
/// override, for models that set none of their own.
fn model_entry(handle: &str, m: &Model, api: Api, family: Option<&String>) -> Value {
    let family = m
        .family
        .as_ref()
        .or(family)
        .cloned()
        .unwrap_or_else(|| m.family());
    let mut entry = json!({
        "id": handle,
        "provider": PROVIDER,
        "wireModel": handle,
        "modelId": family,
        "name": label(handle, m),
        // Takes images, itself or through its `imageModel`: Copilot leaves one a tool returned out of the request for a
        // model that says it takes none.
        "capabilities": { "supports": { "vision": m.vision || m.image_model.is_some(), "toolCalls": true, "streaming": true } },
    });
    let c = m.context_or_assumed();
    entry["maxPromptTokens"] = c.into();
    entry["maxContextWindowTokens"] = c.into();
    if let Some(o) = m.max_output {
        entry["maxOutputTokens"] = o.into();
    }
    // Copilot goes by the family and the provider by the id, so neither may name a Claude before 4.6: it has no
    // adaptive thinking, and Copilot's choice for one is a thinking budget. On `messages` one of the two has to name a
    // later Claude, as the keys send adaptive thinking, which another model there may refuse (ADR 0018).
    let oldest = [&m.id, &family]
        .into_iter()
        .filter_map(|name| crate::upstream::claude_version(name))
        .min();
    let adaptive = oldest.map_or(api != Api::Messages, |v| v >= (4, 6));
    // A pinned effort is sent whatever Copilot asks for, so there is nothing to choose.
    if let Some(r) = m
        .reasoning
        .as_ref()
        .filter(|r| r.effort.is_none() && adaptive)
    {
        let levels: Vec<&str> = r
            .levels
            .iter()
            .map(String::as_str)
            .filter(|l| EFFORTS.contains(l))
            .collect();
        if !levels.is_empty() {
            let supports = &mut entry["capabilities"]["supports"];
            supports["reasoning_effort"] = json!(levels);
            // Else a model Copilot does not know gets the choice as a thinking budget, which the router does not
            // turn into an effort for a `chat`, `responses` or `gemini` provider.
            supports["adaptive_thinking"] = json!("optional");
        }
    }
    entry
}

/// Copilot's `providers.json` for the router: one provider speaking the Anthropic API, and a model for each handle.
fn providers(url: &str, cfg: &Config) -> Value {
    let family = cfg.harnesses.copilot.family.as_ref();
    json!({
        "providers": [{
            "name": PROVIDER,
            "type": "anthropic",
            "baseUrl": url,
            // The router ignores it: a model's credentials are its provider's. Copilot wants one set.
            "apiKey": "mmate",
        }],
        "models": cfg.models.iter().map(|(h, m)| model_entry(h, m, cfg.providers[&m.provider].api, family)).collect::<Vec<_>>(),
    })
}

/// Writes the file and returns its path.
fn write_providers(url: &str, cfg: &Config) -> Result<PathBuf, String> {
    let path = state_dir().join("copilot-providers.json");
    let text =
        serde_json::to_string_pretty(&providers(url, cfg)).map_err(|e| e.to_string())? + "\n";
    super::write_if_changed(&path, &text)?;
    Ok(path)
}

/// Names the model for Copilot as `mmate/<handle>`: a `--model` of the caller's that is one of ours (a handle or
/// its alias) is rewritten, one that is not (a model GitHub hosts) is left alone, and with none the default is
/// added.
fn select_model(args: &mut Vec<OsString>, cfg: &Config) {
    let ours = |value: &str| {
        cfg.canonical(value)
            .and_then(|k| cfg.models.get_key_value(k))
            .map(|(handle, _)| format!("{PROVIDER}/{handle}"))
    };
    let mut named = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].to_string_lossy().into_owned();
        if let Some(value) = arg.strip_prefix("--model=") {
            named = true;
            if let Some(model) = ours(value) {
                args[i] = format!("--model={model}").into();
            }
        } else if arg == "--model" {
            named = true;
            i += 1;
            if let Some(model) = args.get(i).and_then(|v| v.to_str()).and_then(ours) {
                args[i] = model.into();
            }
        }
        i += 1;
    }
    if !named && let Some(handle) = cfg.default_for(cfg.harnesses.copilot.model.as_ref()) {
        args.splice(
            0..0,
            ["--model".into(), format!("{PROVIDER}/{handle}").into()],
        );
    }
}

/// Never returns: runs the real Copilot CLI with its requests going to the router.
pub fn run(mut args: Vec<OsString>) -> ! {
    let (real, router) = launch::start("copilot");
    let mut command = launch::command(&real);
    if let Some((cfg, url)) = router {
        match write_providers(&url, &cfg) {
            Ok(path) => command.env("COPILOT_PROVIDERS_CONFIG", path),
            Err(e) => {
                eprintln!("mmate: cannot write Copilot's providers file: {e}");
                std::process::exit(78)
            }
        };
        select_model(&mut args, &cfg);
        if let Some(bin) = shim::recorded_bin() {
            command.env("MMATE_BIN", bin);
        }
    }
    command.args(args);
    shim::supervise(command, &real)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(copilot: &str) -> Config {
        Config::parse(&format!(
            // No Codex login, so a machine that has one does not add models.
            r#"{{ "sources": {{ "codex": false }}, "harnesses": {{ "copilot": {copilot} }},
                "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://x" }} }}, "models": {{
                "m": {{ "provider": "p", "id": "vendor/claude-opus-4-8", "context": 1000, "maxOutput": 50, "vision": false }},
                "n": {{ "provider": "p", "id": "gpt-5.4", "name": "GPT" }},
                "o": {{ "provider": "p", "id": "glm-5", "family": "claude-sonnet-4.6" }} }} }}"#
        ))
        .unwrap()
    }

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn copilot_gets_a_model_for_every_handle_with_its_limits() {
        let file = providers("http://r", &config("{}"));
        assert_eq!(file["providers"][0]["name"], "mmate");
        assert_eq!(file["providers"][0]["type"], "anthropic");
        assert_eq!(file["providers"][0]["baseUrl"], "http://r");
        let models = file["models"].as_array().unwrap();
        assert_eq!(models.len(), 3);
        let m = &models[0];
        assert_eq!(m["id"], "m");
        assert_eq!(m["provider"], "mmate");
        assert_eq!(m["wireModel"], "m");
        assert_eq!(m["name"], "claude-opus-4-8 · m");
        assert_eq!(m["maxPromptTokens"], 1000);
        assert_eq!(m["maxOutputTokens"], 50);
        assert_eq!(m["capabilities"]["supports"]["vision"], false);
        assert_eq!(models[1]["maxPromptTokens"], crate::config::ASSUMED_CONTEXT);
        assert_eq!(models[1]["name"], "GPT · n");
    }

    #[test]
    fn a_model_with_an_image_model_takes_images() {
        let cfg = config("{}");
        let mut blind = cfg.models["m"].clone();
        blind.image_model = Some("n".into());
        let entry = model_entry("m", &blind, Api::Messages, None);
        assert_eq!(entry["capabilities"]["supports"]["vision"], true);
    }

    #[test]
    fn copilot_offers_the_levels_of_a_model_that_it_can_send() {
        let cfg = Config::parse(
            r#"{ "sources": { "codex": false }, "providers": {
                "p": { "api": "chat", "baseUrl": "http://x" }, "q": { "api": "messages", "baseUrl": "http://x" } }, "models": {
                "a": { "provider": "p", "id": "glm-5", "reasoning": { "levels": ["none", "minimal", "low", "high", "max", "ultra"] } },
                "b": { "provider": "p", "id": "glm-5", "reasoning": { "levels": ["low", "high"], "effort": "high" } },
                "c": { "provider": "p", "id": "glm-5", "reasoning": { "levels": ["minimal"] } },
                "d": { "provider": "p", "id": "glm-5" },
                "e": { "provider": "p", "id": "us.anthropic.claude-opus-4-5-20251101-v1:0", "reasoning": { "levels": ["low", "high"] } },
                "f": { "provider": "p", "id": "glm-5", "family": "claude-sonnet-4.5", "reasoning": { "levels": ["low", "high"] } },
                "g": { "provider": "q", "id": "kimi-k2", "reasoning": { "levels": ["low", "high"] } },
                "h": { "provider": "q", "id": "claude-sonnet-4-6", "reasoning": { "levels": ["low", "high"] } },
                "i": { "provider": "q", "id": "my-deployment", "family": "claude-opus-4.8", "reasoning": { "levels": ["low", "high"] } } } }"#,
        )
        .unwrap();
        let file = providers("http://r", &cfg);
        let supports = |i: usize| file["models"][i]["capabilities"]["supports"].clone();
        assert_eq!(
            supports(0)["reasoning_effort"],
            json!(["low", "high", "max"])
        );
        assert_eq!(supports(0)["adaptive_thinking"], "optional");
        assert_eq!(supports(7)["reasoning_effort"], json!(["low", "high"]));
        // The others: a pinned effort, no level Copilot can send, none listed, a Claude before 4.6 by its id or its
        // family, and on `messages` a model that is no Claude.
        let offered: Vec<&str> = file["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| !m["capabilities"]["supports"]["adaptive_thinking"].is_null())
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(offered, ["a", "h", "i"]);
    }

    #[test]
    fn each_model_answers_as_its_own_family() {
        let family = |copilot: &str| -> Vec<String> {
            providers("http://r", &config(copilot))["models"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["modelId"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(
            family("{}"),
            ["claude-opus-4.8", "gpt-5.4", "claude-sonnet-4.6"]
        );
        // The tool-wide family is for models that set none of their own.
        assert_eq!(
            family(r#"{ "family": "gpt-5.5" }"#),
            ["gpt-5.5", "gpt-5.5", "claude-sonnet-4.6"]
        );
    }

    #[test]
    fn the_model_is_named_to_copilot_by_its_provider_and_handle() {
        let cfg = config("{}");
        // A short name or a model of ours, in either spelling of the flag.
        let mut a = args(&["--model", "m", "-p", "hi"]);
        select_model(&mut a, &cfg);
        assert_eq!(a, args(&["--model", "mmate/m", "-p", "hi"]));
        let mut a = args(&["--model=n"]);
        select_model(&mut a, &cfg);
        assert_eq!(a, args(&["--model=mmate/n"]));
        // One GitHub hosts, or already spelled for Copilot, is left alone.
        for keep in [&["--model", "gpt-5.4"][..], &["--model=mmate/m"][..]] {
            let mut a = args(keep);
            select_model(&mut a, &cfg);
            assert_eq!(a, args(keep));
        }
        // None given: the default model, or Copilot's own.
        let mut a = args(&["-p", "hi"]);
        select_model(&mut a, &cfg);
        assert_eq!(a, args(&["--model", "mmate/m", "-p", "hi"]));
        let mut a = args(&["-p", "hi"]);
        select_model(&mut a, &config(r#"{ "model": "o" }"#));
        assert_eq!(a, args(&["--model", "mmate/o", "-p", "hi"]));
    }
}
