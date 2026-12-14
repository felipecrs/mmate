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

/// The audit line says which harness sent the request: Claude Code by its session header, the VS Code
/// extension by its own user agent (chat, a completion, a next edit), Copilot CLI by its user agent.
#[tokio::test]
async fn the_audit_log_names_the_harness_that_sent_each_request() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let log = std::env::temp_dir().join(format!("mmate-harness-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let cfg = Config::parse(
        &json!({ "listen": { "port": 0 }, "auditLog": log, "sources": { "codex": false },
            "providers": { "p": { "api": "messages", "baseUrl": base } },
            "models": { "m": { "provider": "p", "id": "m" } } })
        .to_string(),
    )
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::new();
    let post = |path: &'static str,
                headers: Vec<(&'static str, &'static str)>,
                body: serde_json::Value| {
        let client = client.clone();
        async move {
            let mut req = client
                .post(format!("http://{addr}{path}"))
                .header("content-type", "application/json");
            for (k, v) in headers {
                req = req.header(k, v);
            }
            req.body(body.to_string())
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
        }
    };
    let chat =
        json!({ "model": "m", "max_tokens": 5, "messages": [{ "role": "user", "content": "hi" }] });
    post(
        "/v1/messages",
        vec![
            ("x-claude-code-session-id", "s1"),
            ("user-agent", "claude-cli/2.0 (external, cli)"),
        ],
        chat.clone(),
    )
    .await;
    post(
        "/v1/messages",
        vec![("user-agent", "mmate-vscode")],
        chat.clone(),
    )
    .await;
    post(
        "/v1/messages",
        vec![("user-agent", "copilot/1.0 (cli)")],
        chat.clone(),
    )
    .await;
    post("/v1/messages", vec![("user-agent", "curl/8")], chat).await;
    let ask = json!({ "prefix": "let total = 1;\ntotal = ", "suffix": "\n", "language": "rust", "path": "a.rs" });
    post("/__complete", vec![("user-agent", "mmate-vscode")], ask).await;
    let edit = json!({ "path": "a.ts", "language": "typescript",
        "window": { "startLine": 0, "text": "let a = 1" }, "cursor": { "line": 0, "character": 9 },
        "history": [{ "path": "a.ts", "line": 0, "before": "let a = 0", "after": "let a = 1" }] });
    post("/__edit", vec![("user-agent", "mmate-vscode")], edit).await;

    let mut lines = vec![];
    for _ in 0..50 {
        lines = std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .collect();
        if lines.len() >= 6 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let harnesses: Vec<Option<&str>> = lines.iter().map(|l| l["harness"].as_str()).collect();
    let count = |h: Option<&str>| harnesses.iter().filter(|x| **x == h).count();
    assert_eq!(count(Some("claude")), 1, "{harnesses:?}");
    assert_eq!(count(Some("copilot")), 1, "{harnesses:?}");
    // The chat, the completion and the next edit.
    assert_eq!(count(Some("vscode")), 3, "{harnesses:?}");
    assert_eq!(
        count(None),
        1,
        "a client that does not say stays unnamed: {harnesses:?}"
    );
    let _ = std::fs::remove_file(&log);
}

/// An upstream that answers every request with `parts` of an event stream, each after its delay in milliseconds.
async fn serve_stream(parts: Vec<(u64, String)>) -> String {
    use futures_util::StreamExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(move |_: Request<Body>| {
        let parts = parts.clone();
        async move {
            let body = futures_util::stream::iter(parts).then(|(delay, part)| async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                Ok::<_, std::io::Error>(axum::body::Bytes::from(part))
            });
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(body))
                .unwrap()
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    base
}

/// The one audit line a router wrote to `log`, once it has.
async fn audit_line(log: &std::path::Path) -> serde_json::Value {
    for _ in 0..50 {
        if let Some(l) = std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .next()
        {
            return serde_json::from_str(l).unwrap();
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no audit line");
}

fn router_config(api: &str, base: &str, log: &std::path::Path) -> Config {
    let _ = std::fs::remove_file(log);
    Config::parse(
        &json!({ "listen": { "port": 0 }, "auditLog": log, "sources": { "codex": false },
            "providers": { "p": { "api": api, "baseUrl": base } },
            "models": { "m": { "provider": "p", "id": "v/m" } } })
        .to_string(),
    )
    .unwrap()
}

/// The audit line times the first token, not the first byte: OpenRouter sends comments while it waits for a
/// host, and the host that answered is named in the first chunk.
#[tokio::test]
async fn the_audit_log_times_the_first_token_and_names_the_host() {
    let chunk = |extra: serde_json::Value| {
        let mut v =
            json!({ "id": "c", "provider": "Fast\u{1b}[31m Host", "choices": [{ "delta": {} }] });
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        format!("data: {v}\n\n")
    };
    let first = chunk(json!({ "choices": [{ "delta": { "content": "hello" } }] }));
    let last = chunk(
        json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }], "usage": { "prompt_tokens": 3, "completion_tokens": 2 } }),
    );
    let base = serve_stream(vec![
        (0, ": OPENROUTER PROCESSING\n\n".to_string()),
        (500, first),
        (0, last),
        (0, "data: [DONE]\n\n".to_string()),
    ])
    .await;
    let log = std::env::temp_dir().join(format!("mmate-ttft-{}.jsonl", std::process::id()));
    let (addr, _h) = router::spawn(router_config("chat", &format!("{base}/v1"), &log))
        .await
        .unwrap();
    let res = reqwest::Client::new()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(
            json!({ "model": "m", "max_tokens": 5, "stream": true, "system": "be brief",
                "messages": [{ "role": "user", "content": "hi" }] })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert!(res.text().await.unwrap().contains("hello"));
    let line = audit_line(&log).await;
    // A control character in what a router says never reaches a terminal.
    assert_eq!(line["host"], "Fast[31m Host", "{line}");
    let ttfb = line["ttfbMs"].as_u64().expect("a first-token time");
    assert!(
        (450..).contains(&ttfb),
        "the comment before it counted as the first token: {ttfb} ms"
    );
    let _ = std::fs::remove_file(&log);
}

/// Codex's request to a provider that speaks Responses is passed through as it is, and so is the reply: the
/// first token is a `response.output_text.delta`, not Anthropic's event.
#[tokio::test]
async fn the_first_token_of_a_responses_stream_is_timed_too() {
    let event = |name: &str, data: serde_json::Value| format!("event: {name}\ndata: {data}\n\n");
    let base = serve_stream(vec![
        (0, event("response.created", json!({ "type": "response.created", "response": { "id": "r" } }))),
        (500, event("response.output_text.delta", json!({ "type": "response.output_text.delta", "delta": "hello" }))),
        (500, event("response.completed", json!({ "type": "response.completed", "response": { "id": "r", "usage": { "input_tokens": 3, "output_tokens": 30 } } }))),
    ])
    .await;
    let log = std::env::temp_dir().join(format!("mmate-ttft-resp-{}.jsonl", std::process::id()));
    let (addr, _h) = router::spawn(router_config("responses", &base, &log))
        .await
        .unwrap();
    let res = reqwest::Client::new()
        .post(format!("http://{addr}/v1/responses"))
        .header("content-type", "application/json")
        .body(json!({ "model": "m", "input": "hi", "stream": true }).to_string())
        .send()
        .await
        .unwrap();
    assert!(res.text().await.unwrap().contains("hello"));
    let line = audit_line(&log).await;
    let ttfb = line["ttfbMs"].as_u64().expect("a first-token time");
    assert!(
        (450..800).contains(&ttfb),
        "timed to the first byte or to the end, not the first token: {ttfb} ms {line}"
    );
    let _ = std::fs::remove_file(&log);
}

/// What a router makes of a chat stream is sent on as the first token arrives, not when the reply ends: the
/// hold waits for one token, no more.
#[tokio::test]
async fn the_first_token_reaches_the_client_before_the_reply_ends() {
    let delta = |text: &str| {
        format!(
            "data: {}\n\n",
            json!({ "id": "c", "choices": [{ "delta": { "content": text } }] })
        )
    };
    let base = serve_stream(vec![
        (0, delta("hello")),
        (1500, delta(" world")),
        (0, "data: [DONE]\n\n".to_string()),
    ])
    .await;
    let log = std::env::temp_dir().join(format!("mmate-early-{}.jsonl", std::process::id()));
    let (addr, _h) = router::spawn(router_config("chat", &format!("{base}/v1"), &log))
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let mut res = reqwest::Client::new()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(
            json!({ "model": "m", "max_tokens": 5, "stream": true,
                "messages": [{ "role": "user", "content": "hi" }] })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    let mut seen = String::new();
    while !seen.contains("hello") {
        seen += &String::from_utf8_lossy(&res.chunk().await.unwrap().expect("a chunk"));
    }
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1000),
        "the first token waited for the end of the reply: {:?}",
        started.elapsed()
    );
    let _ = std::fs::remove_file(&log);
}

