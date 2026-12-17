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
    if path.starts_with("/cut") {
        // A stream that ends after its comment, with no token and no error.
        let body = futures_util::stream::iter([Ok::<_, std::io::Error>(
            axum::body::Bytes::from_static(b": PROCESSING\n\n"),
        )]);
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(body))
            .unwrap();
    }
    if path.starts_with("/failing") {
        // What OpenRouter does when no host takes the request: a 200, a comment, then an error in the stream.
        let parts = [
            ": PROCESSING\n\n",
            "data: {\"error\":{\"message\":\"No allowed providers are available\"}}\n\n",
        ];
        let body = futures_util::stream::iter(
            parts.map(|p| Ok::<_, std::io::Error>(axum::body::Bytes::from_static(p.as_bytes()))),
        );
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(body))
            .unwrap();
    }
    if path.starts_with("/stall") {
        // What OpenRouter does while no host takes the request: answers at once, then only comments.
        let body = futures_util::stream::unfold((), |()| async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            Some((
                Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b": PROCESSING\n\n")),
                (),
            ))
        });
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(body))
            .unwrap();
    }
    if path.starts_with("/gateway") || path.starts_with("/refused") {
        // A gateway whose vendor failed: a 424 around the vendor's own status, as in the report of issue 21.
        let vendor = if path.starts_with("/gateway") {
            503
        } else {
            401
        };
        let body = json!({ "detail": { "error": "Vendor request failed", "vendor_status_code": vendor,
            "vendor_response": "{ \"error\": { \"message\": \"Service unavailable\" } }" } });
        return Response::builder()
            .status(424)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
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

/// A model's own `timeoutSeconds` replaces its provider's, so two models of one provider switch over at their own
/// pace: the patient one is still waiting when the quick one has handed over. Whatever the model is asked for by,
/// and whether the request is passed through or translated to a chat API.
#[tokio::test]
async fn a_model_has_its_own_timeout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{
              "slow": {{ "api": "messages", "baseUrl": "{base}/slow", "timeoutSeconds": 60 }},
              "stuck": {{ "api": "chat", "baseUrl": "{base}/stall", "timeoutSeconds": 60 }},
              "ok": {{ "api": "messages", "baseUrl": "{base}/ok" }} }}, "models": {{
              "quick": {{ "provider": "slow", "id": "q", "timeoutSeconds": 1, "fallback": ["good"] }},
              "quick-chat": {{ "provider": "stuck", "id": "qc", "timeoutSeconds": 1, "fallback": ["good"] }},
              "good": {{ "provider": "ok", "id": "g" }} }} }}"#
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    // By its name, and by its upstream id: both are the same model.
    for model in ["quick", "q", "quick-chat", "qc"] {
        let started = std::time::Instant::now();
        let (status, used, text) = ask(addr, model).await;
        assert_eq!(
            (status, used.as_deref()),
            (200, Some("good")),
            "{model}: {text}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{model} took {:?}",
            started.elapsed()
        );
    }
}

#[tokio::test]
async fn a_chat_provider_that_never_sends_a_token_hands_over() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{
              "stuck": {{ "api": "chat", "baseUrl": "{base}/stall", "timeoutSeconds": 1 }},
              "failing": {{ "api": "chat", "baseUrl": "{base}/failing" }},
              "cutting": {{ "api": "chat", "baseUrl": "{base}/cut" }},
              "ok": {{ "api": "messages", "baseUrl": "{base}/ok" }} }}, "models": {{
              "hung": {{ "provider": "stuck", "id": "h", "fallback": ["good"] }},
              "broken": {{ "provider": "failing", "id": "b", "fallback": ["good"] }},
              "cut": {{ "provider": "cutting", "id": "c", "fallback": ["good"] }},
              "alone": {{ "provider": "stuck", "id": "a" }},
              "good": {{ "provider": "ok", "id": "g" }} }} }}"#
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let ask = |model: &'static str, stream: bool| async move {
        let started = std::time::Instant::now();
        let res = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(format!("http://{addr}/v1/messages"))
            .header("content-type", "application/json")
            .body(json!({ "model": model, "max_tokens": 5, "stream": stream, "messages": [{ "role": "user", "content": "hi" }] }).to_string())
            .send()
            .await
            .unwrap();
        let used = res
            .headers()
            .get("x-mmate-model")
            .map(|v| v.to_str().unwrap().to_string());
        (
            res.status().as_u16(),
            used,
            res.text().await.unwrap(),
            started.elapsed(),
        )
    };
    let (status, used, text, took) = ask("hung", true).await;
    assert_eq!((status, used.as_deref()), (200, Some("good")), "{text}");
    assert!(took < std::time::Duration::from_secs(4), "took {took:?}");
    // A 200 that holds only a comment and an error is a failure too, and it can still hand over.
    let (status, used, text, _) = ask("broken", true).await;
    assert_eq!((status, used.as_deref()), (200, Some("good")), "{text}");
    // A stream that ends with no token and no error is a failure too.
    let (status, used, text, _) = ask("cut", true).await;
    assert_eq!((status, used.as_deref()), (200, Some("good")), "{text}");
    let (status, _, text, _) = ask("alone", true).await;
    assert_eq!(status, 504, "{text}");
    assert!(
        text.contains("did not start to answer within 1 s"),
        "{text}"
    );
    // A reply that is not streamed has no first token: the whole of it has the time.
    let (status, _, text, took) = ask("alone", false).await;
    assert_eq!(status, 504, "{text}");
    assert!(took < std::time::Duration::from_secs(4), "took {took:?}");
}

/// A gateway answers 424 when its vendor failed, and Claude Code takes that as the final answer: it retries only 408,
/// 409, 429 and 5xx. The harness is told 503 instead (the gateway's status stays in a header), a `fallback` takes
/// over, and a vendor that refused the request is still a 424, for retrying it would only delay the error.
#[tokio::test]
async fn a_gateway_failure_is_told_as_a_503_so_the_harness_retries() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{
              "gateway": {{ "api": "messages", "baseUrl": "{base}/gateway" }},
              "gateway-chat": {{ "api": "chat", "baseUrl": "{base}/gateway" }},
              "refused": {{ "api": "messages", "baseUrl": "{base}/refused" }},
              "ok": {{ "api": "messages", "baseUrl": "{base}/ok" }} }}, "models": {{
              "down": {{ "provider": "gateway", "id": "d" }},
              "down-chat": {{ "provider": "gateway-chat", "id": "dc" }},
              "backed": {{ "provider": "gateway", "id": "b", "fallback": ["good"] }},
              "no": {{ "provider": "refused", "id": "r" }},
              "good": {{ "provider": "ok", "id": "g" }} }} }}"#
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let call = |model: &'static str| async move {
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
        let sent = res
            .headers()
            .get("x-mmate-upstream-status")
            .map(|v| v.to_str().unwrap().to_string());
        (res.status().as_u16(), sent, res.text().await.unwrap())
    };
    // Passed through and translated from a chat API: both say what the gateway said, in the body.
    for model in ["down", "down-chat"] {
        let (status, sent, text) = call(model).await;
        assert_eq!((status, sent.as_deref()), (503, Some("424")), "{model}");
        assert!(text.contains("Vendor request failed"), "{model}: {text}");
    }
    let (status, _, text) = call("backed").await;
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("answered by g"), "{text}");
    let (status, sent, text) = call("no").await;
    assert_eq!((status, sent), (424, None), "{text}");
}
