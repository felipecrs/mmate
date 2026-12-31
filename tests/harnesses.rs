//! The real harnesses on the PATH, pointed at the router and answered by a stand-in model: each one is
//! told apart in the audit log. What they send about themselves (their user agent) is what `harness_of`
//! in the router reads, and a harness update can change it; the message of a failure shows what was sent.
//! `mise run harnesses` runs it, for the harnesses that are installed.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Answers every Messages request, streamed or not, with one text.
async fn provider(req: Request<Body>) -> Response<Body> {
    let bytes: Bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let text = "HARNESS-OK";
    if body["stream"] != true {
        return Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": "stand-in",
                    "content": [{ "type": "text", "text": text }], "stop_reason": "end_turn",
                    "usage": { "input_tokens": 1, "output_tokens": 1 } })
                .to_string(),
            ))
            .unwrap();
    }
    let events = [
        (
            "message_start",
            json!({ "type": "message_start", "message": { "id": "msg_1", "type": "message", "role": "assistant", "model": "stand-in", "content": [], "usage": { "input_tokens": 1, "output_tokens": 0 } } }),
        ),
        (
            "content_block_start",
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
        ),
        (
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
        ),
        (
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": 0 }),
        ),
        (
            "message_delta",
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 1 } }),
        ),
        ("message_stop", json!({ "type": "message_stop" })),
    ];
    let sse: String = events
        .iter()
        .map(|(name, data)| format!("event: {name}\ndata: {data}\n\n"))
        .collect();
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(sse))
        .unwrap()
}

type Agents = Arc<Mutex<Vec<String>>>;

/// In front of the router: writes down each request's user agent, then passes it on as it is.
async fn recording(agents: Agents, router: String, req: Request<Body>) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let agent = parts
        .headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("(none)")
        .to_string();
    agents.lock().unwrap().push(agent);
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let url = format!(
        "http://{router}{}",
        parts.uri.path_and_query().map_or("", |p| p.as_str())
    );
    let mut forward = reqwest::Client::new()
        .request(parts.method, url)
        .body(bytes);
    for (k, v) in &parts.headers {
        if k != "host" && k != "content-length" {
            forward = forward.header(k, v);
        }
    }
    let answer = forward.send().await.unwrap();
    let mut out = Response::builder().status(answer.status());
    for (k, v) in answer.headers() {
        if k != "content-length" && k != "transfer-encoding" {
            out = out.header(k, v);
        }
    }
    out.body(Body::from_stream(answer.bytes_stream())).unwrap()
}

