//! Models of the installed opencode (v2). A sidecar (`sidecar/`: TypeScript on opencode's own
//! `@opencode/ai` provider code, compiled to one executable) holds opencode's credentials and sends
//! the requests, so modmate never sees a key. It speaks Anthropic Messages (and OpenAI chat completions) on a local port.
//!
//! With `"opencode": {}` in the config, the router starts the sidecar when it is not running, asks
//! it for the model list now and then, keeps the list in the state folder (no secrets in it), and
//! every config load adds the provider and the models from that file.

use crate::config::{Config, Model, Provider, default_config_path, state_dir};
use crate::{auth, process, router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

/// The name of the key the sidecar's token is kept under, in modmate's credential store.
const CREDENTIAL: &str = "opencode-sidecar";
/// How often the router asks the sidecar for the models, which also starts it again when it is gone:
/// it dies with the router that started it, so after a router hand-over the successor brings it back.
const REFRESH: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Opencode {
    /// Local port of the sidecar that sends requests through opencode.
    #[serde(default = "default_port")]
    pub port: u16,
}

fn default_port() -> u16 {
    8790
}

fn cache_path() -> PathBuf {
    state_dir().join("opencode-models.json")
}

const EMBEDDED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sidecar.gz"));
const EMBEDDED_ID: &str = include_str!(concat!(env!("OUT_DIR"), "/sidecar.id"));

/// The sidecar built into this binary, unpacked once into the state folder (a folder per version,
/// since a running sidecar keeps its file locked on Windows). None when it was built without one.
fn unpack() -> Option<PathBuf> {
    if EMBEDDED.is_empty() {
        return None;
    }
    let root = state_dir().join("sidecar");
    let dir = root.join(EMBEDDED_ID);
    let exe = dir.join(format!("modmate-sidecar{}", std::env::consts::EXE_SUFFIX));
    if exe.exists() {
        return Some(exe);
    }
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(&dir)?;
        let part = exe.with_extension("part");
        let mut out = std::fs::File::create(&part)?;
        std::io::copy(&mut flate2::read::GzDecoder::new(EMBEDDED), &mut out)?;
        drop(out);
        #[cfg(unix)]
        std::os::unix::fs::PermissionsExt::set_mode(
            &mut std::fs::metadata(&part)?.permissions(),
            0o755,
        );
        std::fs::rename(&part, &exe)
    };
    if let Err(e) = write() {
        eprintln!(
            "modmate: cannot unpack the sidecar to {}: {e}",
            exe.display()
        );
        return None;
    }
    // Older versions go; one still running keeps its folder.
    for old in std::fs::read_dir(&root).into_iter().flatten().flatten() {
        if old.path() != dir {
            let _ = std::fs::remove_dir_all(old.path());
        }
    }
    Some(exe)
}

/// The sidecar: `MODMATE_SIDECAR`, else the one built into this binary, else one next to the
/// executable, else this checkout's.
fn executable() -> PathBuf {
    if let Some(p) = std::env::var_os("MODMATE_SIDECAR") {
        return p.into();
    }
    if let Some(p) = unpack() {
        return p;
    }
    let name = format!("modmate-sidecar{}", std::env::consts::EXE_SUFFIX);
    let beside = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(&name)));
    match beside {
        Some(p) if p.exists() => p,
        _ => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("sidecar/dist")
            .join(name),
    }
}

/// The sidecar's token: a random key made once and kept in the credential store.
fn token() -> Result<String, String> {
    if let Some(t) = auth::api_key(CREDENTIAL) {
        return Ok(t);
    }
    let t = auth::random_token()?;
    auth::save(CREDENTIAL, auth::from_key(&t))?;
    Ok(t)
}

fn start(port: u16, token: &str) -> Result<(), String> {
    let exe = executable();
    if !exe.exists() {
        return Err(format!(
            "{} not found; build it with `bun build.ts` in sidecar/ (or set MODMATE_SIDECAR)",
            exe.display()
        ));
    }
    let mut command = process::detached(Command::new(&exe));
    command
        .env("MODMATE_SIDECAR_PORT", port.to_string())
        .env("MODMATE_SIDECAR_TOKEN", token)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The sidecar, and the opencode server it starts, end when this router does.
    process::die_with_me(&mut command);
    let child = command
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    if let Err(e) = process::bind(&child) {
        eprintln!("modmate: the sidecar is not tied to this router: {e}");
    }
    Ok(())
}

