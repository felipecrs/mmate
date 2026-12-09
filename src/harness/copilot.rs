//! GitHub Copilot CLI. Its own way to use another model is `COPILOT_PROVIDER_*` environment variables
//! (`copilot help providers-env`), so it is pointed at the router that way, as the Anthropic API the router
//! serves, and nothing in its own settings changes. Without mmate it runs as before.

use super::{Check, Harness, Outcome};
use crate::config::{Config, Model};
use crate::harness::claude::shim;
use crate::launch;
use schemars::JsonSchema;
use serde::Deserialize;
use std::ffi::OsString;
use std::path::Path;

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

fn names_a_model(args: &[OsString]) -> bool {
    args.iter().any(|a| {
        let t = a.to_string_lossy();
        t == "--model" || t.starts_with("--model=")
    })
}

/// The model the arguments name (`--model X`), when it is a configured handle.
fn requested<'a>(args: &[OsString], cfg: &'a Config) -> Option<(&'a str, &'a Model)> {
    let mut it = args.iter().filter_map(|a| a.to_str());
    while let Some(a) = it.next() {
        let value = a
            .strip_prefix("--model=")
            .or_else(|| (a == "--model").then(|| it.next()).flatten());
        if let Some(v) = value {
            return cfg
                .canonical(v)
                .and_then(|k| cfg.models.get_key_value(k))
                .map(|(k, m)| (k.as_str(), m));
        }
    }
    None
}

/// The `COPILOT_PROVIDER_*` variables that point Copilot at the router for one model.
fn environment(
    url: &str,
    handle: &str,
    model: Option<&Model>,
    well_known: &str,
) -> Vec<(String, String)> {
    let mut env = vec![
        ("COPILOT_PROVIDER_TYPE".to_string(), "anthropic".to_string()),
        ("COPILOT_PROVIDER_BASE_URL".into(), url.into()),
        // The router ignores it: a model's credentials are its provider's. Copilot wants one set.
        ("COPILOT_PROVIDER_API_KEY".into(), "mmate".into()),
        ("COPILOT_PROVIDER_WIRE_MODEL".into(), handle.into()),
        ("COPILOT_PROVIDER_MODEL_ID".into(), well_known.into()),
    ];
    if let Some(m) = model {
        if let Some(c) = m.context {
            env.push(("COPILOT_PROVIDER_MAX_PROMPT_TOKENS".into(), c.to_string()));
        }
        if let Some(o) = m.max_output {
            env.push(("COPILOT_PROVIDER_MAX_OUTPUT_TOKENS".into(), o.to_string()));
        }
        env.push(("COPILOT_PROVIDER_VISION".into(), m.vision.to_string()));
    }
    env
}

/// Never returns: runs the real Copilot CLI with its requests going to the router.
pub fn run(rest: Vec<OsString>) -> ! {
    let (real, router) = launch::start("copilot");
    let mut command = launch::command(&real);
    if let Some((cfg, url)) = router {
        let (handle, model) = match requested(&rest, &cfg) {
            Some((h, m)) => (Some(h.to_string()), Some(m)),
            None if names_a_model(&rest) => (None, None),
            None => {
                let h = launch::default_model(&cfg, &cfg.harnesses.copilot.model);
                let m = h.as_deref().and_then(|h| cfg.models.get(h));
                (h, m)
            }
        };
        if let Some(handle) = handle {
            let well_known = cfg
                .harnesses
                .copilot
                .model_id
                .as_deref()
                .unwrap_or("claude-sonnet-4.6");
            command.envs(environment(&url, &handle, model, well_known));
            if !names_a_model(&rest) {
                command.args(["--model", &handle]);
            }
        }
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
    fn copilot_is_pointed_at_the_router_with_the_models_limits() {
        let cfg = Config::parse(
            r#"{ "custom": { "providers": { "p": { "format": "anthropic", "baseUrl": "http://x" } }, "models": { "m": { "provider": "p", "id": "x", "context": 1000, "maxOutput": 50, "vision": false } } } }"#,
        )
        .unwrap();
        let (h, m) = requested(&["--model".into(), "m".into()], &cfg).unwrap();
        let env: std::collections::HashMap<_, _> =
            environment("http://r", h, Some(m), "claude-sonnet-4.6")
                .into_iter()
                .collect();
        assert_eq!(env["COPILOT_PROVIDER_TYPE"], "anthropic");
        assert_eq!(env["COPILOT_PROVIDER_WIRE_MODEL"], "custom/m");
        assert_eq!(env["COPILOT_PROVIDER_MAX_PROMPT_TOKENS"], "1000");
        assert_eq!(env["COPILOT_PROVIDER_VISION"], "false");
        assert!(requested(&["--model=other".into()], &cfg).is_none());
        assert!(names_a_model(&["--model=other".into()]));
    }
}
