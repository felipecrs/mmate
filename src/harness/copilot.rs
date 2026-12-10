//! GitHub Copilot CLI. Its own way to use another model is a `providers.json` of BYOK providers and models
//! (`copilot help providers`; the `COPILOT_PROVIDER_*` variables are marked legacy). mmate writes one for the
//! router, with every model of the config, and names it in `COPILOT_PROVIDERS_CONFIG`, so `/model` lists them
//! and the user's own `~/.copilot/providers.json` is never touched. Without mmate Copilot runs as before.

use super::{Check, Harness, Outcome};
use crate::config::{Config, Model, state_dir};
use crate::harness::claude::shim;
use crate::harness::vscode::label;
use crate::launch;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub struct Copilot;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CopilotSettings {
    /// The model Copilot starts on when you pass none (`--model`). Default: `defaultModel`.
    pub model: Option<String>,
    /// The well-known model Copilot configures its agent for (tools, prompts, limits) for every model
    /// that sets no `family` of its own. Default: each model's family, from its upstream id.
    pub family: Option<String>,
}

impl Harness for Copilot {
    fn name(&self) -> &'static str {
        "copilot"
    }

    fn install(&self, _target: Option<&Path>) -> Vec<Outcome> {
        vec![Outcome {
            target: "copilot shim".into(),
            result: launch::add_shim("copilot").map(|p| format!("shim written ({})", p.display())),
        }]
    }

    fn uninstall(&self, _target: Option<&Path>) -> Vec<Outcome> {
        vec![Outcome {
            target: "copilot shim".into(),
            result: launch::remove_shim("copilot"),
        }]
    }

    fn doctor(&self, cfg: Option<&Config>) -> Vec<Check> {
        let real = launch::find_real("copilot");
        let mut out = vec![Check {
            ok: real.is_some(),
            text: match &real {
                Some(p) => format!("copilot found at {}", p.display()),
                None => "copilot is not on the PATH (install GitHub Copilot CLI)".into(),
            },
        }];
        out.push(Check {
            ok: true,
            text: if launch::shim_wins("copilot") {
                "typing `copilot` runs it under mmate".into()
            } else {
                "`mmate copilot` runs it under mmate (`mmate install copilot` adds a shim for plain `copilot`)".into()
            },
        });
        if let Some(cfg) = cfg {
            out.push(Check {
                ok: !cfg.models.is_empty(),
                text: format!("{} models for Copilot", cfg.models.len()),
            });
        }
        out
    }
}

/// The provider name in the file mmate writes: Copilot names a model `mmate/<handle>`.
const PROVIDER: &str = "mmate";

/// One model of the router as Copilot's `providers.json` describes it. `family` is the tool-wide
/// override, for models that set none of their own.
fn model_entry(handle: &str, m: &Model, family: Option<&String>) -> Value {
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
        "capabilities": { "supports": { "vision": m.vision, "toolCalls": true, "streaming": true } },
    });
    if let Some(c) = m.context {
        entry["maxPromptTokens"] = c.into();
        entry["maxContextWindowTokens"] = c.into();
    }
    if let Some(o) = m.max_output {
        entry["maxOutputTokens"] = o.into();
    }
    entry
}

/// Copilot's `providers.json` for the router: one provider speaking the Anthropic API, and a model for each handle.
fn providers(url: &str, cfg: &Config) -> Value {
    let family = cfg.tools.copilot.family.as_ref();
    json!({
        "providers": [{
            "name": PROVIDER,
            "type": "anthropic",
            "baseUrl": url,
            // The router ignores it: a model's credentials are its provider's. Copilot wants one set.
            "apiKey": "mmate",
        }],
        "models": cfg.models.iter().map(|(h, m)| model_entry(h, m, family)).collect::<Vec<_>>(),
    })
}

/// Writes the file (only when it changed, by rename, since sessions start at the same time) and returns its path.
fn write_providers(url: &str, cfg: &Config) -> Result<PathBuf, String> {
    let path = state_dir().join("copilot-providers.json");
    let text =
        serde_json::to_string_pretty(&providers(url, cfg)).map_err(|e| e.to_string())? + "\n";
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(path);
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::create_dir_all(state_dir()).map_err(|e| e.to_string())?;
    std::fs::write(&temporary, text).map_err(|e| format!("{}: {e}", temporary.display()))?;
    std::fs::rename(&temporary, &path).map_err(|e| format!("{}: {e}", path.display()))?;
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
    if !named && let Some(handle) = cfg.default_for(cfg.tools.copilot.model.as_ref()) {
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
            r#"{{ "sources": {{ "codex": false }}, "tools": {{ "copilot": {copilot} }},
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
        assert_eq!(m["id"], "custom/m");
        assert_eq!(m["provider"], "mmate");
        assert_eq!(m["wireModel"], "custom/m");
        assert_eq!(m["name"], "claude-opus-4-8 · custom/m");
        assert_eq!(m["maxPromptTokens"], 1000);
        assert_eq!(m["maxOutputTokens"], 50);
        assert_eq!(m["capabilities"]["supports"]["vision"], false);
        assert!(models[1].get("maxPromptTokens").is_none());
        assert_eq!(models[1]["name"], "GPT · custom/n");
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
        assert_eq!(a, args(&["--model", "mmate/custom/m", "-p", "hi"]));
        let mut a = args(&["--model=custom/n"]);
        select_model(&mut a, &cfg);
        assert_eq!(a, args(&["--model=mmate/custom/n"]));
        // One GitHub hosts, or already spelled for Copilot, is left alone.
        for keep in [&["--model", "gpt-5.4"][..], &["--model=mmate/custom/m"][..]] {
            let mut a = args(keep);
            select_model(&mut a, &cfg);
            assert_eq!(a, args(keep));
        }
        // None given: the default model, or Copilot's own.
        let mut a = args(&["-p", "hi"]);
        select_model(&mut a, &cfg);
        assert_eq!(a, args(&["--model", "mmate/custom/m", "-p", "hi"]));
        let mut a = args(&["-p", "hi"]);
        select_model(&mut a, &config(r#"{ "model": "o" }"#));
        assert_eq!(a, args(&["--model", "mmate/custom/o", "-p", "hi"]));
    }
}
