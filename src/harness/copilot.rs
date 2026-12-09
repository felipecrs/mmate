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
    /// Model Copilot starts on when you pass none (`--model`): a handle from `models`. Defaults to the first model.
    pub model: Option<String>,
    /// The well-known model Copilot configures its agent for (tools, prompts, limits), whatever model answers.
    /// A Claude model id by default, since Copilot talks to mmate in the Anthropic API.
    pub model_id: Option<String>,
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

/// The well-known model Copilot configures its agent for, when the config names none.
const WELL_KNOWN: &str = "claude-sonnet-4.6";

/// One model of the router as Copilot's `providers.json` describes it.
fn model_entry(handle: &str, m: &Model, well_known: &str) -> Value {
    let mut entry = json!({
        "id": handle,
        "provider": PROVIDER,
        "wireModel": handle,
        "modelId": well_known,
        "name": label(m),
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
fn providers(url: &str, cfg: &Config, well_known: &str) -> Value {
    json!({
        "providers": [{
            "name": PROVIDER,
            "type": "anthropic",
            "baseUrl": url,
            // The router ignores it: a model's credentials are its provider's. Copilot wants one set.
            "apiKey": "mmate",
        }],
        "models": cfg.models.iter().map(|(h, m)| model_entry(h, m, well_known)).collect::<Vec<_>>(),
    })
}

/// Writes the file (only when it changed, by rename, since sessions start at the same time) and returns its path.
fn write_providers(url: &str, cfg: &Config, well_known: &str) -> Result<PathBuf, String> {
    let path = state_dir().join("copilot-providers.json");
    let text = serde_json::to_string_pretty(&providers(url, cfg, well_known))
        .map_err(|e| e.to_string())?
        + "\n";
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
    if !named && let Some(handle) = launch::default_model(cfg, &cfg.harnesses.copilot.model) {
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
        let well_known = cfg
            .harnesses
            .copilot
            .model_id
            .as_deref()
            .unwrap_or(WELL_KNOWN);
        match write_providers(&url, &cfg, well_known) {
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

    fn config() -> Config {
        Config::parse(
            // No Codex login, so a machine that has one does not add models.
            r#"{ "harnesses": { "codex": { "login": false } },
                "custom": { "providers": { "p": { "format": "anthropic", "baseUrl": "http://x" } }, "models": {
                "m": { "provider": "p", "id": "x", "context": 1000, "maxOutput": 50, "vision": false },
                "n": { "provider": "p", "id": "y" } } } }"#,
        )
        .unwrap()
    }

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn copilot_gets_a_model_for_every_handle_with_its_limits() {
        let file = providers("http://r", &config(), "claude-sonnet-4.6");
        assert_eq!(file["providers"][0]["name"], "mmate");
        assert_eq!(file["providers"][0]["type"], "anthropic");
        assert_eq!(file["providers"][0]["baseUrl"], "http://r");
        let models = file["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        let m = &models[0];
        assert_eq!(m["id"], "custom/m");
        assert_eq!(m["provider"], "mmate");
        assert_eq!(m["wireModel"], "custom/m");
        assert_eq!(m["modelId"], "claude-sonnet-4.6");
        assert_eq!(m["name"], "x (p)");
        assert_eq!(m["maxPromptTokens"], 1000);
        assert_eq!(m["maxOutputTokens"], 50);
        assert_eq!(m["capabilities"]["supports"]["vision"], false);
        assert!(models[1].get("maxPromptTokens").is_none());
    }

    #[test]
    fn the_model_is_named_to_copilot_by_its_provider_and_handle() {
        let cfg = config();
        // An alias or a handle of ours, in either spelling of the flag.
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
        // None given: the first model.
        let mut a = args(&["-p", "hi"]);
        select_model(&mut a, &cfg);
        assert_eq!(a, args(&["--model", "mmate/custom/m", "-p", "hi"]));
    }
}
