//! The canary: the newest Claude Code on the PATH, pointed at the router, answered by a stand-in
//! provider. It checks what Claude Code sends today still reaches a model of yours and comes back.
//! `mise run canary` runs it, and a scheduled workflow runs it with the latest Claude Code every day.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<Value>>>;

/// Answers every Messages request, streamed or not, with one text.
async fn provider(seen: Seen, req: Request<Body>) -> Response<Body> {
    let bytes: Bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let streaming = body["stream"] == true;
    seen.lock().unwrap().push(body);
    let text = "CANARY-OK";
    if !streaming {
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

#[tokio::test]
#[ignore = "runs the Claude Code on the PATH: `mise run canary`"]
async fn the_latest_claude_code_is_answered_by_a_model_of_yours() {
    let seen: Seen = Default::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = seen.clone();
    tokio::spawn(async move {
        let app = Router::new().fallback(move |req| provider(state.clone(), req));
        axum::serve(listener, app).await.unwrap()
    });
    let dir =
        std::env::temp_dir().join(format!("mmate José & Ana ñ -canary-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: the one test of this file, so nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("MMATE_STATE", dir.join("state")) };
    let cfg = Config::parse(
        &json!({ "listen": { "port": 0 }, "auditLog": "", "sources": { "codex": false },
            "providers": { "stand-in": { "api": "messages", "baseUrl": base } },
            "models": { "standin": { "provider": "stand-in", "id": "stand-in" } },
            "harnesses": { "claude": { "models": { "sonnet": "standin", "haiku": "standin", "opus": "standin" } } } })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();

    let out = tokio::process::Command::new("claude")
        .args(["-p", "say ok", "--model", "sonnet"])
        // As the shim starts it: Claude Code talks to Anthropic, through the router as its proxy (ADR 0031).
        .env("ANTHROPIC_BASE_URL", "http://api.anthropic.com")
        .env("HTTP_PROXY", format!("http://{router}"))
        .env("http_proxy", format!("http://{router}"))
        .env("HTTPS_PROXY", format!("http://{router}"))
        .env("https_proxy", format!("http://{router}"))
        .env("NO_PROXY", "localhost,127.0.0.1")
        .env("no_proxy", "localhost,127.0.0.1")
        .env("ANTHROPIC_API_KEY", "sk-ant-canary")
        .env("CLAUDE_CONFIG_DIR", dir.join("claude"))
        .env("MMATE_BYPASS", "1")
        .env("DISABLE_AUTOUPDATER", "1")
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .current_dir(&dir)
        .output()
        .await
        .expect("claude is on the PATH");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let requests = seen.lock().unwrap().clone();
    assert!(
        stdout.contains("CANARY-OK"),
        "Claude Code did not get the answer of the stand-in.\nstdout: {stdout}\nstderr: {stderr}\nthe stand-in saw {} requests: {requests:?}",
        requests.len()
    );
    assert!(
        requests.iter().all(|r| r["model"] == "stand-in"),
        "a request went to a model that is not the stand-in: {requests:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
