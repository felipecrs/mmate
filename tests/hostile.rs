//! The router between a client and a provider that misbehaves: answers cut off, errors in the
//! middle of a stream, garbage, HTML, nothing at all. The client must always get either an answer
//! that is whole or an error it can see, never a half answer that looks finished, and the router must
//! still be up afterwards. Clients that send garbage get an answer too.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use bytes::Bytes;
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};
use std::net::SocketAddr;

mod common;
use common::{Rng, request};

fn typed(events: &[Value]) -> String {
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect()
}

fn reply(status: u16, content_type: &str, body: impl Into<Body>) -> Response<Body> {
    Response::builder()
        .status(status)
        .header("content-type", content_type)
        .body(body.into())
        .unwrap()
}

/// A body that sends `first`, then, once the client has it, fails the way a dropped connection does.
fn reset(first: String) -> Body {
    Body::from_stream(futures_util::stream::unfold(0, move |step| {
        let first = first.clone();
        async move {
            match step {
                0 => Some((Ok(Bytes::from(first)), 1)),
                1 => {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                    Some((Err(std::io::Error::other("connection reset")), 2))
                }
                _ => None,
            }
        }
    }))
}

/// Set when the stream of the "forever" model is dropped: its client went away.
static FOREVER_DROPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Dropped;
impl Drop for Dropped {
    fn drop(&mut self) {
        FOREVER_DROPPED.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A model that never stops talking, one chunk every 20 ms.
fn forever(responses: bool) -> Body {
    let chunk = if responses {
        typed(&[json!({ "type": "response.output_text.delta", "delta": "more " })])
    } else {
        format!("data: {TEXT}\n\n")
    };
    Body::from_stream(futures_util::stream::unfold(Dropped, move |guard| {
        let chunk = chunk.clone();
        async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            Some((Ok::<_, std::io::Error>(Bytes::from(chunk)), guard))
        }
    }))
}

const TEXT: &str = r#"{"id":"c","choices":[{"delta":{"content":"partial answer"}}]}"#;
const TOOL: &str = r#"{"id":"c","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"ls","arguments":"{\"path\":"}}]}}]}"#;

/// The provider: its behaviour is the upstream model id the router asks for.
async fn provider(req: Request<Body>) -> Response<Body> {
    let responses = req.uri().path().ends_with("/responses");
    let anthropic = req.uri().path().ends_with("/messages");
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let streaming = body["stream"] == true;
    let mode = body["model"].as_str().unwrap_or("").to_string();
    const SSE: &str = "text/event-stream";
    if anthropic {
        let start = json!({ "type": "message_start", "message": { "id": "msg_1", "usage": { "input_tokens": 1 } } });
        let open = json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } });
        let delta = json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "partial answer" } });
        let end = [
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 2 } }),
            json!({ "type": "message_stop" }),
        ];
        let head = [start, open, delta];
        return match mode.as_str() {
            "ok" => reply(200, SSE, typed(&[&head[..], &end[..]].concat())),
            "cut" => reply(200, SSE, typed(&head)),
            "error" => reply(
                200,
                SSE,
                typed(
                    &[
                        &head[..],
                        &[json!({ "type": "error", "error": { "message": "boom" } })],
                    ]
                    .concat(),
                ),
            ),
            "reset" => reply(200, SSE, reset(typed(&head))),
            _ => reply(404, "text/plain", "no such model"),
        };
    }
    if responses {
        let delta = json!({ "type": "response.output_text.delta", "delta": "partial answer" });
        let done = json!({ "type": "response.completed", "response": { "status": "completed", "output": [{ "type": "message", "content": [{ "text": "whole answer" }] }], "usage": { "input_tokens": 1, "output_tokens": 2 } } });
        return match mode.as_str() {
            "ok" => reply(200, SSE, typed(&[delta, done])),
            "cut" => reply(200, SSE, typed(&[delta])),
            "reset" => reply(200, SSE, reset(typed(&[delta]))),
            "failed" => reply(
                200,
                SSE,
                typed(&[
                    delta,
                    json!({ "type": "response.failed", "response": { "error": { "message": "boom" } } }),
                ]),
            ),
            "garbage" => reply(200, SSE, "\u{0}\u{1}not sse\n\ndata: {{{{\ndata: [1,2\n"),
            "empty" => reply(200, SSE, ""),
            "html" => reply(502, "text/html", "<html><body>Bad gateway</body></html>"),
            "forever" => reply(200, SSE, forever(true)),
            _ => reply(404, "text/plain", "no such model"),
        };
    }
    let done = json!({ "id": "c", "choices": [{ "message": { "content": "whole answer" }, "finish_reason": "stop" }], "usage": { "prompt_tokens": 1, "completion_tokens": 2 } });
    let finish = r#"{"id":"c","choices":[{"delta":{},"finish_reason":"stop"}]}"#;
    match (mode.as_str(), streaming) {
        ("ok", false) => reply(200, "application/json", done.to_string()),
        ("ok", true) => reply(
            200,
            SSE,
            format!("data: {TEXT}\n\ndata: {finish}\n\ndata: [DONE]\n\n"),
        ),
        // Finished, but the last line never came: no [DONE].
        ("no_done", true) => reply(200, SSE, format!("data: {TEXT}\n\ndata: {finish}\n\n")),
        ("cut", true) => reply(200, SSE, format!("data: {TEXT}\n\n")),
        ("cut_tool", true) => reply(200, SSE, format!("data: {TOOL}\n\n")),
        ("reset", true) => reply(200, SSE, reset(format!("data: {TEXT}\n\n"))),
        ("error_chunk", true) => reply(
            200,
            SSE,
            format!(
                "data: {TEXT}\n\ndata: {}\n\n",
                json!({ "error": { "message": "boom" } })
            ),
        ),
        ("garbage", true) => reply(200, SSE, "\u{0}\u{1}not sse\n\ndata: {{{{\ndata: [1,2\n"),
        ("garbage", false) => reply(200, "application/json", "\u{0}\u{1}{{{{"),
        ("empty", _) => reply(200, "application/json", ""),
        ("html", _) => reply(502, "text/html", "<html><body>Bad gateway</body></html>"),
        // A 200 whose body is an error: some gateways do this.
        ("error_200", false) => reply(
            200,
            "application/json",
            json!({ "error": { "message": "boom", "code": 429 } }).to_string(),
        ),
        ("forever", true) => reply(200, SSE, forever(false)),
        ("huge_line", true) => reply(200, SSE, format!("data: {}", "x".repeat(8 << 20))),
        _ => reply(404, "text/plain", "no such model"),
    }
}

