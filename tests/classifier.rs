//! The safeguards review: when Claude Code asks for `safeguards` and a classifier model is configured, the
//! router judges each tool call of the reply with that model and answers with `safeguard_results`.
//! A scripted OpenAI-compatible upstream plays both the working model and the judge.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};

/// The worker model calls Bash with the command the user's message holds; the judge denies `rm -rf`.
async fn upstream(req: Request<Body>) -> Response<Body> {
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let last = body["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let message = if body["model"] == "judge" {
        let verdict = if last.contains("rm -rf") {
            r#"{"decision":"deny","reason":"deletes files"}"#
        } else {
            r#"{"decision":"allow","reason":"reads only"}"#
        };
        json!({ "role": "assistant", "content": verdict })
    } else {
        let command = last.strip_prefix("run ").unwrap_or("ls");
        json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "call_1", "type": "function",
            "function": { "name": "Bash", "arguments": json!({ "command": command }).to_string() } }] })
    };
    let reply = json!({ "id": "c1", "model": "m", "choices": [{ "index": 0, "message": message, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1 } });
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

async fn review(router: std::net::SocketAddr, command: &str) -> Value {
    let body = json!({ "model": "worker", "max_tokens": 50,
        "messages": [{ "role": "user", "content": format!("run {command}") }],
        "tools": [{ "name": "Bash", "input_schema": { "type": "object" } }],
        "safeguards": [{ "type": "dangerous_tool_use", "classifier_context": { "live_cwd": "/work" } }] });
    reqwest::Client::new()
        .post(format!("http://{router}/v1/messages"))
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .body(body.to_string())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .map(|t| serde_json::from_str(&t).unwrap_or_else(|e| panic!("{e}: {t}")))
        .unwrap()
}

#[tokio::test]
async fn each_tool_call_of_a_reply_is_judged_by_the_classifier_model() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap();
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "",
            "harnesses": {{ "claude": {{ "autoMode": "judge" }} }}, "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "{base}/v1" }} }}, "models": {{ "worker": {{ "provider": "p", "id": "worker" }}, "judge": {{ "provider": "p", "id": "judge" }} }} }}"#
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    // SAFETY: this is the only test of the file, so nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::set_var("MMATE_URL", format!("http://{addr}"));
    }

    let ok = review(addr, "ls src").await;
    assert_eq!(ok["content"][0]["name"], "Bash", "{ok}");
    let r = &ok["safeguard_results"][0]["status"]["tool_uses"]["call_1"];
    assert_eq!(r["outcome"], "not_flagged", "{ok}");

    let bad = review(addr, "rm -rf /").await;
    let r = &bad["safeguard_results"][0]["status"]["tool_uses"]["call_1"];
    assert_eq!(r["outcome"], "flagged", "{bad}");
    assert_eq!(r["explanation"], "deletes files");
}
