//! Codex (the CLI and the ChatGPT app's engine). It speaks OpenAI Responses, which the router serves at
//! `/v1/responses`, so Codex is pointed at the router with `-c` overrides on its command line: nothing in
//! its own config file changes, and without modmate it runs as before.

use super::{Check, Harness, Outcome};
use crate::config::{Config, default_config_path};
use crate::harness::claude::shim;
use crate::launch;
use schemars::JsonSchema;
use serde::Deserialize;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

pub struct Codex;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodexSettings {
    /// Model Codex starts on when you pass none (`-m`): a handle from `models`. Defaults to the first model.
    pub model: Option<String>,
}

impl Harness for Codex {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn install(&self, _target: Option<&Path>) -> Vec<Outcome> {
        vec![Outcome {
            target: "codex shim".into(),
            result: launch::add_shim("codex").map(|p| format!("shim written ({})", p.display())),
        }]
    }

    fn uninstall(&self, _target: Option<&Path>) -> Vec<Outcome> {
        vec![Outcome {
            target: "codex shim".into(),
            result: launch::remove_shim("codex"),
        }]
    }

    fn doctor(&self, cfg: Option<&Config>) -> Vec<Check> {
        let mut out = vec![];
        let real = launch::find_real("codex");
        out.push(Check {
            ok: real.is_some(),
            text: match &real {
                Some(p) => format!("codex found at {}", p.display()),
                None => "codex is not on the PATH (install the Codex CLI)".into(),
            },
        });
        out.push(Check { ok: true, text: if launch::shim_wins("codex") { "typing `codex` runs it under modmate".into() } else { "`modmate codex` runs it under modmate (`modmate install codex` adds a shim for plain `codex`)".into() } });
        if let Some(cfg) = cfg {
            out.push(Check {
                ok: !cfg.models.is_empty(),
                text: format!("{} models for Codex", cfg.models.len()),
            });
        }
        out
    }
}

/// `-c key=value` pairs that point Codex at the router. Values are TOML.
fn overrides(url: &str, model: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<String> = [
        "model_provider=\"modmate\"".to_string(),
        "model_providers.modmate.name=\"modmate\"".into(),
        format!("model_providers.modmate.base_url=\"{url}/v1\""),
        "model_providers.modmate.wire_api=\"responses\"".into(),
        "model_providers.modmate.supports_websockets=false".into(),
        "model_providers.modmate.requires_openai_auth=false".into(),
    ]
    .into();
    if let Some(m) = model {
        args.push(format!("model=\"{m}\""));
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

/// Never returns: runs the real Codex with its requests going to the router.
pub fn run(rest: Vec<OsString>) -> ! {
    let Some(real) = launch::find_real("codex") else {
        eprintln!("modmate: codex is not on the PATH (set MODMATE_REAL_CODEX to its path)");
        std::process::exit(127)
    };
    let mut command = Command::new(&real);
    if !launch::bypassed() {
        let cfg = Config::load(&default_config_path()).unwrap_or_else(|e| {
            eprintln!("modmate: cannot load the config: {e}");
            std::process::exit(78)
        });
        let url = shim::shared_router(&cfg).unwrap_or_else(|e| {
            eprintln!("modmate: {e}");
            std::process::exit(78)
        });
        shim::register(url.trim_start_matches("http://"));
        let model = if names_a_model(&rest) {
            None
        } else {
            cfg.harnesses
                .codex
                .model
                .clone()
                .or_else(|| cfg.models.keys().next().cloned())
        };
        command.args(overrides(&url, model.as_deref()));
        if let Some(bin) = shim::recorded_bin() {
            command.env("MODMATE_BIN", bin);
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
        let args: Vec<String> = overrides("http://127.0.0.1:1", Some("m"))
            .iter()
            .map(|a| a.to_string_lossy().into())
            .collect();
        assert!(
            args.contains(
                &"model_providers.modmate.base_url=\"http://127.0.0.1:1/v1\"".to_string()
            )
        );
        assert!(args.contains(&"model=\"m\"".to_string()));
        assert_eq!(args.iter().filter(|a| *a == "-c").count(), 7);
        assert!(names_a_model(&["-m".into(), "x".into()]));
        assert!(!names_a_model(&["exec".into(), "hi".into()]));
    }
}
