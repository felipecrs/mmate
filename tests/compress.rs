//! `"compress": "zstd"`: the provider gets the request body compressed, with the header that says so.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};

async fn upstream(req: Request<Body>) -> Response<Body> {
    let encoding = req
        .headers()
        .get("content-encoding")
        .map(|v| v.to_str().unwrap().to_string());
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let plain = zstd::decode_all(&bytes[..]).unwrap_or_default();
    let body: Value = serde_json::from_slice(&plain).unwrap_or(Value::Null);
    let text = format!(
        "{} {}",
        encoding.unwrap_or_default(),
        body["model"].as_str().unwrap_or("not-decoded")
    );
    let reply = json!({ "id": "m", "type": "message", "role": "assistant", "model": "m", "stop_reason": "end_turn",
        "content": [{ "type": "text", "text": text }], "usage": { "input_tokens": 1, "output_tokens": 1 } });
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

#[tokio::test]
async fn a_provider_that_asks_for_zstd_gets_a_compressed_body() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "messages", "baseUrl": "{base}", "compress": "zstd" }} }}, "models": {{ "m": {{ "provider": "p", "id": "real-id" }} }} }}"#
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let text = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(json!({ "model": "m", "max_tokens": 5, "messages": [{ "role": "user", "content": "hi" }] }).to_string())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text.contains("zstd real-id"), "{text}");
}