async fn start() -> SocketAddr {
    start_logging(std::path::Path::new("")).await
}

/// `audit`: where the router writes its audit log (empty: nowhere).
async fn start_logging(audit: &std::path::Path) -> SocketAddr {
    // SAFETY: set before any test thread reads it, to the same value every time.
    unsafe {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::set_var("CODEX_HOME", std::env::temp_dir().join("mmate-no-codex"));
        std::env::set_var(
            "MMATE_STATE",
            std::env::temp_dir().join(format!("mmate-hostile-{}", std::process::id())),
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(provider))
            .await
            .unwrap()
    });
    let mut models = vec![];
    for id in ["ok", "cut", "error", "reset"] {
        models.push(format!(
            r#""ant-{id}": {{ "provider": "ant", "id": "{id}" }}"#
        ));
    }
    for id in [
        "ok",
        "no_done",
        "cut",
        "cut_tool",
        "reset",
        "error_chunk",
        "garbage",
        "empty",
        "html",
        "error_200",
        "huge_line",
        "failed",
        "forever",
    ] {
        for p in ["chat", "resp"] {
            models.push(format!(
                r#""{p}-{id}": {{ "provider": "{p}", "id": "{id}" }}"#
            ));
        }
    }
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {audit}, "sources": {{ "codex": false }}, "providers": {{
            "chat": {{ "api": "chat", "baseUrl": "http://{base}/v1" }},
            "resp": {{ "api": "responses", "baseUrl": "http://{base}/v1" }},
            "ant": {{ "api": "messages", "baseUrl": "http://{base}" }} }},
            "models": {{ {} }} }}"#,
        models.join(","),
        audit = serde_json::to_string(audit).unwrap(),
    ))
    .unwrap();
    router::spawn(cfg).await.unwrap().0
}