/// The model list, or why not: `Err((true, _))` when nothing is listening yet.
async fn models(port: u16, token: &str) -> Result<Value, (bool, String)> {
    let failed = |e: reqwest::Error| (e.is_connect(), e.to_string());
    let response = reqwest::Client::new()
        .get(format!("http://127.0.0.1:{port}/v1/models"))
        .bearer_auth(token)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(failed)?
        .error_for_status()
        .map_err(failed)?;
    let bytes = response.bytes().await.map_err(failed)?;
    serde_json::from_slice(&bytes).map_err(|e| (false, e.to_string()))
}

/// The sidecar's model list, starting the sidecar first when nothing answers on its port.
async fn fetch(port: u16) -> Result<Value, String> {
    let token = token()?;
    match models(port, &token).await {
        Ok(v) => return Ok(v["data"].clone()),
        Err((false, e)) => return Err(format!("sidecar: {e}")),
        Err((true, _)) => {}
    }
    start(port, &token)?;
    let mut last = String::new();
    for _ in 0..40 {
        match models(port, &token).await {
            Ok(v) => return Ok(v["data"].clone()),
            Err((true, _)) => tokio::time::sleep(Duration::from_millis(500)).await,
            Err((false, e)) => {
                last = e;
                break;
            }
        }
    }
    Err(format!(
        "the sidecar did not come up on port {port}: {last}"
    ))
}