/// A reply that is not streamed names its host too, and a client that leaves while its request waits for a
/// first token leaves a line that says so.
#[tokio::test]
async fn a_plain_reply_names_its_host_and_a_client_that_leaves_is_audited() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(|_: Request<Body>| async {
        Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "id": "c", "provider": "Plain Host", "model": "v/m",
                    "choices": [{ "message": { "role": "assistant", "content": "hello" }, "finish_reason": "stop" }],
                    "usage": { "prompt_tokens": 3, "completion_tokens": 2 } })
                .to_string(),
            ))
            .unwrap()
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let log = std::env::temp_dir().join(format!("mmate-plain-{}.jsonl", std::process::id()));
    let (addr, _h) = router::spawn(router_config("chat", &format!("{base}/v1"), &log))
        .await
        .unwrap();
    let body = json!({ "model": "m", "max_tokens": 5, "stream": false,
        "messages": [{ "role": "user", "content": "hi" }] })
    .to_string();
    let res = reqwest::Client::new()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(body.clone())
        .send()
        .await
        .unwrap();
    assert!(res.text().await.unwrap().contains("hello"));
    assert_eq!(audit_line(&log).await["host"], "Plain Host");
    let _ = std::fs::remove_file(&log);

    // A stream that never sends a token, and a client that gives up on it.
    let stalled = serve_stream(vec![(5000, ": late\n\n".to_string())]).await;
    let (addr, _h) = router::spawn(router_config("chat", &format!("{stalled}/v1"), &log))
        .await
        .unwrap();
    let gone = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(500))
        .build()
        .unwrap()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(body.replace("false", "true"))
        .send()
        .await;
    assert!(gone.is_err());
    let line = audit_line(&log).await;
    assert_eq!(line["status"], 0, "{line}");
    assert_eq!(
        line["error"], "the client left before the reply started",
        "{line}"
    );
    let _ = std::fs::remove_file(&log);
}