struct Answer {
    status: u16,
    /// `None` when the connection broke while the body was read.
    body: Option<String>,
}

async fn ask(router: SocketAddr, body: Value) -> Answer {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let res = client
        .post(format!("http://{router}/v1/messages"))
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .body(body.to_string())
        .send()
        .await
        .unwrap_or_else(|e| panic!("no answer to {body}: {e}"));
    Answer {
        status: res.status().as_u16(),
        body: res.text().await.ok(),
    }
}

async fn alive(router: SocketAddr) {
    let res = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://{router}/__healthz"))
        .send()
        .await;
    assert!(res.is_ok_and(|r| r.status() == 200), "the router is gone");
}

fn hi(model: &str, stream: bool) -> Value {
    json!({ "model": model, "max_tokens": 50, "stream": stream, "messages": [{ "role": "user", "content": "hi" }] })
}

/// What the client can tell: the answer is whole, or it was told (an `error` event, an error status,
/// the connection breaking). The one outcome that must not exist is a half answer closed as a whole one.
fn failed(a: &Answer) -> bool {
    a.status >= 400 || a.body.as_ref().is_none_or(|b| b.contains("event: error"))
}

fn whole(a: &Answer) -> bool {
    a.status == 200
        && a.body
            .as_ref()
            .is_some_and(|b| b.contains("event: message_stop") && !b.contains("event: error"))
}

#[tokio::test]
async fn a_provider_that_breaks_never_makes_a_half_answer_look_finished() {
    let router = start().await;
    for p in ["chat", "resp"] {
        for id in [
            "cut",
            "cut_tool",
            "reset",
            "error_chunk",
            "garbage",
            "empty",
            "html",
            "failed",
            "no_done",
            "huge_line",
        ] {
            if p == "resp" && ["cut_tool", "error_chunk", "no_done", "huge_line"].contains(&id) {
                continue;
            }
            let model = format!("{p}-{id}");
            // Streaming: only a provider that finished gives a whole answer.
            let a = ask(router, hi(&model, true)).await;
            let body = a.body.clone().unwrap_or_default();
            if id == "no_done" {
                assert!(
                    whole(&a),
                    "{model}: a finished answer without [DONE] is still finished: {body}"
                );
            } else {
                assert!(
                    failed(&a) && !whole(&a),
                    "{model}: the client was not told it failed ({}):\n{}",
                    a.status,
                    &body[..body.len().min(600)]
                );
            }
            // Not streaming: a message with something in it, or an error status.
            let a = ask(router, hi(&model, false)).await;
            if a.status == 200 {
                let v: Value = serde_json::from_str(a.body.as_deref().unwrap_or(""))
                    .unwrap_or_else(|e| panic!("{model}: 200 but not JSON ({e}): {:?}", a.body));
                assert!(
                    v["type"] == "message"
                        && v["content"].as_array().is_some_and(|c| !c.is_empty()),
                    "{model}: a 200 with no answer in it: {v}"
                );
            }
            alive(router).await;
        }
    }
    // A 200 whose body is an error is an error.
    let a = ask(router, hi("chat-error_200", false)).await;
    assert!(
        a.status >= 400,
        "chat-error_200 answered {} {:?}",
        a.status,
        a.body
    );
    assert!(a.body.unwrap().contains("boom"));
}

#[tokio::test]
async fn a_provider_that_behaves_still_answers_whole() {
    let router = start().await;
    for p in ["chat", "resp"] {
        let a = ask(router, hi(&format!("{p}-ok"), true)).await;
        let body = a.body.unwrap();
        assert!(
            a.status == 200
                && body.contains("message_start")
                && body.contains("message_stop")
                && !body.contains("event: error"),
            "{p}: {body}"
        );
        let a = ask(router, hi(&format!("{p}-ok"), false)).await;
        let v: Value = serde_json::from_str(&a.body.unwrap()).unwrap();
        assert_eq!(v["content"][0]["text"], "whole answer", "{p}: {v}");
    }
}