/// Writes the model list to the state folder. True when it changed.
async fn refresh(port: u16) -> Result<bool, String> {
    let data = fetch(port).await?;
    let text = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
    let path = cache_path();
    if std::fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// For a first start: when the config asks for opencode and there is no model list yet, get one
/// before the config is loaded, so models the config names (`delegate`, `classifier`) exist.
pub async fn first_run(config_text: &str) {
    let Ok(Some(Value::Object(root))) =
        jsonc_parser::parse_to_serde_value::<Value>(config_text, &Default::default()).map(Some)
    else {
        return;
    };
    let Some(settings) = root.get("opencode") else {
        return;
    };
    if cache_path().exists() {
        return;
    }
    let port = settings["port"]
        .as_u64()
        .map_or(default_port(), |p| p as u16);
    if let Err(e) = refresh(port).await {
        eprintln!("modmate: opencode models: {e}");
    }
}

/// Keeps the model list fresh for as long as the router runs, and reloads the config when it changes.
pub async fn keep(app: Arc<router::App>, port: u16) {
    loop {
        match refresh(port).await {
            Ok(true) => match Config::load(&default_config_path()) {
                Ok(cfg) => {
                    app.reload(cfg);
                    eprintln!("modmate: opencode models changed, config reloaded");
                }
                Err(e) => eprintln!("modmate: keeping the previous config, {e}"),
            },
            Ok(false) => {}
            Err(e) => eprintln!("modmate: opencode models: {e}"),
        }
        tokio::time::sleep(REFRESH).await;
    }
}

/// Adds the provider and the models of the last model list to a config that asks for opencode.
/// Anything the config defines under the same name wins.
pub fn merge(config: &mut Config) {
    let Ok(text) = std::fs::read_to_string(cache_path()) else {
        return;
    };
    let Ok(list) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    merge_list(config, &list);
}

fn merge_list(config: &mut Config, list: &Value) {
    let Some(settings) = &config.opencode else {
        return;
    };
    let base = format!("http://127.0.0.1:{}", settings.port);
    let built = build(&base, list);
    if let Ok(p) = serde_json::from_value::<Provider>(built["providers"]["opencode"].clone()) {
        config.providers.entry("opencode".into()).or_insert(p);
    }
    for (handle, m) in built["models"].as_object().into_iter().flatten() {
        if let Ok(m) = serde_json::from_value::<Model>(m.clone()) {
            config.models.entry(handle.clone()).or_insert(m);
        }
    }
}

fn build(base: &str, models: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for m in models.as_array().into_iter().flatten() {
        let Some(id) = m["id"].as_str() else { continue };
        let mut model = json!({ "provider": "opencode", "id": id, "name": m["name"] });
        if let Some(v) = m["context"].as_u64() {
            model["context"] = v.into();
        }
        if let Some(v) = m["output"].as_u64() {
            model["maxOutput"] = v.into();
        }
        if m["vision"] == false {
            model["vision"] = false.into();
        }
        if let Some(levels) = m["efforts"].as_array().filter(|e| !e.is_empty()) {
            model["reasoning"] = json!({ "levels": levels });
        }
        out.insert(format!("oc/{id}"), model);
    }
    json!({
        // Anthropic format: Claude Code's requests reach the sidecar as they are, with thinking
        // signatures and cache breakpoints, and the sidecar does the translation for other providers.
        "providers": { "opencode": { "format": "anthropic", "baseUrl": base, "credential": CREDENTIAL, "countTokens": "estimate",
            // Anthropic bills a request that says it comes from Claude Desktop to the plan, and refuses
            // it on an API key ("credit balance is too low"); as an SDK call it is plain API traffic.
            "replace": [{ "path": "system.*.text", "find": "cc_entrypoint=claude-desktop", "with": "cc_entrypoint=sdk-cli" }] } },
        "models": out,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(text: &str) -> Config {
        Config::parse(text).unwrap()
    }

    fn list() -> Value {
        json!([
            { "id": "anthropic/a", "name": "A", "context": 10, "output": 5, "vision": false, "efforts": ["low", "high"] },
            { "id": "opencode/b", "name": "B" },
        ])
    }

    #[test]
    fn models_become_handles_with_levels_and_vision() {
        let c = build("http://x", &list());
        assert_eq!(c["providers"]["opencode"]["baseUrl"], "http://x");
        let m = &c["models"]["oc/anthropic/a"];
        assert_eq!(m["vision"], false);
        assert_eq!(m["reasoning"]["levels"], json!(["low", "high"]));
        assert_eq!(m["maxOutput"], 5);
        assert!(c["models"]["oc/opencode/b"].get("reasoning").is_none());
        assert!(serde_json::from_value::<Model>(m.clone()).is_ok());
        assert!(serde_json::from_value::<Provider>(c["providers"]["opencode"].clone()).is_ok());
    }

    #[test]
    fn nothing_is_added_unless_the_config_asks() {
        let mut c = config("{}");
        merge_list(&mut c, &list());
        assert!(c.models.is_empty() && c.providers.is_empty());
    }

    #[test]
    fn the_models_join_the_config_on_the_sidecars_port() {
        let mut c = config(r#"{ "opencode": { "port": 9001 } }"#);
        merge_list(&mut c, &list());
        assert_eq!(c.providers["opencode"].base_url, "http://127.0.0.1:9001");
        assert_eq!(c.models["oc/anthropic/a"].provider, "opencode");
        assert_eq!(c.models.len(), 2);
    }

    #[test]
    fn a_name_the_config_defines_is_not_replaced() {
        let mut c = config(
            r#"{ "opencode": {}, "providers": { "opencode": { "format": "openai", "baseUrl": "http://mine" },
                 "p": { "format": "openai", "baseUrl": "http://p" } },
               "models": { "oc/anthropic/a": { "provider": "p", "id": "mine" } } }"#,
        );
        merge_list(&mut c, &list());
        assert_eq!(c.providers["opencode"].base_url, "http://mine");
        assert_eq!(c.models["oc/anthropic/a"].id, "mine");
        assert!(c.models.contains_key("oc/opencode/b"));
    }

    /// Anthropic refuses a request that says it comes from Claude Desktop on an API key ("credit
    /// balance is too low"); the provider rewrites that to an SDK call, as a user's own provider does.
    #[test]
    fn requests_that_claim_to_come_from_claude_desktop_are_rewritten() {
        let mut c = config(r#"{ "opencode": {} }"#);
        merge_list(&mut c, &list());
        let rule = &c.providers["opencode"].replace[0];
        assert_eq!(rule.path.as_deref(), Some("system.*.text"));
        assert_eq!(rule.find, "cc_entrypoint=claude-desktop");
        assert_eq!(rule.with, "cc_entrypoint=sdk-cli");
    }

    #[test]
    fn the_provider_speaks_anthropic_and_never_asks_the_sidecar_to_count() {
        let mut c = config(r#"{ "opencode": {} }"#);
        merge_list(&mut c, &list());
        let p = &c.providers["opencode"];
        assert_eq!(p.format, crate::config::Format::Anthropic);
        assert_eq!(p.count_tokens, crate::config::CountTokens::Estimate);
        assert_eq!(p.credential.as_deref(), Some(CREDENTIAL));
    }
}
