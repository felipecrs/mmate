//! Codex (the CLI and the ChatGPT app's engine). It speaks OpenAI Responses, which the router serves at
//! `/v1/responses`, so Codex is pointed at the router with `-c` overrides on its command line: nothing in
//! its own config file changes, and without mmate it runs as before.

use super::Check;
use crate::harness::claude::shim;
use crate::launch;
use schemars::JsonSchema;
use serde::Deserialize;
use std::ffi::OsString;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CodexSettings {
    /// The model Codex starts on when you pass none (`-m`). Default: `defaultModel`.
    pub model: Option<String>,
    /// A model Codex asks for on its own (its own picker, `-m gpt-5.5`) -> the model that answers
    /// for it. Names not listed here are looked up as they are.
    #[serde(default)]
    pub models: std::collections::BTreeMap<String, String>,
}

/// Whether Codex is installed: it needs nothing else, since `mmate codex` points it at the router.
pub fn doctor() -> Check {
    match launch::find_real("codex") {
        Some(p) => Check::ok(format!("codex: {}", p.display())),
        None => Check::info("Codex is not installed (no codex on the PATH)"),
    }
}

/// `-c key=value` pairs that point Codex at the router. Values are TOML.
fn overrides(url: &str, model: Option<&str>) -> Vec<OsString> {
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
    let (real, router) = launch::start("codex");
    let mut command = launch::command(&real);
    if let Some((cfg, url)) = router {
        // In native mode Codex keeps the model it chose: the router sends it to Codex's own login.
        let model = if names_a_model(&rest)
            || crate::mode::at_launch("codex") == crate::mode::Mode::Native
        {
            None
        } else {
            cfg.default_for(cfg.harnesses.codex.model.as_ref())
                .map(String::from)
        };
        command.args(overrides(&url, model.as_deref()));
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
        let args: Vec<String> = overrides("http://127.0.0.1:1", Some("m"))
            .iter()
            .map(|a| a.to_string_lossy().into())
            .collect();
        assert!(
            args.contains(&"model_providers.mmate.base_url=\"http://127.0.0.1:1/v1\"".to_string())
        );
        assert!(args.contains(&"model=\"m\"".to_string()));
        assert_eq!(args.iter().filter(|a| *a == "-c").count(), 7);
        assert!(names_a_model(&["-m".into(), "x".into()]));
        assert!(!names_a_model(&["exec".into(), "hi".into()]));
    }
}
