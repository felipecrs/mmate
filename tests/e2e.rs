//! Checks against the real upstreams in your own config, through the router a session would use.
//! Ignored by default; run them with `mise run e2e` (or `cargo test --test e2e -- --ignored`).
//! Nothing here names a gateway or a model: they all come from
//! `~/.config/modmate/config.jsonc`, or the file `MODMATE_CONFIG` names.

use modmate::config::{Config, default_config_path};
use modmate::harness::claude::DELEGATE_IDS;
use modmate::router;
use serde_json::{Value, json};

const LEVELS: [&str; 6] = ["low", "medium", "high", "xhigh", "max", "off"];

async fn serve() -> (Config, String) {
    let mut cfg =
        Config::load(&default_config_path()).expect("a working config (see `modmate doctor`)");
    cfg.listen.port = 0;
    cfg.audit_log = Some(String::new());
    let (addr, _server) = router::spawn(cfg.clone()).await.unwrap();
    (cfg, format!("http://{addr}/v1/messages"))
}

async fn ask(url: &str, body: Value) -> (u16, Value) {
    let res = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .unwrap()
        .post(url)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = res.status().as_u16();
    (
        status,
        serde_json::from_slice(&res.bytes().await.unwrap()).unwrap_or(Value::Null),
    )
}

fn ids(cfg: &Config) -> Vec<String> {
    cfg.models.keys().cloned().collect()
}

#[tokio::test]
#[ignore = "talks to the configured upstreams"]
async fn every_model_answers() {
    let (cfg, url) = serve().await;
    for id in ids(&cfg) {
        let (status, v) = ask(&url, json!({ "model": id, "max_tokens": 400, "messages": [{ "role": "user", "content": "say ok" }] })).await;
        assert_eq!(status, 200, "{id}: {v}");
        assert!(
            v["content"].as_array().is_some_and(|c| !c.is_empty()),
            "{id}: {v}"
        );
    }
}

/// Every level Claude Code can send, `off` included (the classifier uses it), must reach the model as something it accepts.
#[tokio::test]
#[ignore = "talks to the configured upstreams"]
async fn every_effort_level_is_accepted() {
    let (cfg, url) = serve().await;
    for id in ids(&cfg) {
        for level in LEVELS {
            let body = json!({ "model": id, "max_tokens": 600, "thinking": { "type": "adaptive" }, "output_config": { "effort": level },
                "messages": [{ "role": "user", "content": "say ok" }] });
            let (status, v) = ask(&url, body).await;
            assert_eq!(status, 200, "{id} at {level}: {v}");
        }
    }
}

#[tokio::test]
#[ignore = "talks to the configured upstreams"]
async fn every_model_calls_a_tool() {
    let (cfg, url) = serve().await;
    for id in ids(&cfg) {
        let body = json!({ "model": id, "max_tokens": 2000,
            "tools": [{ "name": "weather", "description": "Weather of a city", "input_schema": { "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] } }],
            "messages": [{ "role": "user", "content": "Use the weather tool for Paris." }] });
        let (status, v) = ask(&url, body).await;
        assert_eq!(status, 200, "{id}: {v}");
        assert!(
            v["content"]
                .as_array()
                .is_some_and(|c| c.iter().any(|b| b["type"] == "tool_use")),
            "{id} did not call the tool: {v}"
        );
    }
}

#[tokio::test]
#[ignore = "talks to the configured upstreams"]
async fn streaming_works_with_a_tool() {
    let (cfg, url) = serve().await;
    for id in ids(&cfg) {
        let res = reqwest::Client::new()
            .post(&url)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(json!({ "model": id, "max_tokens": 2000, "stream": true,
                "tools": [{ "name": "weather", "description": "Weather of a city", "input_schema": { "type": "object", "properties": { "city": { "type": "string" } } } }],
                "messages": [{ "role": "user", "content": "Use the weather tool for Paris." }] }).to_string())
            .send()
            .await
            .unwrap();
        let text = res.text().await.unwrap();
        for needle in [
            "event: message_start",
            "event: message_stop",
            "\"type\":\"tool_use\"",
            "input_json_delta",
        ] {
            assert!(text.contains(needle), "{id}: no `{needle}` in {text}");
        }
    }
}

#[tokio::test]
#[ignore = "talks to the configured upstreams"]
async fn delegation_ids_work() {
    let (cfg, url) = serve().await;
    let Some(delegate) = &cfg.harnesses.claude.delegate else {
        return;
    };
    for (alias, id) in DELEGATE_IDS {
        if delegate.get(alias).is_none() {
            continue;
        }
        let (status, v) = ask(&url, json!({ "model": id, "max_tokens": 400, "messages": [{ "role": "user", "content": "say ok" }] })).await;
        assert_eq!(status, 200, "{id}: {v}");
    }
}