#[tokio::test]
async fn a_client_that_sends_garbage_gets_an_answer_and_the_router_lives() {
    let router = start().await;
    let mut r = Rng(2024);
    for n in 0..400 {
        let mut body = request(&mut r);
        body["model"] = json!(["chat-ok", "resp-ok"][n % 2]);
        let a = ask(router, body.clone()).await;
        assert!(
            a.status < 600 && a.body.is_some(),
            "request {n} ({}): {body}",
            a.status
        );
    }
    // The other endpoints take garbage too: Codex's Responses front, the token count, and the
    // editor's completion and next edit routes, whose fields are sometimes of the wrong type.
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap();
    let wild = |r: &mut Rng, good: Value| {
        if r.below(4) == 0 {
            common::value(r, 2)
        } else {
            good
        }
    };
    for n in 0..300 {
        let (path, body) = match n % 6 {
            0 => ("/v1/messages/count_tokens", request(&mut r)),
            1 => ("/v1/responses", request(&mut r)),
            2 => ("/responses", request(&mut r)),
            3 => ("/__vscode/plan", common::object(&mut r, 2)),
            4 => {
                let (prefix, language, multiline) = (
                    wild(&mut r, json!("let a = ")),
                    wild(&mut r, json!("rust")),
                    wild(&mut r, json!(true)),
                );
                (
                    "/__complete",
                    json!({ "model": "chat-ok", "prefix": prefix, "suffix": wild(&mut r, json!("\n}")), "language": language, "path": "a.rs",
                    "multiline": multiline, "neighbors": wild(&mut r, json!([{ "path": "b.rs", "text": "x" }])) }),
                )
            }
            _ => {
                let (window, cursor, history) = (
                    wild(&mut r, json!({ "startLine": 3, "text": "a\nb\nc" })),
                    wild(&mut r, json!({ "line": 4, "character": 1 })),
                    wild(
                        &mut r,
                        json!([{ "path": "a", "line": 3, "before": "x", "after": "y" }]),
                    ),
                );
                (
                    "/__edit",
                    json!({ "model": "chat-ok", "path": "a.rs", "language": "rust", "window": window, "cursor": cursor, "history": history }),
                )
            }
        };
        let mut body = body;
        if n % 6 < 3 {
            body["model"] = json!(["chat-ok", "resp-ok", "chat-cut"][n % 3]);
        }
        let res = client
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap_or_else(|e| panic!("{path} gave no answer to {body}: {e}"));
        assert!(res.status().as_u16() < 600);
        let _ = res.bytes().await;
    }
    // `agy`'s front, with a Gemini request of wild parts, tools and settings.
    for n in 0..300 {
        let part = |r: &mut Rng| {
            let key = r.pick(&[
                "text",
                "thought",
                "thoughtSignature",
                "functionCall",
                "functionResponse",
                "inlineData",
                "fileData",
            ]);
            let good = match key {
                "functionCall" => json!({ "name": "f", "args": common::value(r, 2) }),
                "functionResponse" => {
                    json!({ "name": "f", "response": common::value(r, 2), "parts": common::value(r, 2) })
                }
                "inlineData" => json!({ "mimeType": "image/png", "data": common::value(r, 1) }),
                _ => common::text(r),
            };
            let mut part = json!({ "thoughtSignature": "eyJ0IjoiIiwicyI6IiJ9" });
            part[key] = wild(r, good);
            part
        };
        let content =
            json!({ "role": wild(&mut r, json!("model")), "parts": [part(&mut r), part(&mut r)] });
        let mut body =
            json!({ "contents": [content], "generationConfig": common::object(&mut r, 2) });
        let parameters = common::value(&mut r, 2);
        let declared =
            json!([{ "functionDeclarations": [{ "name": "f", "parameters": parameters }] }]);
        body["tools"] = wild(&mut r, declared);
        for key in ["systemInstruction", "toolConfig"] {
            if r.below(3) == 0 {
                body[key] = common::value(&mut r, 3);
            }
        }
        let model = ["chat-ok", "resp-ok", "chat-cut"][n % 3];
        let method = ["streamGenerateContent", "generateContent"][n / 3 % 2];
        let res = client
            .post(format!("http://{router}/v1beta/models/{model}:{method}"))
            .body(body.to_string())
            .send()
            .await
            .unwrap_or_else(|e| panic!("{model}:{method} gave no answer to {body}: {e}"));
        assert!(res.status().as_u16() < 600);
        res.bytes()
            .await
            .unwrap_or_else(|e| panic!("{model}:{method} broke off on {body}: {e}"));
    }
    // Not even JSON.
    for raw in [
        "",
        "{",
        "[]",
        "5",
        "\"x\"",
        "null",
        "{\"model\":5}",
        "{\"model\":\"chat-ok\",\"messages\":5}",
        "\u{0}\u{1}\u{2}",
    ] {
        let res = client
            .post(format!("http://{router}/v1/messages"))
            .body(raw)
            .send()
            .await
            .unwrap_or_else(|e| panic!("{raw:?}: {e}"));
        assert!(res.status().as_u16() < 600, "{raw:?}");
    }
    alive(router).await;
}

