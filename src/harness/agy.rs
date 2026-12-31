//! Antigravity CLI (`agy`). In its API-key mode it takes the Gemini API's key and base URL from the environment and
//! custom models from its settings, which `--settings` adds for one session: mmate gives it the router and a custom
//! model for each model of the config, and never writes to `~/.gemini`. In `native` mode `agy` runs untouched, on its
//! Google sign-in (ADR 0051).

use super::Check;
use crate::config::{Api, Config, Model, state_dir};
use crate::harness::claude::shim;
use crate::harness::vscode::label;
use crate::launch;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::PathBuf;

pub use crate::options::AgySettings;

/// Whether `agy` is installed: it needs nothing else, since `mmate agy` points it at the router.
pub fn doctor() -> Check {
    match launch::find_real("agy") {
        Some(p) => Check::ok(format!("agy: {}", p.display())),
        None => Check::info("Antigravity CLI is not installed (no agy on the PATH)"),
    }
}

/// Subcommands that ask no model: they run as they are.
const UNTOUCHED: [&str; 15] = [
    "agent",
    "agents",
    "changelog",
    "help",
    "install",
    "login",
    "logout",
    "mcp",
    "mic-serve",
    "plugin",
    "plugins",
    "remote-control",
    "server",
    "update",
    "usage",
];

/// What takes `agy` off the key and URL it is given: its Google Cloud sign-in, or its Gemini library's other key and
/// backends.
const UNSET: [&str; 4] = [
    "AGY_ADC_AUTH",
    "GOOGLE_API_KEY",
    "GOOGLE_GENAI_USE_ENTERPRISE",
    "GOOGLE_GENAI_USE_VERTEXAI",
];

/// A model's name as `agy` puts it in a request's path. Its Gemini library refuses a space and the like there
/// (`validateURLPathParameter` of go-genai), so those go as `%XX`, which the router reads back. `None` for a name it
/// refuses escaped too.
fn path_name(handle: &str) -> Option<String> {
    let escaped = |c: char| match c {
        '\x01'..=' ' | '\x7f' | '&' | '{' | '}' => format!("%{:02X}", u32::from(c)),
        c => c.to_string(),
    };
    (!handle.contains(['?', '#', '\\', '%', '\0'])).then(|| handle.chars().map(escaped).collect())
}

/// One model of the router as a custom model of `agy`'s, asked for as `name`.
fn custom_model(cfg: &Config, handle: &str, name: &str, m: &Model) -> Value {
    // Only a Messages provider takes a PDF as it is.
    let pdf = cfg
        .providers
        .get(&m.provider)
        .is_some_and(|p| p.api == Api::Messages);
    json!({
        "modelName": format!("gemini-api://{name}"),
        "label": label(handle, m),
        "maxTokens": m.context_or_assumed(),
        // Tools are declared as functions, and calls read from `functionCall` parts.
        "toolFormatterType": "TOOL_FORMATTER_TYPE_NONE",
        "modelFeatures": {
            "supportsImages": m.vision || m.image_model.is_some(),
            "supportsPdf": pdf,
            "supportsVideo": false,
            "supportsAudio": false,
            "supportsToolCalls": true,
            "supportsThinking": true,
        },
    })
}

/// The caller's `--settings`, with the Gemini API as the model provider and a custom model for each of ours.
fn settings(cfg: &Config, mut theirs: Value) -> Result<Value, String> {
    let config = &theirs["customModelsConfig"];
    if [config, &config["customModels"]]
        .iter()
        .any(|v| !v.is_null() && !v.is_object())
    {
        return Err("`customModelsConfig` of --settings is not a JSON object".into());
    }
    theirs["modelProvider"] = json!("gemini");
    let models = &mut theirs["customModelsConfig"]["customModels"];
    for (handle, m) in &cfg.models {
        match path_name(handle) {
            Some(name) => models[handle] = custom_model(cfg, handle, &name, m),
            None => eprintln!(
                "mmate: agy cannot ask for a model named `{handle}`: rename it to use it there"
            ),
        }
    }
    Ok(theirs)
}

/// A `--settings` value: a JSON object, inline or in a file.
fn read_settings(value: &str) -> Result<Value, String> {
    let text = match value.trim_start().starts_with('{') {
        true => value.to_string(),
        false => std::fs::read_to_string(value)
            .map_err(|e| format!("cannot read --settings {value}: {e}"))?,
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| format!("--settings {value} is not a JSON object"))
}

/// The value of `arg` when it is the flag `name`, as Go reads one: one dash or two, the value after `=` or next.
fn flag<'a>(arg: &'a str, name: &str) -> Option<Option<&'a str>> {
    let rest = arg.strip_prefix('-')?;
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    match rest.split_once('=') {
        Some((n, value)) => (n == name).then_some(Some(value)),
        None => (rest == name).then_some(None),
    }
}

