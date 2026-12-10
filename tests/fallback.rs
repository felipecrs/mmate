//! `fallback`: a model that answers 429, 402 or a 5xx hands the request to the next one, the reply says
//! which model answered, and a model that answers properly is never skipped.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};

/// Answers with the status its path asks for (`/limited` 429, `/quota` 402, `/ok` 200 naming itself).
async fn upstream(req: Request<Body>) -> Response<Body> {
    let path = req.uri().path().to_string();
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if path.starts_with("/slow") {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
    let status = if path.starts_with("/limited") {
        429
    } else if path.starts_with("/quota") {
        402
    } else if path.starts_with("/bad") {
        400
    } else {
        200
    };
    let reply = if status == 200 {
        json!({ "id": "m", "type": "message", "role": "assistant", "model": "m", "stop_reason": "end_turn",
            "content": [{ "type": "text", "text": format!("answered by {}", body["model"].as_str().unwrap_or("?")) }],
            "usage": { "input_tokens": 1, "output_tokens": 1 } })
    } else {
        json!({ "type": "error", "error": { "type": "rate_limit_error", "message": "no" } })
    };
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

async fn ask(addr: std::net::SocketAddr, model: &str) -> (u16, Option<String>, String) {
    let res = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(json!({ "model": model, "max_tokens": 5, "messages": [{ "role": "user", "content": "hi" }] }).to_string())
        .send()
        .await
        .unwrap();
    let status = res.status().as_u16();
    let used = res
        .headers()
        .get("x-mmate-model")
        .map(|v| v.to_str().unwrap().to_string());
    (status, used, res.text().await.unwrap())
}

#[tokio::test]
async fn a_model_that_cannot_answer_hands_over_to_the_next() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let provider =
        |name: &str| format!(r#""{name}": {{ "api": "messages", "baseUrl": "{base}/{name}" }}"#);
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{ {}, {}, {}, {} }}, "models": {{
              "primary": {{ "provider": "limited", "id": "p", "fallback": ["second", "good"] }},
              "second": {{ "provider": "quota", "id": "s" }},
              "good": {{ "provider": "ok", "id": "g" }},
              "strict": {{ "provider": "bad", "id": "b", "fallback": ["good"] }},
              "alone": {{ "provider": "limited", "id": "a" }} }} }}"#,
        provider("limited"),
        provider("quota"),
        provider("ok"),
        provider("bad")
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();

    // 429, then 402, then an answer: the third model's.
    let (status, used, text) = ask(addr, "primary").await;
    assert_eq!((status, used.as_deref()), (200, Some("good")), "{text}");
    assert!(text.contains("answered by g"), "{text}");
    // A 400 is the request's fault: the next model would say the same, so it is returned as it is.
    let (status, used, _) = ask(addr, "strict").await;
    assert_eq!((status, used.as_deref()), (400, Some("strict")));
    // No fallback configured: the 429 reaches the client untouched.
    let (status, used, _) = ask(addr, "alone").await;
    assert_eq!((status, used), (429, None));
}

#[test]
fn a_fallback_must_be_another_configured_model() {
    let parse = |fallback: &str| {
        Config::parse(&format!(
            r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://x" }} }}, "models": {{ "a": {{ "provider": "p", "id": "a", "fallback": [{fallback}] }} }} }}"#
        ))
    };
    assert!(parse(r#""a""#).is_err());
    assert!(parse(r#""nope""#).is_err());
    assert!(parse("").is_ok());
}

/// A provider that does not start to answer in time fails like one that is down, and an unreachable
/// one does too: both hand the request to the next model.
#[tokio::test]
async fn a_provider_that_never_answers_or_cannot_be_reached_hands_over() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{
              "slow": {{ "api": "messages", "baseUrl": "{base}/slow", "timeoutSeconds": 1 }},
              "gone": {{ "api": "messages", "baseUrl": "http://127.0.0.1:1" }},
              "ok": {{ "api": "messages", "baseUrl": "{base}/ok" }} }}, "models": {{
              "hung": {{ "provider": "slow", "id": "h", "fallback": ["good"] }},
              "down": {{ "provider": "gone", "id": "d", "fallback": ["good"] }},
              "alone": {{ "provider": "slow", "id": "a" }},
              "good": {{ "provider": "ok", "id": "g" }} }} }}"#
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    for model in ["hung", "down"] {
        let (status, used, text) = ask(addr, model).await;
        assert_eq!(
            (status, used.as_deref()),
            (200, Some("good")),
            "{model}: {text}"
        );
    }
    let (status, _, text) = ask(addr, "alone").await;
    assert_eq!(status, 504, "{text}");
    assert!(
        text.contains("did not start to answer within 1 s"),
        "{text}"
    );
}
