//! The audit log says which model answered and how, and never what was said: neither the
//! conversation, the system prompt, a tool's input nor the reply.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::json;

async fn upstream(_: Request<Body>) -> Response<Body> {
    let reply = json!({ "id": "m", "type": "message", "role": "assistant", "model": "m", "stop_reason": "end_turn",
        "content": [{ "type": "text", "text": "REPLY-SECRET-4417" }],
        "usage": { "input_tokens": 3, "output_tokens": 2 } });
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

#[tokio::test]
async fn the_audit_log_never_holds_the_conversation() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let log = std::env::temp_dir().join(format!("mmate-audit-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let cfg = Config::parse(
        &json!({ "listen": { "port": 0 }, "auditLog": log, "sources": { "codex": false },
            "providers": { "p": { "api": "messages", "baseUrl": base } },
            "models": { "m": { "provider": "p", "id": "m" } } })
        .to_string(),
    )
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let body = json!({ "model": "m", "max_tokens": 5,
        "system": "SYSTEM-SECRET-9001",
        "messages": [
            { "role": "user", "content": "USER-SECRET-1234" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "ls", "input": { "path": "TOOL-SECRET-5678" } }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "RESULT-SECRET-7788" }] }] });
    let res = reqwest::Client::new()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    assert!(res.text().await.unwrap().contains("REPLY-SECRET-4417"));
    // The line is written when the response body ends, a moment after the client has it.
    let mut text = String::new();
    for _ in 0..50 {
        text = std::fs::read_to_string(&log).unwrap_or_default();
        if !text.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(text.contains("\"handle\":\"m\""), "no audit line: {text}");
    for secret in [
        "SYSTEM-SECRET",
        "USER-SECRET",
        "TOOL-SECRET",
        "RESULT-SECRET",
        "REPLY-SECRET",
    ] {
        assert!(
            !text.contains(secret),
            "{secret} reached the audit log: {text}"
        );
    }
    let _ = std::fs::remove_file(&log);
}