/// The arguments `agy` runs with: its own server, the settings written to `file`, a model when none is named, and
/// then the caller's.
fn arguments(args: Vec<OsString>, cfg: &Config, file: PathBuf) -> Result<Vec<OsString>, String> {
    let mut rest: Vec<OsString> = vec![];
    let mut theirs = json!({});
    let mut named = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy().into_owned();
        if text == "--" {
            rest.push(arg);
            rest.extend(args.by_ref());
            break;
        }
        if let Some(value) = flag(&text, "settings") {
            let value = match value {
                Some(value) => value.to_string(),
                None => args
                    .next()
                    .ok_or("--settings needs a value")?
                    .to_string_lossy()
                    .into_owned(),
            };
            theirs = read_settings(&value)?;
            continue;
        }
        if flag(&text, "server").is_some() {
            return Err(
                "--server attaches to a shared agy server, which mmate cannot point at its router: leave it out"
                    .into(),
            );
        }
        named |= flag(&text, "model").is_some();
        rest.push(arg);
    }
    // A file, not the argument itself: every model of the config can be more than a command line holds.
    // shortcut: two sessions started at once with different `--settings` share the file; name it by its content then.
    let written = settings(cfg, theirs)?.to_string();
    super::write_if_changed(&file, &written)?;
    // Its own server: a shared one has another session's settings, and may be signed in to Google.
    let mut out: Vec<OsString> = vec!["--no-server".into(), "--settings".into(), file.into()];
    // One `agy` cannot ask for is not in its settings, so it picks its own, which the router answers with this one.
    if !named
        && let Some(handle) = cfg.default_for(cfg.harnesses.agy.model.as_ref())
        && path_name(handle).is_some()
    {
        out.extend(["--model".into(), handle.into()]);
    }
    out.extend(rest);
    Ok(out)
}

/// Never returns: runs the real `agy` with its requests going to the router.
pub fn run(mut args: Vec<OsString>) -> ! {
    let (real, router) = launch::start("agy");
    let mut command = launch::command(&real);
    let asks_no_model = args
        .first()
        .is_some_and(|a| UNTOUCHED.iter().any(|s| a == s));
    if let Some((cfg, url)) = router.filter(|_| !asks_no_model) {
        args = arguments(args, &cfg, state_dir().join("agy-settings.json")).unwrap_or_else(|e| {
            eprintln!("mmate: {e}");
            std::process::exit(78)
        });
        for name in UNSET {
            command.env_remove(name);
        }
        // The router ignores the key: a model's credentials are its provider's. `agy` wants one set.
        command
            .env("GEMINI_API_KEY", "mmate")
            .env("GOOGLE_GEMINI_BASE_URL", url);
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

    fn config(agy: &str) -> Config {
        Config::parse(&format!(
            // No Codex login, so a machine that has one does not add models.
            r#"{{ "sources": {{ "codex": false }}, "harnesses": {{ "agy": {agy} }},
                "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://x" }},
                               "c": {{ "api": "chat", "baseUrl": "http://x" }} }}, "models": {{
                "m": {{ "provider": "p", "id": "claude-opus-4-8", "context": 1000, "vision": true }},
                "n": {{ "provider": "c", "id": "glm-5", "name": "GLM", "vision": false }},
                "q?": {{ "provider": "c", "id": "glm-5" }} }} }}"#
        ))
        .unwrap()
    }

    #[test]
    fn agy_gets_the_gemini_api_and_a_custom_model_for_each_model() {
        let theirs = json!({ "theme": "dark", "modelProvider": "antigravity",
            "customModelsConfig": { "customModels": { "mine": { "modelName": "x" } } } });
        let s = settings(&config("{}"), theirs).unwrap();
        assert_eq!(s["theme"], "dark");
        assert_eq!(s["modelProvider"], "gemini");
        let models = &s["customModelsConfig"]["customModels"];
        assert_eq!(models["mine"]["modelName"], "x");
        assert_eq!(models["m"]["modelName"], "gemini-api://m");
        assert_eq!(models["m"]["maxTokens"], 1000);
        assert_eq!(models["m"]["modelFeatures"]["supportsImages"], true);
        assert_eq!(models["m"]["modelFeatures"]["supportsPdf"], true);
        assert_eq!(models["n"]["label"], "GLM · n");
        assert_eq!(models["n"]["modelFeatures"]["supportsImages"], false);
        assert_eq!(models["n"]["modelFeatures"]["supportsPdf"], false);
        assert_eq!(
            path_name("provider/p/a b&{ü}:free").unwrap(),
            "provider/p/a%20b%26%7Bü%7D:free"
        );
        assert_eq!(path_name("what?"), None);
        assert!(settings(&config("{}"), json!({ "customModelsConfig": 1 })).is_err());
    }

    #[test]
    fn the_callers_arguments_come_after_its_own_server_settings_and_model() {
        let dir = std::env::temp_dir().join(format!("mmate-agy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        let run = |args: &[&str], agy: &str| {
            let args = args.iter().map(OsString::from).collect();
            arguments(args, &config(agy), file.clone()).map(|out| {
                out.iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
            })
        };
        let ours = |rest: &[&str]| {
            let start = ["--no-server", "--settings", file.to_str().unwrap()];
            start
                .iter()
                .chain(rest)
                .map(|s| s.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            run(&["-p", "hi"], "{}").unwrap(),
            ours(&["--model", "m", "-p", "hi"])
        );
        assert_eq!(
            run(&["-p", "hi"], r#"{ "model": "n" }"#).unwrap(),
            ours(&["--model", "n", "-p", "hi"])
        );
        assert_eq!(
            run(&["-p", "hi"], r#"{ "model": "q?" }"#).unwrap(),
            ours(&["-p", "hi"])
        );
        for named in [&["--model", "n"][..], &["-model=gemini-4-neon"][..]] {
            assert_eq!(run(named, "{}").unwrap(), ours(named));
        }
        // The caller's settings are merged, not given twice.
        let merged = run(&[r#"--settings={"theme":"dark"}"#, "--model", "n"], "{}").unwrap();
        assert_eq!(merged, ours(&["--model", "n"]));
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            (&written["theme"], &written["modelProvider"]),
            (&json!("dark"), &json!("gemini"))
        );
        assert!(run(&["--settings", "/no/such/file"], "{}").is_err());
        assert!(run(&["--server"], "{}").unwrap_err().contains("--server"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