/// The audit log says which model answered and how, never what was said, whichever API the model
/// speaks and however the answer ended; and every request leaves one line.
#[tokio::test]
async fn the_audit_log_has_one_line_per_request_and_never_the_conversation() {
    let log =
        std::env::temp_dir().join(format!("mmate-hostile-audit-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&log);
    let router = start_logging(&log).await;
    let secrets = [
        "SYSTEM-SECRET-9001",
        "USER-SECRET-1234",
        "TOOL-SECRET-5678",
        "RESULT-SECRET-7788",
    ];
    let mut sent = 0;
    for p in ["chat", "resp"] {
        for id in [
            "ok",
            "cut",
            "reset",
            "garbage",
            "empty",
            "html",
            "failed",
            "error_chunk",
            "error_200",
        ] {
            for stream in [true, false] {
                let body = json!({ "model": format!("{p}-{id}"), "max_tokens": 5, "stream": stream,
                    "system": secrets[0],
                    "messages": [
                        { "role": "user", "content": secrets[1] },
                        { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "ls", "input": { "path": secrets[2] } }] },
                        { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": secrets[3] }] }] });
                ask(router, body).await;
                sent += 1;
            }
        }
    }
    // A line is written when its response body ends, a moment after the client has it.
    let mut text = String::new();
    for _ in 0..50 {
        text = std::fs::read_to_string(&log).unwrap_or_default();
        if text.lines().count() >= sent {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(
        text.lines().count(),
        sent,
        "one audit line per request:\n{text}"
    );
    for secret in secrets {
        assert!(!text.contains(secret), "{secret} reached the audit log");
    }
    for line in text.lines() {
        let v: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert!(v["status"].is_u64() && v["handle"].is_string(), "{line}");
    }
    let _ = std::fs::remove_file(&log);
}

/// A key in a provider's `baseUrl` (a query string, or `user:pass@`) is still a credential: it must not
/// reach the audit log, a debug dump or the error the client is shown.
#[tokio::test]
async fn a_key_in_a_providers_url_never_reaches_the_log_a_dump_or_the_client() {
    let dir = std::env::temp_dir().join(format!("mmate-url-secret-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("debug"), "\n").unwrap();
    let log = dir.join("audit.jsonl");
    // SAFETY: set before any test thread reads it, to the same value every time.
    unsafe { std::env::set_var("CODEX_HOME", std::env::temp_dir().join("mmate-no-codex")) };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let live = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(provider))
            .await
            .unwrap()
    });
    // A port nothing listens on.
    let dead = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let cfg = Config::parse(
        &json!({ "listen": { "port": 0 }, "auditLog": log, "sources": { "codex": false },
            "providers": {
                "live": { "api": "chat", "baseUrl": format!("http://user:URL-PASSWORD-1@{live}/v1?key=URL-KEY-1") },
                "dead": { "api": "chat", "baseUrl": format!("http://user:URL-PASSWORD-2@{dead}/v1?key=URL-KEY-2&api-version=2025-01-01") } },
            "models": { "up": { "provider": "live", "id": "html" }, "down": { "provider": "dead", "id": "ok" } } })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let mut seen = String::new();
    for model in ["up", "down"] {
        for stream in [true, false] {
            seen += &ask(router, hi(model, stream))
                .await
                .body
                .unwrap_or_default();
        }
    }
    let mut files = vec![log.clone()];
    files.extend(
        std::fs::read_dir(dir.join("dumps"))
            .unwrap()
            .map(|e| e.unwrap().path()),
    );
    assert!(
        files.len() > 1,
        "debug was on: the request to the live provider is dumped"
    );
    for f in files {
        seen += &std::fs::read_to_string(&f).unwrap_or_default();
    }
    for secret in ["URL-PASSWORD-1", "URL-PASSWORD-2", "URL-KEY-1", "URL-KEY-2"] {
        assert!(!seen.contains(secret), "{secret} leaked:\n{seen}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Esc in Claude Code closes the connection: the provider must stop generating then, or the user pays
/// for the rest of an answer nobody reads.
#[tokio::test]
async fn a_client_that_goes_away_stops_the_provider_too() {
    use std::sync::atomic::Ordering;
    let router = start().await;
    for p in ["chat", "resp"] {
        FOREVER_DROPPED.store(false, Ordering::SeqCst);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut res = client
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .body(hi(&format!("{p}-forever"), true).to_string())
            .send()
            .await
            .unwrap();
        assert!(
            res.chunk().await.unwrap().is_some(),
            "{p}: nothing streamed"
        );
        assert!(
            !FOREVER_DROPPED.load(Ordering::SeqCst),
            "{p}: dropped while still being read"
        );
        drop(res);
        let mut waited = 0;
        while !FOREVER_DROPPED.load(Ordering::SeqCst) && waited < 100 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            waited += 1;
        }
        assert!(
            FOREVER_DROPPED.load(Ordering::SeqCst),
            "{p}: the provider is still generating 5 s after the client left"
        );
    }
}

/// Many answers at once, each ending its own way, none leaking into another.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_streams_at_once_each_end_their_own_way() {
    let router = start().await;
    let kinds = ["ok", "cut", "error_chunk", "garbage", "no_done"];
    let mut jobs = vec![];
    for n in 0..150 {
        let (p, id) = (["chat", "resp"][n % 2], kinds[n % kinds.len()]);
        if p == "resp" && ["error_chunk", "no_done"].contains(&id) {
            continue;
        }
        jobs.push(tokio::spawn(async move {
            let a = ask(router, hi(&format!("{p}-{id}"), true)).await;
            (p, id, a)
        }));
    }
    let done = jobs.len();
    for job in jobs {
        let (p, id, a) = job.await.unwrap();
        if ["ok", "no_done"].contains(&id) {
            assert!(whole(&a), "{p}-{id}: {:?}", a.body);
        } else {
            assert!(failed(&a) && !whole(&a), "{p}-{id}: {:?}", a.body);
        }
    }
    assert!(done > 100);
    alive(router).await;
}

/// Codex speaks Responses to a model that is Anthropic's: a reply that breaks is `response.failed`
/// (Codex retries on that), and only a finished one is `response.completed`.
#[tokio::test]
async fn codex_is_told_when_an_anthropic_model_broke_off() {
    let router = start().await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for (id, want) in [
        ("ok", "response.completed"),
        ("cut", "response.failed"),
        ("error", "response.failed"),
        ("reset", "response.failed"),
    ] {
        let res = client
            .post(format!("http://{router}/v1/responses"))
            .header("content-type", "application/json")
            .body(json!({ "model": format!("ant-{id}"), "stream": true, "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }] }).to_string())
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let body = res.text().await.unwrap_or_default();
        // A connection that broke is a 502 that says so, or a stream that ends with nothing in it.
        let broke = id == "reset" && (status == 502 || status == 200 && body.is_empty());
        assert!(
            broke || status == 200 && body.contains(want),
            "ant-{id} should say {want} ({status}): {body}"
        );
        if id != "ok" {
            assert!(
                !body.contains("response.completed"),
                "ant-{id}: a broken reply was completed: {body}"
            );
        }
    }
}