/// A harness that is installed, as the command that runs it once against `url` with `dir` as its home.
struct Harness {
    name: &'static str,
    command: &'static str,
    args: Vec<String>,
    env: Vec<(&'static str, String)>,
}

fn harnesses(url: &str, dir: &Path) -> Vec<Harness> {
    let path = |p: &str| dir.join(p).display().to_string();
    for sub in ["claude", "codex", "copilot", "agy"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    // The file `mmate copilot` writes for Copilot CLI, with the address of the router.
    let providers = json!({
        "providers": [{ "name": "mmate", "type": "anthropic", "baseUrl": url, "apiKey": "mmate" }],
        "models": [{ "id": "standin", "provider": "mmate", "wireModel": "standin", "modelId": "standin", "name": "standin",
            "capabilities": { "supports": { "vision": true, "toolCalls": true, "streaming": true } },
            "maxPromptTokens": 200000, "maxContextWindowTokens": 200000 }],
    });
    std::fs::write(dir.join("providers.json"), providers.to_string()).unwrap();
    // The settings `mmate agy` adds for a model of yours.
    let agy = json!({ "modelProvider": "gemini", "customModelsConfig": { "customModels": { "standin": {
        "modelName": "gemini-api://standin", "label": "standin", "maxTokens": 200000,
        "toolFormatterType": "TOOL_FORMATTER_TYPE_NONE" } } } });
    let codex = |kv: &str| vec!["-c".to_string(), kv.to_string()];
    vec![
        Harness {
            name: "claude",
            command: "claude",
            args: ["-p", "say ok", "--model", "sonnet"]
                .map(String::from)
                .to_vec(),
            // As the shim starts it: Claude Code talks to Anthropic, through the router as its proxy (ADR 0031).
            env: vec![
                ("ANTHROPIC_BASE_URL", "http://api.anthropic.com".into()),
                ("HTTP_PROXY", url.to_string()),
                ("http_proxy", url.to_string()),
                ("HTTPS_PROXY", url.to_string()),
                ("https_proxy", url.to_string()),
                ("NO_PROXY", "localhost,127.0.0.1".into()),
                ("no_proxy", "localhost,127.0.0.1".into()),
                ("ANTHROPIC_API_KEY", "sk-ant-harness".into()),
                ("CLAUDE_CONFIG_DIR", path("claude")),
                ("DISABLE_AUTOUPDATER", "1".into()),
                ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
            ],
        },
        Harness {
            name: "codex",
            command: "codex",
            args: [
                vec!["exec".to_string(), "--skip-git-repo-check".into()],
                codex("model_provider=\"mmate\""),
                codex("model_providers.mmate.name=\"mmate\""),
                codex(&format!("model_providers.mmate.base_url=\"{url}/v1\"")),
                codex("model_providers.mmate.wire_api=\"responses\""),
                codex("model_providers.mmate.supports_websockets=false"),
                codex("model_providers.mmate.requires_openai_auth=false"),
                codex("model=\"standin\""),
                vec!["say ok".to_string()],
            ]
            .concat(),
            env: vec![("CODEX_HOME", path("codex"))],
        },
        Harness {
            name: "copilot",
            command: "copilot",
            args: ["-p", "say ok", "--model", "mmate/standin"]
                .map(String::from)
                .to_vec(),
            env: vec![
                ("COPILOT_HOME", path("copilot")),
                ("COPILOT_PROVIDERS_CONFIG", path("providers.json")),
            ],
        },
        Harness {
            name: "agy",
            command: "agy",
            args: [
                "--no-server",
                "--settings",
                &agy.to_string(),
                "--model",
                "standin",
                "-p",
                "say ok",
            ]
            .map(String::from)
            .to_vec(),
            // Its own home, so no sign-in or setting of yours is read.
            env: vec![
                ("GEMINI_API_KEY", "harness".into()),
                ("GOOGLE_GEMINI_BASE_URL", url.to_string()),
                // Else `agy` replaces itself in your install, even from another home.
                ("AGY_CLI_DISABLE_AUTO_UPDATE", "true".into()),
                ("HOME", path("agy")),
                ("USERPROFILE", path("agy")),
                ("APPDATA", path("agy")),
                ("LOCALAPPDATA", path("agy")),
            ],
        },
    ]
}

#[tokio::test]
#[ignore = "runs the harnesses on the PATH: `mise run harnesses`"]
async fn each_harness_on_the_path_is_told_apart_in_the_audit_log() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(provider))
            .await
            .unwrap()
    });
    // Looked up before MMATE_STATE changes, so that a PATH shim of yours is not taken for Codex.
    let real_codex = mmate::launch::find_real("codex");
    let dir = std::env::temp_dir().join(format!("mmate-harnesses-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("audit.jsonl");
    // SAFETY: the one test of this file, so nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("MMATE_STATE", dir.join("state")) };
    let cfg = Config::parse(
        &json!({ "listen": { "port": 0 }, "auditLog": log, "sources": { "codex": false },
            "providers": { "stand-in": { "api": "messages", "baseUrl": base } },
            "models": { "standin": { "provider": "stand-in", "id": "stand-in" } },
            "harnesses": { "claude": { "models": { "sonnet": "standin", "haiku": "standin", "opus": "standin" } } } })
        .to_string(),
    )
    .unwrap();
    let (router_addr, _h) = router::spawn(cfg).await.unwrap();
    let agents: Agents = Default::default();
    let front = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", front.local_addr().unwrap());
    let (seen, to) = (agents.clone(), router_addr.to_string());
    tokio::spawn(async move {
        let app = Router::new().fallback(move |req| recording(seen.clone(), to.clone(), req));
        axum::serve(front, app).await.unwrap()
    });

    let mut report = vec![];
    let mut failures = vec![];
    for h in harnesses(&url, &dir) {
        let before = agents.lock().unwrap().len();
        let ran = tokio::process::Command::new(h.command)
            .args(&h.args)
            .envs(h.env.iter().map(|(k, v)| (*k, v)))
            .env("MMATE_BYPASS", "1")
            .stdin(std::process::Stdio::null())
            .current_dir(&dir)
            .output()
            .await;
        let Ok(out) = ran else {
            report.push(format!("{}: not installed, skipped", h.name));
            continue;
        };
        let sent: Vec<String> = agents.lock().unwrap()[before..].to_vec();
        let mut named = vec![];
        // The line is written when the response body ends, a moment after the client has it.
        for _ in 0..30 {
            named = std::fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter_map(|l| l["harness"].as_str().map(str::to_string))
                .collect();
            if named.iter().any(|n| n == h.name) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        report.push(format!("{}: user agents {sent:?}", h.name));
        if !named.iter().any(|n| n == h.name) {
            failures.push(format!(
                "{} was not named in the audit log (named: {named:?})\nuser agents it sent: {sent:?}\nstdout: {}\nstderr: {}",
                h.name,
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    // Codex reads the catalog `mmate codex` writes (ADR 0049): a Codex that wants a field it lacks fails here.
    if let Some(codex) = real_codex {
        let config = dir.join("config.jsonc");
        let listen = json!({ "port": router_addr.port() });
        std::fs::write(
            &config,
            json!({ "listen": listen, "sources": { "codex": false },
                "providers": { "stand-in": { "api": "messages", "baseUrl": base } },
                "models": { "standin": { "provider": "stand-in", "id": "stand-in", "context": 123000 } },
                "harnesses": { "codex": { "models": { "gpt-5.5": "standin" } } } })
            .to_string(),
        )
        .unwrap();
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_mmate"))
            .args(["codex", "debug", "models"])
            .env("MMATE_CONFIG", &config)
            .env("MMATE_REAL_CODEX", codex)
            .env("CODEX_HOME", dir.join("codex"))
            .env_remove("MMATE_MODE")
            .env_remove("MMATE_BYPASS")
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .unwrap();
        let read: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
        let listed = read["models"].as_array().unwrap();
        assert_eq!(listed[0]["slug"], "standin", "{read}");
        assert_eq!(listed[0]["context_window"], 123000, "{read}");
        // One of Codex's own that a model of yours answers stays listed; its reviewer, which nothing answers, does not.
        let listed_as = |slug| {
            listed
                .iter()
                .find(|m| m["slug"] == slug)
                .map(|m| &m["visibility"])
        };
        assert_eq!(listed_as("gpt-5.5"), Some(&json!("list")), "{read}");
        assert_eq!(listed_as("codex-auto-review"), None, "{read}");
    }
    println!("{}", report.join("\n"));
    assert!(failures.is_empty(), "{}", failures.join("\n---\n"));
    let _ = std::fs::remove_dir_all(&dir);
}
