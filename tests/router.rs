use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response};
use bytes::Bytes;
use futures_util::StreamExt;
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    headers: HashMap<String, String>,
    body: Option<Value>,
}

type Log = Arc<Mutex<Vec<Seen>>>;

fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: runs once before any test thread builds a client or reads the variable.
        unsafe {
            std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
            std::env::set_var("TEST_USER", "tester");
            // A test run inside a session of mmate must not send the router's own calls there.
            std::env::remove_var("MMATE_URL");
            // No Codex login of the machine running the tests adds models to the lists compared here.
            std::env::set_var("CODEX_HOME", std::env::temp_dir().join("mmate-no-codex"));
            std::env::set_var(
                "MMATE_STATE",
                std::env::temp_dir().join(format!("mmate-test-{}", std::process::id())),
            );
            // `/__refresh` reads the config again: never the one of the machine running the tests.
            std::env::set_var(
                "MMATE_CONFIG",
                std::env::temp_dir().join("mmate-no-config.jsonc"),
            );
        }
    });
}

/// Flips a flag when dropped: how a fake upstream notices its client went away.
struct DropFlag(Arc<AtomicBool>);
impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[derive(Clone)]
struct Fake {
    label: &'static str,
    seen: Log,
    dropped: Arc<AtomicBool>,
    slow: bool,
}

async fn fake_handler(State(f): State<Fake>, req: Request<Body>) -> Response<Body> {
    let path = req.uri().path().to_string();
    let headers = req
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    f.seen.lock().unwrap().push(Seen {
        path: path.clone(),
        headers,
        body: serde_json::from_slice(&bytes).ok(),
    });
    if f.label == "gateway"
        && serde_json::from_slice::<Value>(&bytes).is_ok_and(|b| b["fail"] == true)
    {
        return Response::builder()
            .status(500)
            .body(Body::from("down"))
            .unwrap();
    }
    if path.ends_with("/count_tokens") && f.label == "gateway" {
        return Response::builder()
            .status(404)
            .body(Body::from("no"))
            .unwrap();
    }
    // A Messages provider answers in JSON, in events only for a streamed request: the router reads what it passes on.
    let streamed = serde_json::from_slice::<Value>(&bytes).is_ok_and(|b| b["stream"] == true);
    if f.label == "gateway" && !streamed {
        return Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(r#"{"type":"message","content":[]}"#))
            .unwrap();
    }
    let guard = DropFlag(f.dropped.clone());
    let (label, slow) = (f.label, f.slow);
    let stream = futures_util::stream::iter(0..2).then(move |i| {
        let _keep = &guard;
        async move {
            if i == 1 {
                tokio::time::sleep(Duration::from_millis(if slow { 5000 } else { 150 })).await;
            }
            Ok::<_, Infallible>(Bytes::from(format!("data: \"{label}-{}\"\n\n", i + 1)))
        }
    });
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn fake(label: &'static str, slow: bool) -> (SocketAddr, Log, Arc<AtomicBool>) {
    let f = Fake {
        label,
        seen: Log::default(),
        dropped: Arc::default(),
        slow,
    };
    let (seen, dropped) = (f.seen.clone(), f.dropped.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(fake_handler).with_state(f))
            .await
            .unwrap()
    });
    (addr, seen, dropped)
}

struct Rig {
    router: SocketAddr,
    gateway: Log,
    anthropic: Log,
    anthropic_dropped: Arc<AtomicBool>,
}

async fn rig(audit: &str, slow_anthropic: bool) -> Rig {
    rig_with(audit, slow_anthropic, "auto").await
}

async fn rig_with(audit: &str, slow_anthropic: bool, count: &str) -> Rig {
    rig_fallback(audit, slow_anthropic, count, false).await
}

async fn rig_fallback(audit: &str, slow_anthropic: bool, count: &str, fallback: bool) -> Rig {
    init();
    // A path in JSON as text: a Windows path's backslashes would else be escapes.
    let audit = serde_json::to_string(audit).unwrap();
    let (gw, gateway, _) = fake("gateway", false).await;
    let (an, anthropic, anthropic_dropped) = fake("anthropic", slow_anthropic).await;
    let cfg = Config::parse(&format!(
        r#"{{
          // jsonc on purpose
          "listen": {{ "port": 0 }},
          "auditLog": {audit},
          "sources": {{ "codex": false }},
          "providers": {{ "gateway": {{
            "api": "messages",
            "countTokens": "{count}",
            "baseUrl": "http://{gw}/prefix/path/",
            "headers": {{ "x-static": "fixed", "x-from-env": "${{TEST_USER}}" }}
          }} }}, "models": {{
            "glm": {{ "provider": "gateway", "id": "vendor/glm", "vision": false, "imageModel": "flash" }},
            "flash": {{ "provider": "gateway", "id": "vendor/flash", "reasoning": {{
              "levels": ["low", "medium", "high", "xhigh", "max"], "map": {{ "max": "xhigh" }},
              "off": {{ "param": "thinking", "value": {{ "type": "disabled" }} }} }} }}
          }},
          "harnesses": {{ "claude": {{
            "anthropic": "http://{an}",
            "models": {{ "haiku": "flash", "sonnet": "glm", "claude-haiku-5-5": "flash" }},
            "native": {{ "haiku": "claude-haiku-x", "sonnet": "claude-sonnet-x" }},
            "fallbackToNative": {fallback}
          }} }},
          "profiles": {{ "u": {{ "model": "glm", "models": {{ "haiku": "flash" }} }} }},
        }}"#
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    Rig {
        router,
        gateway,
        anthropic,
        anthropic_dropped,
    }
}

async fn json(res: reqwest::Response) -> Value {
    serde_json::from_slice(&res.bytes().await.unwrap()).unwrap()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn call(r: &Rig, path: &str, body: Value) -> reqwest::Response {
    client()
        .post(format!("http://{}{path}", r.router))
        .header("content-type", "application/json")
        .header("anthropic-version", "2000-01-01")
        .header("authorization", "Bearer sk-ant-oat-SECRET-LOGIN")
        .header("x-api-key", "sk-ant-api-SECRET-KEY")
        .header("cookie", "session=SECRET-COOKIE")
        .header(
            "anthropic-beta",
            "oauth-2025-04-20,interleaved-thinking-2025-05-14",
        )
        .body(body.to_string())
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn provider_models_get_no_client_credentials() {
    let r = rig("", false).await;
    let text = call(
        &r,
        "/v1/messages",
        json!({ "model": "vendor/glm", "stream": true, "messages": [] }),
    )
    .await
    .text()
    .await
    .unwrap();
    assert!(text.contains("gateway-2"));
    let seen = r.gateway.lock().unwrap()[0].clone();
    assert_eq!(seen.path, "/prefix/path/v1/messages");
    for name in ["authorization", "x-api-key", "cookie", "anthropic-beta"] {
        assert!(!seen.headers.contains_key(name), "{name} leaked");
    }
    // The router's own, which the Messages API requires, not the client's.
    assert_eq!(seen.headers["anthropic-version"], "2023-06-01");
    assert!(!format!("{seen:?}").contains("SECRET"));
    assert_eq!(seen.headers["x-static"], "fixed");
    assert_eq!(seen.headers["x-from-env"], "tester");
    assert!(seen.headers["user-agent"].starts_with("mmate/"));
    assert!(r.anthropic.lock().unwrap().is_empty());
}

/// The upstream sends its second chunk only once the first has come through the router, so one that buffers the reply
/// never gets to the end of it, however fast or slow the machine is.
#[tokio::test]
async fn responses_are_streamed_not_buffered() {
    init();
    let (chunks, reply) = tokio::sync::mpsc::unbounded_channel::<Bytes>();
    let reply = Arc::new(Mutex::new(Some(reply)));
    let upstream = Router::new().fallback(move || {
        let reply = reply.lock().unwrap().take().expect("one request");
        let stream = futures_util::stream::unfold(reply, |mut reply| async move {
            let chunk = reply.recv().await?;
            Some((Ok::<_, Infallible>(chunk), reply))
        });
        let response = Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(stream))
            .unwrap();
        std::future::ready(response)
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
              "providers": {{ "gateway": {{ "api": "messages", "baseUrl": "http://{addr}" }} }},
              "models": {{ "glm": {{ "provider": "gateway", "id": "vendor/glm" }} }} }}"#
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();

    chunks.send("data: \"first\"\n\n".into()).unwrap();
    let first = async {
        let res = client()
            .post(format!("http://{router}/v1/messages"))
            .body(json!({ "model": "glm", "stream": true, "messages": [] }).to_string())
            .send()
            .await
            .unwrap();
        let mut stream = res.bytes_stream();
        (stream.next().await.unwrap().unwrap(), stream)
    };
    // Reached only by a router that waits for the whole reply: no measure of speed.
    let (first, rest) = tokio::time::timeout(Duration::from_secs(30), first)
        .await
        .expect("the first chunk was held back until the reply ended");
    assert_eq!(first, "data: \"first\"\n\n");

    chunks.send("data: \"second\"\n\n".into()).unwrap();
    drop(chunks);
    let rest: Vec<Bytes> = rest.map(Result::unwrap).collect().await;
    assert_eq!(rest.concat(), b"data: \"second\"\n\n");
}

#[tokio::test]
async fn a_picker_entry_runs_its_model() {
    let r = rig("", false).await;
    call(
        &r,
        "/v1/messages",
        json!({ "model": "claude-haiku-5-5", "messages": [] }),
    )
    .await
    .text()
    .await
    .unwrap();
    assert_eq!(
        r.gateway.lock().unwrap()[0].body.as_ref().unwrap()["model"],
        "vendor/flash"
    );
    assert!(r.anthropic.lock().unwrap().is_empty());
}

#[tokio::test]
async fn claude_takes_over_a_conversation_another_model_answered() {
    let dir = std::env::temp_dir().join(format!("mmate-takeover-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let audit = dir.join("audit.jsonl");
    let r = rig(audit.to_str().unwrap(), false).await;
    let messages = json!([
        { "role": "user", "content": "hi" },
        { "role": "assistant", "content": [{ "type": "thinking", "thinking": "hm", "signature": "" }] },
        { "role": "user", "content": "go" },
        { "role": "assistant", "content": [
            { "type": "thinking", "thinking": "hm", "signature": "rs:1:x" },
            { "type": "thinking", "thinking": "mine", "signature": "EqQB" },
            { "type": "tool_use", "id": "functions.Read:0", "name": "Read", "input": {} }] },
        { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "functions.Read:0", "content": "x" }] }
    ]);
    call(
        &r,
        "/v1/messages",
        json!({ "model": "claude-opus-5-5", "messages": messages }),
    )
    .await
    .text()
    .await
    .unwrap();
    let sent = r.anthropic.lock().unwrap()[0].body.clone().unwrap();
    assert_eq!(
        sent["messages"],
        json!([
            { "role": "user", "content": "hi" },
            { "role": "user", "content": "go" },
            { "role": "assistant", "content": [
                { "type": "thinking", "thinking": "mine", "signature": "EqQB" },
                { "type": "tool_use", "id": "functions_Read_0", "name": "Read", "input": {} }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "functions_Read_0", "content": "x" }] }
        ])
    );
    let line = line_of(&audit, |l| l["model"] == "claude-opus-5-5").await;
    assert_eq!(
        line["dropped"],
        json!(["another model's thinking"]),
        "{line}"
    );
}

#[tokio::test]
async fn a_picker_session_flips_between_the_gateway_and_claude_from_one_request_to_the_next() {
    use mmate::mode::{Mode, set};
    init();
    let r = rig("", false).await;
    set(Some(Mode::Native), None, Some("s-flip")).unwrap();
    call(
        &r,
        "/v1/messages",
        session_body("claude-haiku-5-5", "s-flip", json!({})),
    )
    .await
    .text()
    .await
    .unwrap();
    let anthropic = r.anthropic.lock().unwrap().clone();
    assert_eq!(anthropic.len(), 1);
    assert_eq!(
        anthropic[0].body.as_ref().unwrap()["model"],
        "claude-haiku-5-5",
        "the id the client asked for, unchanged"
    );
    assert!(
        anthropic[0]
            .body
            .as_ref()
            .unwrap()
            .get("safeguards")
            .is_some(),
        "Claude keeps its own fields"
    );
    assert!(
        r.gateway.lock().unwrap().is_empty(),
        "nothing may reach the gateway unasked"
    );

    set(Some(Mode::On), None, Some("s-flip")).unwrap();
    call(
        &r,
        "/v1/messages",
        session_body("claude-haiku-5-5", "s-flip", json!({})),
    )
    .await
    .text()
    .await
    .unwrap();
    set(None, None, Some("s-flip")).unwrap();
    assert_eq!(
        r.gateway.lock().unwrap()[0].body.as_ref().unwrap()["model"],
        "vendor/flash"
    );
    assert_eq!(r.anthropic.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn an_image_in_the_latest_message_goes_to_the_image_model_and_only_then() {
    let r = rig("", false).await;
    let image = json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } });
    let ask = |messages: Value| json!({ "model": "glm", "messages": messages });
    call(
        &r,
        "/v1/messages",
        ask(json!([{ "role": "user", "content": [image.clone()] }])),
    )
    .await
    .text()
    .await
    .unwrap();
    call(
        &r,
        "/v1/messages",
        ask(json!([
            { "role": "user", "content": [image] },
            { "role": "assistant", "content": "a cat" },
            { "role": "user", "content": "and now?" }
        ])),
    )
    .await
    .text()
    .await
    .unwrap();
    let seen = r.gateway.lock().unwrap();
    assert_eq!(seen[0].body.as_ref().unwrap()["model"], "vendor/flash");
    assert_eq!(
        seen[0].body.as_ref().unwrap()["messages"][0]["content"][0]["type"],
        "image"
    );
    assert_eq!(seen[1].body.as_ref().unwrap()["model"], "vendor/glm");
    assert!(
        seen[1]
            .body
            .as_ref()
            .unwrap()
            .to_string()
            .contains("cannot read images")
    );
}

async fn count(r: &Rig) -> reqwest::Response {
    call(
        r,
        "/v1/messages/count_tokens",
        json!({ "model": "vendor/glm", "messages": [{ "role": "user", "content": "hello" }] }),
    )
    .await
}

#[tokio::test]
async fn auto_count_tokens_estimates_when_the_provider_has_no_endpoint() {
    let r = rig_with("", false, "auto").await;
    let res = count(&r).await;
    assert_eq!(res.status(), 200);
    assert!(json(res).await["input_tokens"].as_u64().unwrap() > 0);
    assert_eq!(r.gateway.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn estimate_count_tokens_never_asks_the_provider() {
    let r = rig_with("", false, "local").await;
    assert_eq!(count(&r).await.status(), 200);
    assert!(r.gateway.lock().unwrap().is_empty());
}

#[tokio::test]
async fn forward_count_tokens_relays_the_provider_answer() {
    let r = rig_with("", false, "provider").await;
    assert_eq!(count(&r).await.status(), 404);
}

#[tokio::test]
async fn other_models_go_to_anthropic_with_credentials_untouched() {
    let r = rig("", false).await;
    call(
        &r,
        "/v1/messages",
        json!({ "model": "claude-opus-5-5", "messages": [] }),
    )
    .await
    .text()
    .await
    .unwrap();
    let seen = r.anthropic.lock().unwrap()[0].clone();
    assert_eq!(seen.path, "/v1/messages");
    assert_eq!(
        seen.headers["authorization"],
        "Bearer sk-ant-oat-SECRET-LOGIN"
    );
    assert!(seen.headers["anthropic-beta"].contains("oauth-2025-04-20"));
    assert!(r.gateway.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_thread_is_continued_on_claude_only() {
    let r = rig("", false).await;
    let continued =
        |model: &str| json!({ "model": model, "thread": { "type": "continue" }, "messages": [] });
    // A model of the user's holds no thread: Claude Code is told so, and nothing reaches the provider.
    let res = call(&r, "/v1/messages", continued("haiku")).await;
    assert_eq!(res.status(), 404);
    assert_eq!(
        json(res).await["error"]["details"]["error_code"],
        "thread_not_found"
    );
    assert!(r.gateway.lock().unwrap().is_empty());
    call(&r, "/v1/messages", continued("claude-opus-5-5"))
        .await
        .text()
        .await
        .unwrap();
    let seen = r.anthropic.lock().unwrap()[0].body.clone().unwrap();
    assert_eq!(seen["thread"]["type"], "continue");

    // A thread's own path is a model call too, whether or not the body says `thread`. One that names no model
    // cannot be told apart, so it is not passed on either.
    let path = "/v1/messages/threads/msg_1/messages";
    for body in [
        continued("haiku"),
        json!({ "model": "haiku", "messages": [] }),
        json!({ "messages": [] }),
    ] {
        let res = call(&r, path, body).await;
        assert_eq!(res.status(), 404);
        assert_eq!(
            json(res).await["error"]["details"]["error_code"],
            "thread_not_found"
        );
    }
    assert!(r.gateway.lock().unwrap().is_empty());
    call(
        &r,
        path,
        json!({ "model": "claude-opus-5-5", "messages": [] }),
    )
    .await
    .text()
    .await
    .unwrap();
    let anthropic = r.anthropic.lock().unwrap();
    assert_eq!((anthropic.len(), anthropic[1].path.as_str()), (2, path));
}

#[tokio::test]
async fn a_cooldown_is_the_model_that_failed() {
    init();
    let (good, _, _) = fake("gateway", false).await;
    let (dead, dead_hits) = counting(500, None).await;
    // Answers 500 once, then 200.
    let flaky = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flaky_addr = flaky.local_addr().unwrap();
    let flaky_hits = Arc::new(AtomicUsize::new(0));
    let counted = flaky_hits.clone();
    let reply = move || async move {
        let first = counted.fetch_add(1, Ordering::SeqCst) == 0;
        let status = if first { 500 } else { 200 };
        let body = r#"{"type":"message","role":"assistant","content":[]}"#;
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Body::from(body))
            .unwrap()
    };
    tokio::spawn(async move {
        axum::serve(flaky, Router::new().fallback(reply))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
          "providers": {{
            "good": {{ "api": "messages", "baseUrl": "http://{good}" }},
            "dead": {{ "api": "messages", "baseUrl": "http://{dead}" }},
            "flaky": {{ "api": "messages", "baseUrl": "http://{flaky_addr}" }}
          }},
          "models": {{
            "ok": {{ "provider": "good", "id": "o" }},
            "seer": {{ "provider": "dead", "id": "s", "vision": true }},
            "blind": {{ "provider": "good", "id": "b", "vision": false, "imageModel": "seer", "fallback": ["ok"] }},
            "chained": {{ "provider": "dead", "id": "c", "fallback": ["ok"] }},
            "shaky": {{ "provider": "flaky", "id": "f", "fallback": ["ok"] }},
            "after": {{ "provider": "dead", "id": "a", "fallback": ["shaky"] }},
            "spoken": {{ "provider": "dead", "id": "p", "fallback": ["shaky"] }}
          }} }}"#
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg.clone()).await.unwrap();
    let send = async |path: &str, model: &str, content: serde_json::Value| {
        let body = json!({ "model": model, "messages": [{ "role": "user", "content": content }] });
        let res = client()
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let who = res.headers().get("x-mmate-model").cloned();
        assert_eq!(res.status(), 200, "{model}");
        res.bytes().await.unwrap();
        who.unwrap()
    };
    let text = async |model: &str| send("/v1/messages", model, json!("hi")).await;
    let hits = |counter: &AtomicUsize| counter.swap(0, Ordering::SeqCst);

    // A failing `imageModel` leaves the model that asked for it alone.
    let image = json!([{ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA==" } }]);
    assert_eq!(send("/v1/messages", "blind", image.clone()).await, "ok");
    assert_eq!(text("blind").await, "blind");
    assert_eq!(send("/v1/messages", "blind", image).await, "ok");
    assert_eq!(hits(&dead_hits), 1);
    // A success ends the cooldown.
    assert_eq!(text("shaky").await, "ok");
    assert_eq!(text("after").await, "shaky");
    assert_eq!(text("shaky").await, "shaky");
    assert_eq!(flaky_hits.load(Ordering::SeqCst), 3);
    // Chat completions skip too.
    hits(&dead_hits);
    for _ in 0..2 {
        send("/v1/chat/completions", "spoken", json!("hi")).await;
    }
    assert_eq!(hits(&dead_hits), 1);
}

/// A tool call written as text, or a malformed one, is the model's slip: the provider is up.
#[tokio::test]
async fn a_models_own_slip_starts_no_cooldown() {
    init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    let slips = Arc::new(AtomicUsize::new(0));
    let counted = slips.clone();
    let reply = move |uri: axum::http::Uri| async move {
        let path = uri.path().to_string();
        let said = |body: serde_json::Value| body.to_string();
        let slip = json!({ "candidates": [{ "content": { "role": "model", "parts": [] },
            "finishReason": "MALFORMED_FUNCTION_CALL" }] });
        let (kind, body) = if path.contains("/v1/messages") {
            let ok = json!({ "type": "message", "role": "assistant", "content": [] });
            ("application/json", said(ok))
        } else {
            counted.fetch_add(1, Ordering::SeqCst);
            if path.ends_with("/chat/completions") {
                let leaked = json!({ "role": "assistant", "content": "Now.<tool_call>`true`\n</tool_call>" });
                let body = json!({ "choices": [{ "message": leaked, "finish_reason": "stop" }] });
                ("application/json", said(body))
            } else if path.contains(":streamGenerateContent") {
                ("text/event-stream", format!("data: {slip}\n\n"))
            } else {
                ("application/json", said(slip))
            }
        };
        Response::builder()
            .header("content-type", kind)
            .body(Body::from(body))
            .unwrap()
    };
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(reply))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
          "providers": {{
            "g": {{ "api": "gemini", "baseUrl": "http://{up}/v1beta" }},
            "c": {{ "api": "chat", "baseUrl": "http://{up}" }},
            "ok": {{ "api": "messages", "baseUrl": "http://{up}" }}
          }},
          "models": {{
            "gem": {{ "provider": "g", "id": "gemini-x", "fallback": ["ok"] }},
            "texty": {{ "provider": "c", "id": "t", "fallback": ["ok"] }},
            "ok": {{ "provider": "ok", "id": "o" }}
          }} }}"#
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let send = async |path: &str, model: &str, stream: bool| {
        let body = json!({ "model": model, "stream": stream, "messages": [{ "role": "user", "content": "hi" }] });
        let res = client()
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        res.bytes().await.unwrap();
    };
    for (path, model, stream) in [
        ("/v1/messages", "gem", false),
        ("/v1/messages", "gem", true),
        ("/v1/chat/completions", "gem", false),
        ("/v1/messages", "texty", false),
    ] {
        for _ in 0..2 {
            send(path, model, stream).await;
        }
        assert_eq!(
            slips.swap(0, Ordering::SeqCst),
            2,
            "{path} {model} {stream}"
        );
    }
}

#[tokio::test]
async fn a_config_reload_tries_every_model_again() {
    init();
    let (good, _, _) = fake("gateway", false).await;
    let (dead, dead_hits) = counting(500, None).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
          "providers": {{
            "good": {{ "api": "messages", "baseUrl": "http://{good}" }},
            "dead": {{ "api": "messages", "baseUrl": "http://{dead}" }}
          }},
          "models": {{
            "ok": {{ "provider": "good", "id": "o" }},
            "chained": {{ "provider": "dead", "id": "c", "fallback": ["ok"] }}
          }} }}"#
    ))
    .unwrap();
    let (app, state) = router::app(cfg.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ask = async || {
        let res = client()
            .post(format!("http://{addr}/v1/messages"))
            .header("content-type", "application/json")
            .body(json!({ "model": "chained", "messages": [] }).to_string())
            .send()
            .await
            .unwrap();
        res.bytes().await.unwrap();
    };
    ask().await;
    ask().await;
    assert_eq!(dead_hits.load(Ordering::SeqCst), 1);
    state.reload(cfg);
    ask().await;
    assert_eq!(dead_hits.load(Ordering::SeqCst), 2);
}

/// A provider that answers every request with `status` and the `retry-after` given, counting them.
async fn counting(status: u16, wait: Option<&'static str>) -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let reply = move || async move {
        counted.fetch_add(1, Ordering::SeqCst);
        let mut res = Response::builder().status(status);
        if let Some(wait) = wait {
            res = res.header("retry-after", wait);
        }
        res.body(Body::from(r#"{"error":{"message":"no"}}"#))
            .unwrap()
    };
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(reply))
            .await
            .unwrap()
    });
    (addr, hits)
}

#[tokio::test]
async fn a_model_that_cannot_is_skipped_for_a_while() {
    init();
    let (good, gateway, _) = fake("gateway", false).await;
    let (an, anthropic, _) = fake("anthropic", false).await;
    let (dead, dead_hits) = counting(500, None).await;
    let (limited, limited_hits) = counting(429, None).await;
    let (back, back_hits) = counting(503, Some("0")).await;
    let (brief, brief_hits) = counting(500, Some("1")).await;
    let config = |cooldown: &str| {
        Config::parse(&format!(
            r#"{{
          "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, {cooldown}
          "providers": {{
            "good": {{ "api": "messages", "baseUrl": "http://{good}" }},
            "dead": {{ "api": "messages", "baseUrl": "http://{dead}" }},
            "limited": {{ "api": "messages", "baseUrl": "http://{limited}" }},
            "back": {{ "api": "messages", "baseUrl": "http://{back}" }},
            "brief": {{ "api": "messages", "baseUrl": "http://{brief}" }}
          }},
          "models": {{
            "ok": {{ "provider": "good", "id": "o" }},
            "chained": {{ "provider": "dead", "id": "c", "fallback": ["ok"] }},
            "back": {{ "provider": "back", "id": "b", "fallback": ["ok"] }},
            "brief": {{ "provider": "brief", "id": "r", "fallback": ["ok"] }},
            "both": {{ "provider": "limited", "id": "l", "fallback": ["dead"] }},
            "dead": {{ "provider": "dead", "id": "d" }},
            "limited": {{ "provider": "limited", "id": "m" }},
            "mixed": {{ "provider": "good", "id": "x", "fallback": ["dead"] }}
          }},
          "harnesses": {{ "claude": {{
            "anthropic": "http://{an}",
            "models": {{ "haiku": "dead", "sonnet": "limited", "opus": "mixed" }},
            "native": {{ "haiku": "claude-haiku-x", "sonnet": "claude-sonnet-x", "opus": "claude-opus-x" }},
            "fallbackToNative": true
          }} }}
        }}"#
        ))
        .unwrap()
    };
    let (router, _handle) = router::spawn(config("")).await.unwrap();
    let ask = async |router: SocketAddr, model: &str| {
        let res = client()
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .body(json!({ "model": model, "messages": [] }).to_string())
            .send()
            .await
            .unwrap();
        let status = res.status();
        res.bytes().await.unwrap();
        status
    };
    let hits = |counter: &AtomicUsize| counter.swap(0, Ordering::SeqCst);

    // A chain goes past it, and a `retry-after` of nothing leaves no cooldown.
    for _ in 0..2 {
        assert_eq!(ask(router, "chained").await, 200);
        assert_eq!(ask(router, "back").await, 200);
    }
    assert_eq!((hits(&dead_hits), hits(&back_hits)), (1, 2));
    assert_eq!(gateway.lock().unwrap().len(), 4);
    // The provider's `retry-after` replaces `cooldownSeconds`.
    for wait in [0, 0, 1100] {
        tokio::time::sleep(Duration::from_millis(wait)).await;
        assert_eq!(ask(router, "brief").await, 200);
    }
    assert_eq!(hits(&brief_hits), 2);
    // The last of a chain is tried all the same, and so is a model asked for by itself.
    for _ in 0..2 {
        assert_eq!(ask(router, "both").await, 500);
        assert_eq!(ask(router, "dead").await, 500);
    }
    assert_eq!((hits(&limited_hits), hits(&dead_hits)), (1, 4));

    // An alias with `fallbackToNative` goes straight to Claude, but not over a rate limit.
    let (router, _other) = router::spawn(config("")).await.unwrap();
    for _ in 0..2 {
        assert_eq!(ask(router, "claude-haiku-9").await, 200);
        assert_eq!(ask(router, "claude-sonnet-9").await, 429);
    }
    assert_eq!((hits(&dead_hits), hits(&limited_hits)), (1, 2));
    assert_eq!(anthropic.lock().unwrap().len(), 2);
    // Only its fallback is cooling: the model itself answers, not Claude.
    assert_eq!(ask(router, "claude-opus-9").await, 200);
    assert_eq!(anthropic.lock().unwrap().len(), 2);

    let (router, _off) = router::spawn(config(r#""cooldownSeconds": 0,"#))
        .await
        .unwrap();
    for _ in 0..2 {
        assert_eq!(ask(router, "chained").await, 200);
    }
    assert_eq!(hits(&dead_hits), 2);
}

/// Claude Code's review of a subagent's work holds the subagent's whole conversation.
#[tokio::test]
async fn anthropic_does_not_review_a_model_of_the_users() {
    let audit = std::env::temp_dir().join(format!("mmate-held-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let r = rig(audit.to_str().unwrap(), false).await;
    let path = "/v1/messages/evaluate_safeguards";
    let of = |model: &str| json!({ "model": model, "messages": [] });
    // An upstream id (what a reply of theirs names), a model, a mapped alias, a mapped Claude id, a mapped family,
    // an unknown name.
    for model in [
        "vendor/glm",
        "glm",
        "haiku",
        "claude-haiku-5-5",
        "claude-haiku-9",
        "other",
    ] {
        assert_eq!(call(&r, path, of(model)).await.status(), 404, "{model}");
    }
    assert!(r.anthropic.lock().unwrap().is_empty());
    assert!(r.gateway.lock().unwrap().is_empty());
    // Nor one whose owner cannot be told: no model, or a body that cannot be read.
    let unnamed = json!({ "messages": [] });
    assert_eq!(call(&r, path, unnamed).await.status(), 404);
    let unread = client()
        .post(format!("http://{}{path}", r.router))
        .body("not JSON")
        .send()
        .await
        .unwrap();
    assert_eq!(unread.status(), 404);
    assert!(r.anthropic.lock().unwrap().is_empty());
    // Nor does `mmate status` count them as failed requests.
    let logged = std::fs::read_to_string(&audit).unwrap_or_default();
    assert_eq!(logged, "");
    // A Claude model's goes on unchanged, as does what holds no conversation.
    for (path, body) in [
        (path, of("claude-opus-5-5")),
        ("/v1/messages/batches", json!({ "requests": [] })),
    ] {
        call(&r, path, body.clone()).await.text().await.unwrap();
        let anthropic = r.anthropic.lock().unwrap();
        let seen = anthropic.last().unwrap();
        assert_eq!(
            (seen.path.as_str(), seen.body.as_ref()),
            (path, Some(&body))
        );
    }
    let _ = std::fs::remove_file(&audit);
}

/// A reply of a provider's Claude model names a Claude id too: its session tells the two apart.
#[tokio::test]
async fn a_providers_claude_model_holds_back_its_own_sessions_reviews() {
    init();
    let (gw, _, _) = fake("gateway", false).await;
    let (an, anthropic, _) = fake("anthropic", false).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "sources": {{ "codex": false }},
          "providers": {{ "g": {{ "api": "messages", "baseUrl": "http://{gw}" }} }},
          "models": {{ "big": {{ "provider": "g", "id": "claude-opus-x" }} }},
          "harnesses": {{ "claude": {{ "anthropic": "http://{an}" }} }} }}"#
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let send = async |session: &str, path: &str, model: &str| {
        client()
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", session)
            .body(json!({ "model": model, "messages": [] }).to_string())
            .send()
            .await
            .unwrap()
            .status()
    };
    let review = "/v1/messages/evaluate_safeguards";
    send("mine", "/v1/messages", "big").await;
    assert_eq!(send("mine", review, "claude-opus-x").await, 404);
    assert!(anthropic.lock().unwrap().is_empty());
    // The same id in a session that never had it from the provider is Claude's.
    assert_eq!(send("other", review, "claude-opus-x").await, 200);
    assert_eq!(anthropic.lock().unwrap().len(), 1);
}

/// A provider that answers every request with `status`, asking to be left alone for 42 s.
async fn refusing(status: u16) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let reply = move || async move {
        Response::builder()
            .status(status)
            .header("retry-after", "42")
            .body(Body::from(r#"{"error":{"message":"no"}}"#))
            .unwrap()
    };
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(reply))
            .await
            .unwrap()
    });
    addr
}

#[tokio::test]
async fn a_failed_alias_goes_to_claude_whatever_its_api_chain_or_silence() {
    init();
    let (an, anthropic, _) = fake("anthropic", false).await;
    let (down, limited) = (refusing(500).await, refusing(429).await);
    let gone = refusing(404).await;
    // Takes connections and never answers one.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hung = silent.local_addr().unwrap();
    // The config with the aliases `aliases`, so that each way of failing gets one.
    let config = |aliases: &str| {
        Config::parse(&format!(
            r#"{{
          "listen": {{ "port": 0 }},
          "auditLog": "",
          "sources": {{ "codex": false }},
          "providers": {{
            "down": {{ "api": "chat", "baseUrl": "http://{down}" }},
            "limited": {{ "api": "chat", "baseUrl": "http://{limited}" }},
            "plain": {{ "api": "messages", "baseUrl": "http://{down}" }},
            "gone": {{ "api": "messages", "baseUrl": "http://{gone}" }},
            "strict": {{ "api": "messages", "baseUrl": "http://{hung}", "timeoutSeconds": 1,
              "countTokens": "provider" }},
            "hung": {{ "api": "messages", "baseUrl": "http://{hung}", "timeoutSeconds": 1 }}
          }},
          "models": {{
            "down": {{ "provider": "down", "id": "d" }},
            "limited": {{ "provider": "limited", "id": "l" }},
            "chained": {{ "provider": "plain", "id": "c", "fallback": ["down"] }},
            "hung": {{ "provider": "hung", "id": "h" }},
            "strict": {{ "provider": "strict", "id": "s" }},
            "lone": {{ "provider": "gone", "id": "a" }},
            "missing": {{ "provider": "gone", "id": "m", "fallback": ["down"] }}
          }},
          "harnesses": {{ "claude": {{
            "anthropic": "http://{an}",
            "models": {aliases},
            "native": {{ "haiku": "claude-haiku-x", "sonnet": "claude-sonnet-x", "opus": "claude-opus-x" }},
            "fallbackToNative": true
          }} }}
        }}"#
        ))
        .unwrap()
    };
    let (router, _handle) = router::spawn(config(
        r#"{ "haiku": "down", "sonnet": "chained", "opus": "hung" }"#,
    ))
    .await
    .unwrap();
    let (second, _handle2) = router::spawn(config(r#"{ "haiku": "missing", "sonnet": "lone" }"#))
        .await
        .unwrap();
    let send_to = async |router: SocketAddr, path: &str, model: &str| {
        let body = json!({ "model": model, "max_tokens": 8, "input": "hi",
            "messages": [{ "role": "user", "content": "hi" }] });
        let res = client()
            .post(format!("http://{router}{path}"))
            .header("anthropic-version", "2000-01-01")
            .header("content-type", "application/json")
            .body(body.to_string())
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .unwrap();
        let wait = res.headers().get("retry-after").cloned();
        (res.status().as_u16(), wait, res.text().await.unwrap())
    };
    let send = async |path: &str, model: &str| send_to(router, path, model).await;

    // The count of a provider that says nothing is estimated once its time is up.
    let (status, _, text) = send("/v1/messages/count_tokens", "mmate-opus").await;
    assert_eq!(status, 200);
    assert!(text.contains("input_tokens"), "{text}");
    // One that must be asked is a 504.
    assert_eq!(send("/v1/messages/count_tokens", "strict").await.0, 504);

    // A 404 stops a chain there, and Claude is not asked in place of the rest of it.
    assert_eq!(send_to(second, "/v1/messages", "mmate-haiku").await.0, 404);
    assert!(anthropic.lock().unwrap().is_empty());
    // A model with no chain has nothing else to try.
    assert_eq!(send_to(second, "/v1/messages", "mmate-sonnet").await.0, 200);
    anthropic.lock().unwrap().clear();

    for (alias, claude) in [
        ("mmate-haiku", "claude-haiku-x"),
        ("mmate-sonnet", "claude-sonnet-x"),
        ("mmate-opus", "claude-opus-x"),
    ] {
        let (status, _, text) = send("/v1/messages", alias).await;
        assert_eq!(status, 200, "{alias}: {text}");
        let seen = anthropic.lock().unwrap().last().unwrap().body.clone();
        assert_eq!(seen.unwrap()["model"], claude);
    }

    // A translated model's 429 says how long to wait, and it is no reason to spend the subscription.
    for path in ["/v1/messages", "/v1/responses", "/v1/chat/completions"] {
        let (status, wait, _) = send(path, "limited").await;
        assert_eq!(status, 429, "{path}");
        assert_eq!(wait.expect(path), "42", "{path}");
    }
    // A continued thread is sent back whole, not to Claude: that 404 is the router's own.
    let res = client()
        .post(format!("http://{router}/v1/messages"))
        .body(
            json!({ "model": "mmate-haiku", "thread": { "type": "continue" }, "messages": [] })
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 404);
    assert_eq!(anthropic.lock().unwrap().len(), 3);
}

/// The ChatGPT plan as far as `fallbackToNative` meets it: it reads only reasoning it encrypted itself (`gpt:`), and
/// answers a 400 to a request that holds any other, or two items of one id. A model named `…overloaded` is a 503.
async fn chatgpt() -> (SocketAddr, Log) {
    let seen = Log::default();
    let log = seen.clone();
    let handler = move |req: Request<Body>| {
        let log = log.clone();
        async move {
            let path = req.uri().path().to_string();
            let headers = HashMap::new();
            let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let foreign = body["input"].as_array().is_some_and(|input| {
                input.iter().any(|i| {
                    i["type"] == "reasoning"
                        && !i["encrypted_content"].as_str().unwrap().starts_with("gpt:")
                })
            });
            let items = body["input"].as_array().into_iter().flatten();
            let mut ids: Vec<&str> = items.filter_map(|i| i["id"].as_str()).collect();
            let all = ids.len();
            ids.sort();
            ids.dedup();
            let twice = ids.len() < all;
            let long = body["input"].to_string().contains("too long");
            let overloaded = body["model"].as_str().unwrap().ends_with("overloaded");
            log.lock().unwrap().push(Seen {
                path,
                headers,
                body: Some(body),
            });
            let refused = |message: &str, code: &str| {
                let error =
                    json!({ "message": message, "type": "invalid_request_error", "code": code });
                (400, json!({ "error": error }))
            };
            let (status, reply) = if overloaded {
                (503, json!({ "error": { "message": "overloaded" } }))
            } else if twice {
                refused("Duplicate item found with id msg_1.", "duplicate")
            } else if foreign {
                refused(
                    "The encrypted content gAAA...aLY= could not be verified.",
                    "invalid_encrypted_content",
                )
            } else if long {
                refused(
                    "Your input exceeds the context window of this model.",
                    "context_length_exceeded",
                )
            } else {
                (
                    200,
                    json!({ "id": "resp_1", "status": "completed", "output": [] }),
                )
            };
            Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(Body::from(reply.to_string()))
                .unwrap()
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(handler))
            .await
            .unwrap()
    });
    (addr, seen)
}

/// `harnesses.codex.fallbackToNative`: Codex's own login answers for a mapped model that cannot, by Claude's rules.
#[tokio::test]
async fn a_failed_model_of_codexs_goes_to_its_own_login() {
    init();
    let (plan, asked_plan) = chatgpt().await;
    let (good, _, _) = fake("good", false).await;
    let (down, down_hits) = counting(500, None).await;
    let (limited, gone) = (refusing(429).await, refusing(404).await);
    let wrapped = refusing(424).await;
    // Takes connections and never answers one.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hung = silent.local_addr().unwrap();
    // Nothing listens here. Not a port bound and freed: another test's server could be given it, and the request.
    let closed: SocketAddr = "127.0.0.1:1".parse().unwrap();
    // Says something and then breaks.
    let breaking = {
        let chunk = r#"{"choices":[{"delta":{"content":"half"}}]}"#;
        let body = format!("data: {chunk}\n\ndata: {{\"error\":{{\"message\":\"lost\"}}}}\n\n");
        let reply = move || {
            let body = body.clone();
            async move {
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from(body))
                    .unwrap()
            }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(reply))
                .await
                .unwrap()
        });
        addr
    };
    let names = [
        "ok",
        "down",
        "limited",
        "gone",
        "gone-listed",
        "listed",
        "hung",
        "closed",
        "breaking",
        "responses-down",
        "responses-gateway",
        "responses-limited",
        "responses-listed",
        "responses-named",
        "responses-overloaded",
        "blind",
        "no-login",
    ];
    let config = |on: bool| {
        let provider = |api: &str, addr: SocketAddr| json!({ "api": api, "baseUrl": format!("http://{addr}"), "discover": false });
        let mut models = json!({
            "ok": { "provider": "good", "id": "o" },
            "down": { "provider": "down", "id": "d" },
            "limited": { "provider": "limited", "id": "l" },
            "gone": { "provider": "gone", "id": "g" },
            "gone-listed": { "provider": "gone", "id": "gl", "fallback": ["ok"] },
            "listed": { "provider": "limited", "id": "ls", "fallback": ["down"] },
            "hung": { "provider": "hung", "id": "h" },
            "closed": { "provider": "closed", "id": "c" },
            "breaking": { "provider": "breaking", "id": "b" },
            "responses-down": { "provider": "r-down", "id": "rd" },
            "responses-gateway": { "provider": "r-gateway", "id": "rg" },
            "responses-limited": { "provider": "r-limited", "id": "rl" },
            "responses-listed": { "provider": "r-limited", "id": "rls", "fallback": ["down"] },
            // Codex's login is in the list itself: it answers, or fails, as a model of the list.
            "responses-named": { "provider": "r-down", "id": "rn", "fallback": ["codex/gpt-responses-named"] },
            "responses-overloaded": { "provider": "r-down", "id": "ro",
                "fallback": ["codex/gpt-responses-overloaded"] },
            "blind": { "provider": "good", "id": "bl", "vision": false, "imageModel": "down" },
            "no-login": { "provider": "down", "id": "n" },
            // Neither is Codex's login: a model whose upstream id is the handle, and your own override of one.
            "impostor": { "provider": "good", "id": "codex/gpt-no-login" },
            "codex/gpt-taken": { "provider": "good", "id": "t" },
            // A model you name like one of Codex's, with none of its own mapped to it.
            "gpt-mine": { "provider": "down", "id": "m" },
            "codex/gpt-mine": { "provider": "codex", "id": "gpt-mine" },
        });
        // Codex's login lists each name but one.
        for name in &names[..names.len() - 1] {
            models[format!("codex/gpt-{name}")] =
                json!({ "provider": "codex", "id": format!("gpt-{name}") });
        }
        let mut mapped: serde_json::Map<String, Value> = names
            .iter()
            .map(|n| (format!("gpt-{n}"), json!(n)))
            .collect();
        mapped.insert("gpt-taken".into(), json!("down"));
        models["hung"]["timeoutSeconds"] = json!(1);
        Config::parse(
            &json!({
                "listen": { "port": 0 }, "auditLog": "", "sources": { "codex": false, "opencode": false },
                "providers": {
                    "codex": provider("responses", plan), "good": provider("messages", good),
                    // The provider of an API key login, here with no key to be found.
                    "codex-api": { "api": "responses", "baseUrl": format!("http://{plan}"), "discover": false,
                        "auth": { "env": "MMATE_TEST_NO_KEY" } },
                    "down": provider("messages", down), "limited": provider("chat", limited),
                    "gone": provider("messages", gone), "hung": provider("messages", hung),
                    "closed": provider("chat", closed), "breaking": provider("chat", breaking),
                    "r-down": provider("responses", down), "r-gateway": provider("responses", wrapped),
                    "r-limited": provider("responses", limited),
                },
                "models": models,
                "harnesses": { "codex": { "models": mapped, "fallbackToNative": on } },
            })
            .to_string(),
        )
        .unwrap()
    };
    let (router, _handle) = router::spawn(config(true)).await.unwrap();
    let (off, _handle2) = router::spawn(config(false)).await.unwrap();
    let send = async |router: SocketAddr, model: &str| {
        let res = client()
            .post(format!("http://{router}/v1/responses"))
            .body(json!({ "model": model, "stream": true, "input": "hi" }).to_string())
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let named = res.headers().get("x-mmate-model").cloned();
        res.text().await.unwrap();
        let plan: Vec<String> = asked_plan
            .lock()
            .unwrap()
            .drain(..)
            .map(|s| s.body.unwrap()["model"].as_str().unwrap().to_string())
            .collect();
        (status, plan, named)
    };

    for (name, status, falls) in [
        ("ok", 200, false),
        ("down", 200, true),
        ("limited", 429, false),
        ("gone", 200, true),
        // A 404 stops a list before its end.
        ("gone-listed", 404, false),
        // The last of the list decides.
        ("listed", 200, true),
        ("hung", 200, true),
        ("closed", 200, true),
        // It had started to answer.
        ("breaking", 200, false),
        ("responses-down", 200, true),
        ("responses-gateway", 200, true),
        ("responses-limited", 429, false),
        ("responses-listed", 200, true),
        ("responses-named", 200, true),
        // Asked once: it is not asked again after the list.
        ("responses-overloaded", 503, true),
        ("no-login", 500, false),
        ("taken", 500, false),
        ("mine", 500, false),
    ] {
        let asked = format!("gpt-{name}");
        let (got, plan, named) = send(router, &asked).await;
        assert_eq!(got, status, "{name}");
        let expected: &[String] = if falls {
            std::slice::from_ref(&asked)
        } else {
            &[]
        };
        assert_eq!(plan, expected, "{name}");
        if falls {
            assert_eq!(named.unwrap(), format!("codex/{asked}").as_str());
        }
    }
    // A model you name yourself is yours alone, and nothing falls back unless you turned it on.
    assert_eq!(send(router, "down").await.0, 500);
    let (status, plan, _) = send(off, "gpt-down").await;
    assert_eq!((status, plan.len()), (500, 0));

    // A model that failed is skipped for a while, whatever API it speaks. A rate limit never spends the plan.
    let (router, _handle3) = router::spawn(config(true)).await.unwrap();
    for name in ["down", "responses-down", "listed", "responses-listed"] {
        send(router, &format!("gpt-{name}")).await;
        down_hits.store(0, Ordering::SeqCst);
        let (status, plan, _) = send(router, &format!("gpt-{name}")).await;
        assert_eq!((status, plan.len()), (200, 1), "{name}");
        assert_eq!(down_hits.load(Ordering::SeqCst), 0, "{name}");
    }
    for _ in 0..2 {
        let (status, plan, _) = send(router, "gpt-responses-limited").await;
        assert_eq!((status, plan.len()), (429, 0));
    }

    // A model that cannot see hands an image to its `imageModel`: the cooldown is that model's, not its own.
    let (router, _handle4) = router::spawn(config(true)).await.unwrap();
    let picture = json!([{ "type": "message", "role": "user",
        "content": [{ "type": "input_image", "image_url": "data:image/png;base64,AAAA" }] }]);
    let res = client()
        .post(format!("http://{router}/v1/responses"))
        .body(json!({ "model": "gpt-blind", "stream": true, "input": picture }).to_string())
        .send()
        .await
        .unwrap();
    res.text().await.unwrap();
    assert_eq!(asked_plan.lock().unwrap().drain(..).count(), 1);
    let (status, plan, _) = send(router, "gpt-blind").await;
    assert_eq!((status, plan.len()), (200, 0));
}

/// Reasoning goes back only to who encrypted it: ChatGPT refuses a whole request for one item it cannot read.
#[tokio::test]
async fn codexs_own_login_is_sent_no_reasoning_it_cannot_read() {
    init();
    let (plan, asked_plan) = chatgpt().await;
    let down = refusing(500).await;
    let audit = std::env::temp_dir().join(format!("mmate-own-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let cfg = json!({
        "listen": { "port": 0 }, "auditLog": audit, "sources": { "codex": false, "opencode": false },
        "providers": {
            "codex": { "api": "responses", "baseUrl": format!("http://{plan}"), "discover": false },
            "down": { "api": "messages", "baseUrl": format!("http://{down}"), "discover": false },
        },
        "models": { "big": { "provider": "down", "id": "b" }, "codex/gpt-5.5": { "provider": "codex", "id": "gpt-5.5" } },
        "harnesses": { "codex": { "models": { "gpt-5.5": "big" }, "fallbackToNative": true } },
    });
    let (router, _handle) = router::spawn(Config::parse(&cfg.to_string()).unwrap())
        .await
        .unwrap();
    let reasoning =
        |enc: &str| json!({ "type": "reasoning", "summary": [], "encrypted_content": enc });
    let ask = async |model: &str, session: &str, items: &[Value]| {
        let mut input = vec![json!({ "role": "user", "content": "hi" })];
        input.extend_from_slice(items);
        let res = client()
            .post(format!("http://{router}/v1/responses"))
            .body(
                json!({ "model": model, "prompt_cache_key": session, "input": input }).to_string(),
            )
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        res.text().await.unwrap();
        // What each request to the plan held.
        let requests: Vec<Vec<String>> = asked_plan
            .lock()
            .unwrap()
            .drain(..)
            .map(|s| {
                let input = s.body.unwrap()["input"].take();
                let kept = input.as_array().unwrap().iter();
                kept.filter_map(|i| i["encrypted_content"].as_str().map(str::to_string))
                    .collect()
            })
            .collect();
        (status, requests)
    };
    // Packed by the router (`mm1:`) for another model, and ChatGPT's own from an earlier turn.
    let (packed, own) = (reasoning("mm1:e30="), reasoning("gpt:1"));
    // Two replies of the router's, whose items are numbered from the start in each.
    let said = |id: &str| {
        json!({ "type": "message", "role": "assistant", "id": id,
            "content": [{ "type": "output_text", "text": "yes" }] })
    };
    let history = [packed.clone(), said("msg_1"), own.clone(), said("msg_1")];
    assert_eq!(
        ask("gpt-5.5", "s", &history).await,
        (200, vec![vec!["gpt:1".to_string()]])
    );
    // Another provider's cannot be told from ChatGPT's until it is refused.
    let elsewhere = [own.clone(), reasoning("elsewhere")];
    let resent = (
        200,
        vec![vec!["gpt:1".to_string(), "elsewhere".into()], vec![]],
    );
    assert_eq!(ask("gpt-5.5", "s", &elsewhere).await, resent);
    // So too for a session switched to `native`, and for a model asked for by its own handle.
    mmate::mode::set(Some(mmate::mode::Mode::Native), None, Some("own-native")).unwrap();
    let sent = ask(
        "gpt-5.5",
        "own-native",
        &[packed, own.clone(), reasoning("elsewhere")],
    )
    .await;
    mmate::mode::set(None, None, Some("own-native")).unwrap();
    assert_eq!(sent, resent);
    assert_eq!(ask("codex/gpt-5.5", "s", &elsewhere).await, resent);
    // Any other 400 is the answer, and nothing is sent twice.
    let long = json!({ "role": "user", "content": "too long" });
    assert_eq!(
        ask("gpt-5.5", "s", &[own, long]).await,
        (400, vec![vec!["gpt:1".to_string()]])
    );

    let mut lines = String::new();
    for _ in 0..100 {
        lines = std::fs::read_to_string(&audit).unwrap_or_default();
        if lines.lines().count() >= 9 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let first = "big answered 500, fell back to codex/gpt-5.5";
    let later = "big is cooling down after 500, fell back to codex/gpt-5.5";
    assert!(lines.contains(first) && lines.contains(later), "{lines}");
    // And what was refused there, after why it went.
    let said = format!("{later}: {{");
    assert!(
        lines.contains(&said) && lines.contains("context window"),
        "{lines}"
    );
    assert_eq!(lines.matches("another model's thinking").count(), 5);
    assert_eq!(lines.matches("item ids").count(), 1);
    std::fs::remove_file(&audit).unwrap();
}

#[tokio::test]
async fn non_model_paths_pass_through_to_anthropic() {
    let r = rig("", false).await;
    let res = client()
        .get(format!("http://{}/api/oauth/profile?x=1", r.router))
        .header("authorization", "Bearer t")
        .send()
        .await
        .unwrap();
    res.text().await.unwrap();
    let seen = r.anthropic.lock().unwrap()[0].clone();
    assert_eq!(seen.path, "/api/oauth/profile");
    assert_eq!(seen.headers["authorization"], "Bearer t");
}

/// Claude Code is told it talks to `http://api.anthropic.com` and the router is its HTTP proxy, because it refuses
/// Remote Control for any other base URL (ADR 0031). A request then arrives in absolute form, as a proxy's client sends it.
#[tokio::test]
async fn the_router_works_as_the_proxy_of_the_anthropic_api_and_of_other_plain_http_hosts() {
    let r = rig("", false).await;
    let (other, other_log, _) = fake("other", false).await;
    let via = reqwest::Client::builder()
        .proxy(reqwest::Proxy::http(format!("http://{}", r.router)).unwrap())
        .build()
        .unwrap();
    let post = |model: &str| {
        via.post("http://api.anthropic.com/v1/messages?beta=true")
            .header("content-type", "application/json")
            .header("authorization", "Bearer sk-ant-oat-SECRET-LOGIN")
            .header("anthropic-beta", "oauth-2025-04-20,prompt-caching-scope-2026-01-05")
            .body(
                json!({ "model": model, "max_tokens": 9, "diagnostics": { "previous_message_id": null },
                    "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral", "scope": "global" } }],
                    "messages": [{ "role": "user", "content": "hi" }] })
                .to_string(),
            )
            .send()
    };

    // A Claude model goes to Anthropic as it is: the whole first-party request, with the login untouched.
    post("claude-opus-5-5").await.unwrap().text().await.unwrap();
    let seen = r.anthropic.lock().unwrap()[0].clone();
    assert_eq!(seen.path, "/v1/messages");
    assert_eq!(
        seen.headers["authorization"],
        "Bearer sk-ant-oat-SECRET-LOGIN"
    );
    assert!(seen.headers["anthropic-beta"].contains("prompt-caching-scope-2026-01-05"));
    let sent = seen.body.unwrap();
    assert!(
        sent.get("diagnostics").is_some()
            && sent["system"][0]["cache_control"]["scope"] == "global"
    );
    assert!(r.gateway.lock().unwrap().is_empty());

    // One of your models goes to its provider, without what only Anthropic's API takes.
    post("glm").await.unwrap().text().await.unwrap();
    let sent = r.gateway.lock().unwrap()[0].body.clone().unwrap();
    assert_eq!(sent["model"], "vendor/glm");
    assert!(sent.get("diagnostics").is_none(), "{sent}");
    assert_eq!(
        sent["system"][0]["cache_control"],
        json!({ "type": "ephemeral" }),
        "{sent}"
    );
    assert_eq!(r.anthropic.lock().unwrap().len(), 1);

    // For a Responses client the router asks itself, and that request is not refused for the host the client named.
    via.post("http://api.anthropic.com/v1/responses")
        .header("content-type", "application/json")
        .body(json!({ "model": "glm", "input": "hi" }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r.gateway.lock().unwrap().len(), 2);

    // Another host's plain HTTP (a tool of the session, `HTTP_PROXY` sends it here) is passed on to that host, with
    // what the tool sent, and Anthropic never sees it.
    let res = via
        .post(format!("http://{other}/pip/simple?x=1"))
        .header("authorization", "Bearer for-the-other-host")
        .body("payload")
        .send()
        .await
        .unwrap();
    assert!(res.status().is_success(), "{}", res.status());
    res.text().await.unwrap();
    let seen = other_log.lock().unwrap()[0].clone();
    assert_eq!(seen.path, "/pip/simple");
    assert_eq!(seen.headers["authorization"], "Bearer for-the-other-host");
    assert_eq!(seen.headers["content-length"], "7");
    assert_eq!(seen.headers["via"], "1.1 mmate");
    assert_eq!(
        r.anthropic.lock().unwrap().len(),
        1,
        "nothing of it went to Anthropic"
    );

    // A request that has been through the router already is not passed on again: a router that is its own proxy (it
    // started inside a session) would else send it round for ever.
    let res = via
        .get(format!("http://{other}/loop"))
        .header("via", "1.1 mmate")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 508);
    assert_eq!(
        other_log.lock().unwrap().len(),
        1,
        "it never reached the host"
    );

    // The `Host` and web page checks are for what the router serves itself: a proxy's client names other hosts by
    // design, and a browser a session tests a site with names that site as its `Origin`.
    let res = via
        .get("http://example.invalid/")
        .header("origin", "http://example.invalid")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 502);

    // A host that is not there is a 502 that names it, not a hang.
    let gone_addr = "127.0.0.1:1";
    let res = via
        .get(format!("http://{gone_addr}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 502);
    assert!(res.text().await.unwrap().contains("unreachable"));
}

/// A path of each kind the router serves or passes on.
const ROUTES: [&str; 14] = [
    "/__healthz",
    "/__limit",
    "/__register",
    "/__refresh",
    "/__models",
    "/__vscode/plan",
    "/__complete",
    "/__edit",
    "/v1/messages",
    "/v1/messages/count_tokens",
    "/v1/responses",
    "/v1/chat/completions",
    "/v1/models",
    "/api/hello",
];

/// A web page can point its own domain name at 127.0.0.1 (DNS rebinding) and call the router as its own site. Its
/// requests still name that domain, so no route answers them. The names a program of this computer uses still work, on
/// any port (a forwarded one differs); Claude Code's `api.anthropic.com` is taken through the proxy only (the test above).
#[tokio::test]
async fn a_request_that_names_a_foreign_host_is_refused_on_every_route() {
    let r = rig("", false).await;
    let ask = |method: reqwest::Method, path: &str, host: &str| {
        client()
            .request(method, format!("http://{}{path}", r.router))
            .header("host", host)
            .header("content-type", "application/json")
            .body(json!({ "model": "glm", "max_tokens": 9, "messages": [{ "role": "user", "content": "hi" }] }).to_string())
            .send()
    };
    for path in ROUTES {
        for method in [reqwest::Method::GET, reqwest::Method::POST] {
            let res = ask(method.clone(), path, "rebound.example:8789")
                .await
                .unwrap();
            assert_eq!(res.status(), 403, "{method} {path}");
            assert!(res.text().await.unwrap().contains("rebound.example"));
        }
    }
    for host in [
        "localhost.rebound.example",
        "127.0.0.1.rebound.example",
        "api.anthropic.com.rebound.example",
        "api.anthropic.com",
        "192.168.1.2:8789",
        "0.0.0.0:8789",
        "",
    ] {
        let res = ask(reqwest::Method::GET, "/__healthz", host).await.unwrap();
        assert_eq!(res.status(), 403, "{host}");
    }
    assert!(r.gateway.lock().unwrap().is_empty() && r.anthropic.lock().unwrap().is_empty());

    for host in [
        &r.router.to_string(),
        "localhost:8789",
        "LocalHost",
        "127.0.0.2:1",
        "[::1]:9000",
    ] {
        let res = ask(reqwest::Method::GET, "/__healthz", host).await.unwrap();
        assert_eq!(res.status(), 200, "{host}");
    }
    // No browser leaves `Host` out, so a request without one is not a web page's.
    use tokio::io::AsyncWriteExt;
    let mut bare = tokio::net::TcpStream::connect(r.router).await.unwrap();
    bare.write_all(b"GET /__healthz HTTP/1.0\r\n\r\n")
        .await
        .unwrap();
    let (head, _) = read_reply(&mut bare).await;
    assert!(head.starts_with("HTTP/1.0 200"), "{head}");
}

/// A web page can post to 127.0.0.1 without asking first (a form, `text/plain`) and spend the user's keys, though it
/// cannot read the reply. The browser marks such a request with `Origin` or `Sec-Fetch-Site`, so no route answers it.
/// A program of this computer sends neither, or an origin of its own scheme (an extension, a desktop app), or
/// `Sec-Fetch-Site: none` (VS Code's `http.electronFetch`).
#[tokio::test]
async fn a_web_pages_request_is_refused_on_every_route() {
    let r = rig("", false).await;
    let ask = |method: reqwest::Method, path: &str, headers: &[(&str, &str)]| {
        let mut req = client()
            .request(method, format!("http://{}{path}", r.router))
            .header("content-type", "text/plain")
            .body(json!({ "model": "glm", "max_tokens": 9, "stream": true, "input": "hi", "messages": [{ "role": "user", "content": "hi" }] }).to_string());
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        req.send()
    };
    let page: [&[(&str, &str)]; 8] = [
        &[
            ("origin", "https://other.example"),
            ("sec-fetch-site", "cross-site"),
        ],
        &[("origin", "http://other.example")],
        &[("origin", "http://localhost:3000")],
        &[("origin", "http://tauri.localhost.other.example")],
        &[("origin", "http://tauri.localhost:3000")],
        // A sandboxed frame or a local file.
        &[("origin", "null")],
        // An image or a link: no `Origin`.
        &[("sec-fetch-site", "cross-site")],
        &[("sec-fetch-site", "same-site")],
    ];
    for path in ROUTES {
        // `OPTIONS` is the preflight: passed on, Anthropic's API would say yes to it.
        for method in [
            reqwest::Method::GET,
            reqwest::Method::POST,
            reqwest::Method::OPTIONS,
        ] {
            for headers in page {
                let res = ask(method.clone(), path, headers).await.unwrap();
                assert_eq!(res.status(), 403, "{method} {path} {headers:?}");
            }
        }
    }
    assert!(r.gateway.lock().unwrap().is_empty() && r.anthropic.lock().unwrap().is_empty());

    let program: [&[(&str, &str)]; 7] = [
        &[],
        // Node's `fetch`, VS Code's by default.
        &[("sec-fetch-mode", "cors")],
        &[("sec-fetch-site", "none"), ("sec-fetch-mode", "no-cors")],
        &[("origin", "chrome-extension://abcdef")],
        // A Tauri app on Windows, whose HTTP plugin adds its webview's origin.
        &[("origin", "http://tauri.localhost")],
        &[("origin", "https://tauri.localhost")],
        &[
            ("origin", "app://obsidian.md"),
            ("sec-fetch-site", "cross-site"),
        ],
    ];
    // `/v1/responses` asks the router again, with the client's headers.
    for path in ["/v1/messages", "/v1/responses"] {
        for headers in program {
            let res = ask(reqwest::Method::POST, path, headers).await.unwrap();
            assert_eq!(res.status(), 200, "{path} {headers:?}");
        }
    }
    assert_eq!(r.gateway.lock().unwrap().len(), 14);

    // Under a name in `listen.allowedHosts` a browser marks no image's `GET`, so the reload takes `POST` only.
    let res = ask(reqwest::Method::GET, "/__refresh", &[]).await.unwrap();
    assert!(
        res.text().await.unwrap().contains("anthropic-1"),
        "a reload"
    );
    // `mmate refresh` posts it.
    let res = ask(reqwest::Method::POST, "/__refresh", &[]).await.unwrap();
    assert!(res.text().await.unwrap().contains(r#""ok":true"#));
}

/// `listen.allowedHosts` adds names (a container's `host.docker.internal`) to the ones the router answers to, and a
/// config reload is enough for it.
#[tokio::test]
async fn an_allowed_host_is_answered_and_a_reload_adds_one() {
    init();
    let config = |names: &str| {
        Config::parse(&format!(
            r#"{{ "listen": {{ "port": 0, "allowedHosts": {names} }}, "auditLog": "", "sources": {{ "codex": false }} }}"#
        ))
        .unwrap()
    };
    let (app, state) = router::app(config(r#"["Host.Docker.Internal"]"#));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ask = |host: &'static str| {
        client()
            .get(format!("http://{addr}/__healthz"))
            .header("host", host)
            .send()
    };
    for host in ["host.docker.internal:8789", "HOST.docker.internal"] {
        assert_eq!(ask(host).await.unwrap().status(), 200, "{host}");
    }
    let res = ask("host.docker.internal.rebound.example").await.unwrap();
    assert_eq!(res.status(), 403);
    assert!(res.text().await.unwrap().contains("listen.allowedHosts"));

    assert_eq!(ask("mybox").await.unwrap().status(), 403);
    state.reload(config(r#"["mybox", "fd00::1"]"#));
    for host in ["mybox:1", "[fd00::1]:9000"] {
        assert_eq!(ask(host).await.unwrap().status(), 200, "{host}");
    }
    assert_eq!(ask("host.docker.internal").await.unwrap().status(), 403);

    // A listed name is where a program may call the router, not a site that may: a page there is refused.
    let res = client()
        .get(format!("http://{addr}/__healthz"))
        .header("host", "mybox:1")
        .header("origin", "http://mybox:3000")
        .send();
    assert_eq!(res.await.unwrap().status(), 403);
}

/// An HTTP reply read from a connection that stays open: the head up to the empty line, and the body its
/// `content-length` says. Gives up after ten seconds, so a router that never answers fails the test.
async fn read_reply(s: &mut tokio::net::TcpStream) -> (String, String) {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            s.read_exact(&mut byte).await.unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let length = head
            .to_ascii_lowercase()
            .split("content-length: ")
            .nth(1)
            .and_then(|rest| rest.split("\r\n").next()?.parse::<usize>().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; length];
        s.read_exact(&mut body).await.unwrap();
        (head, String::from_utf8_lossy(&body).into_owned())
    })
    .await
    .expect("the router answered")
}

/// The count of open tunnels is the process's, so the tests that open one take turns.
static ONE_TUNNEL_TEST_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A server that sends back what it is sent.
async fn echo() -> SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 64];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    addr
}

/// A stand-in for the user's proxy: it keeps the head of every `CONNECT` it gets, answers `status` and, when that is a
/// 200, sends back what the tunnel carries.
async fn proxy_answering(status: &'static str) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let kept = heads.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let kept = kept.clone();
            tokio::spawn(async move {
                let (mut head, mut byte) = (Vec::new(), [0u8]);
                while !head.ends_with(b"\r\n\r\n") {
                    if s.read_exact(&mut byte).await.is_err() {
                        return;
                    }
                    head.push(byte[0]);
                }
                kept.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&head).into_owned());
                let reply = format!("HTTP/1.1 {status}\r\n\r\n");
                if s.write_all(reply.as_bytes()).await.is_err() || !status.starts_with("200") {
                    return;
                }
                let mut buf = [0u8; 64];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (addr, heads)
}

/// A router that sends what it opens through `proxy`, except for the hosts in `no_proxy`, and the reply to a `CONNECT`
/// for `target` through it.
async fn connect_through(
    proxy: &str,
    no_proxy: &str,
    target: &str,
    via: bool,
) -> (tokio::net::TcpStream, String, String) {
    use tokio::io::AsyncWriteExt;
    init();
    let cfg = Config::parse(
        r#"{ "listen": { "port": 0 }, "auditLog": "", "sources": { "codex": false } }"#,
    )
    .unwrap();
    let (router, _handle) = router::spawn_behind(cfg, proxy, no_proxy).await.unwrap();
    let mut s = tokio::net::TcpStream::connect(router).await.unwrap();
    let extra = if via { "via: 1.1 mmate\r\n" } else { "" };
    s.write_all(format!("CONNECT {target} HTTP/1.1\r\nhost: {target}\r\n{extra}\r\n").as_bytes())
        .await
        .unwrap();
    let (head, body) = read_reply(&mut s).await;
    (s, head, body)
}

/// With a proxy of the user's own, Claude Code's HTTPS goes through it as it would have without the router in
/// between (ADR 0031): the credentials of the proxy's URL are sent, a host in `NO_PROXY` is reached directly, and a
/// proxy that refuses, or is not an `http://` one, is a 502 that says so.
#[tokio::test]
async fn a_tunnel_goes_through_the_proxy_of_the_user_unless_their_no_proxy_says_otherwise() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let _turn = ONE_TUNNEL_TEST_AT_A_TIME.lock().await;
    let (proxy, heads) = proxy_answering("200 Connection established").await;
    let url = format!("http://user:pw@{proxy}");
    let (mut s, head, _) = connect_through(&url, "127.0.0.1", "example.invalid:443", false).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    s.write_all(b"through the proxy").await.unwrap();
    let mut back = vec![0u8; 17];
    tokio::time::timeout(Duration::from_secs(10), s.read_exact(&mut back))
        .await
        .expect("the proxy's answer came back")
        .unwrap();
    assert_eq!(back, b"through the proxy");
    let sent = heads.lock().unwrap().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    // `user:pw` in Basic, and a mark that lets a loop through the router be found.
    assert!(
        sent[0]
            .starts_with("CONNECT example.invalid:443 HTTP/1.1\r\nHost: example.invalid:443\r\n"),
        "{}",
        sent[0]
    );
    assert!(
        sent[0].contains("Proxy-Authorization: Basic dXNlcjpwdw==\r\n"),
        "{}",
        sent[0]
    );
    assert!(sent[0].contains("Via: 1.1 mmate\r\n"), "{}", sent[0]);

    // A host in NO_PROXY is reached straight: the echo server answers, and the proxy has heard nothing more.
    let echo = echo().await;
    let (mut s, head, _) = connect_through(&url, "127.0.0.1", &echo.to_string(), false).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    s.write_all(b"straight").await.unwrap();
    let mut back = vec![0u8; 8];
    tokio::time::timeout(Duration::from_secs(10), s.read_exact(&mut back))
        .await
        .expect("the host's answer came back")
        .unwrap();
    assert_eq!(back, b"straight");
    assert_eq!(heads.lock().unwrap().len(), 1);

    // A proxy that refuses is a 502 that names its answer, so the client sees why and not a reset.
    let (refusing, _) = proxy_answering("407 Proxy Authentication Required").await;
    let (_, head, body) = connect_through(
        &format!("http://{refusing}"),
        "",
        "example.invalid:443",
        false,
    )
    .await;
    assert!(
        head.starts_with("HTTP/1.1 502") && body.contains("407"),
        "{head}{body}"
    );
    // The router opens a tunnel through an http:// proxy only.
    let (_, head, body) =
        connect_through("socks5://127.0.0.1:1", "", "example.invalid:443", false).await;
    assert!(
        head.starts_with("HTTP/1.1 502") && body.contains("socks5"),
        "{head}{body}"
    );

    // A `CONNECT` that has been through the router already is not opened again: a router that is its own proxy would
    // else send it round for ever. The proxy is not asked.
    let (_, head, _) = connect_through(&url, "", "example.invalid:443", true).await;
    assert!(head.starts_with("HTTP/1.1 508"), "{head}");
    assert_eq!(heads.lock().unwrap().len(), 1);
}

/// Claude Code sends all of its HTTPS through `HTTP_PROXY` as `CONNECT host:443` (19 of them in one `claude -p`, seen
/// with Claude Code 2.1.353): sign-in and Remote Control among them. The router passes the bytes through unread
/// (ADR 0031); a router that answers it with an error is what made `claude remote-control` stop with "proxy refused the
/// connection".
#[tokio::test]
async fn a_connect_is_a_tunnel_to_the_host_it_names() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let _turn = ONE_TUNNEL_TEST_AT_A_TIME.lock().await;
    let r = rig("", false).await;
    let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_addr = echo.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut s, _) = echo.accept().await.unwrap();
        let mut buf = [0u8; 64];
        while let Ok(n) = s.read(&mut buf).await {
            if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                break;
            }
        }
    });
    let mut s = tokio::net::TcpStream::connect(r.router).await.unwrap();
    s.write_all(format!("CONNECT {echo_addr} HTTP/1.1\r\nhost: {echo_addr}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    assert!(read_reply(&mut s).await.0.starts_with("HTTP/1.1 200"));
    // What the client sends after that is not read by the router: it goes to the host, and its answer comes back.
    let hello = b"\x16\x03\x01 a TLS hello, say";
    s.write_all(hello).await.unwrap();
    let mut back = vec![0u8; hello.len()];
    tokio::time::timeout(Duration::from_secs(10), s.read_exact(&mut back))
        .await
        .expect("the host's answer came back through the tunnel")
        .unwrap();
    assert_eq!(back, hello);
    assert!(r.anthropic.lock().unwrap().is_empty() && r.gateway.lock().unwrap().is_empty());
    // A router that is stopping waits for it (`main`), as it does for a request: the server itself does not.
    assert!(router::open_tunnels() >= 1);
    drop(s);
    let started = Instant::now();
    while router::open_tunnels() > 0 {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the tunnel is still counted after its client closed"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // A host that is not there is a 502 that names it.
    let gone_addr = "127.0.0.1:1";
    let mut s = tokio::net::TcpStream::connect(r.router).await.unwrap();
    s.write_all(format!("CONNECT {gone_addr} HTTP/1.1\r\nhost: {gone_addr}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let (head, body) = read_reply(&mut s).await;
    assert!(
        head.starts_with("HTTP/1.1 502") && body.contains("unreachable"),
        "{head}{body}"
    );
}

#[tokio::test]
async fn an_unreachable_upstream_is_an_anthropic_shaped_502() {
    init();
    let cfg = Config::parse(
        r#"{ "listen": {"port": 0}, "sources": { "codex": false }, "harnesses": { "claude": { "anthropic": "http://127.0.0.1:1" } }, "auditLog": "" }"#,
    )
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let res = client()
        .post(format!("http://{addr}/v1/messages"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 502);
    assert_eq!(json(res).await["type"], "error");
}

#[tokio::test]
async fn a_misspelled_model_or_a_missing_key_is_named_not_sent_anywhere() {
    init();
    let (gw, gateway, _) = fake("gateway", false).await;
    let (an, anthropic, _) = fake("anthropic", false).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
              "providers": {{ "g": {{ "api": "messages", "baseUrl": "http://{gw}", "auth": {{ "env": "MMATE_TEST_NEVER_SET_KEY" }} }} }},
              "models": {{ "big": {{ "provider": "g", "id": "vendor/big" }} }},
              "harnesses": {{ "claude": {{ "anthropic": "http://{an}" }} }} }}"#
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let ask = |model: &str| {
        client()
            .post(format!("http://{addr}/v1/messages"))
            .body(json!({ "model": model, "max_tokens": 5, "messages": [] }).to_string())
            .send()
    };
    let res = ask("bgi").await.unwrap();
    assert_eq!(res.status(), 404);
    assert_eq!(
        json(res).await["error"]["message"],
        "mmate: no model \"bgi\"; did you mean big? (mmate models)"
    );
    let res = ask("big").await.unwrap();
    assert_eq!(res.status(), 401);
    assert_eq!(
        json(res).await["error"]["message"],
        "mmate: MMATE_TEST_NEVER_SET_KEY is not set in the router's environment; store the key with 'mmate auth add g' and set \"auth\": { \"credential\": \"g\" } on provider \"g\""
    );
    assert!(gateway.lock().unwrap().is_empty());
    assert!(anthropic.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_client_that_disconnects_cancels_the_upstream_request() {
    let r = rig("", true).await;
    let res = call(
        &r,
        "/v1/messages",
        json!({ "model": "claude-x", "messages": [] }),
    )
    .await;
    let mut stream = res.bytes_stream();
    stream.next().await.unwrap().unwrap();
    drop(stream);
    for _ in 0..30 {
        if r.anthropic_dropped.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("upstream was never cancelled");
}

#[tokio::test]
async fn debug_on_saves_the_request_sent_to_a_provider_and_points_the_audit_line_at_it() {
    let dir = std::env::temp_dir().join(format!("mmate-debug-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let audit = dir.join("audit.jsonl");
    let r = rig(audit.to_str().unwrap(), false).await;
    let ask = |model: &'static str| {
        call(
            &r,
            "/v1/messages",
            json!({ "model": model, "messages": [] }),
        )
    };

    ask("vendor/glm").await.text().await.unwrap();
    assert!(
        !dir.join("dumps").exists(),
        "nothing is saved while debug is off"
    );

    std::fs::write(dir.join("debug"), "\n").unwrap();
    ask("vendor/glm").await.text().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let files: Vec<_> = std::fs::read_dir(dir.join("dumps"))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(files.len(), 1);
    let text = std::fs::read_to_string(files[0].path()).unwrap();
    assert!(!text.contains("SECRET"), "{text}");
    let dump: Value = serde_json::from_str(&text).unwrap();
    // A header filled in from the environment may hold a key.
    assert_eq!(dump["headers"]["x-from-env"], "<redacted>");
    assert_eq!(dump["headers"]["x-static"], "fixed");
    assert_eq!(dump["body"]["model"], "vendor/glm");
    assert!(dump["url"].as_str().unwrap().ends_with("/v1/messages"));
    assert!(
        dump["headers"]["user-agent"]
            .as_str()
            .unwrap()
            .starts_with("mmate/")
    );

    let lines: Vec<Value> = std::fs::read_to_string(&audit)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines[0]["dump"], Value::Null);
    assert_eq!(lines[1]["dump"], files[0].path().display().to_string());

    // The client names the session: a path-like id still makes a plain file name beside the others.
    let res = client()
        .post(format!("http://{}/v1/messages", r.router))
        .header("content-type", "application/json")
        .header("x-claude-code-session-id", "../../x")
        .body(json!({ "model": "vendor/glm", "messages": [] }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    res.text().await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let names: Vec<String> = std::fs::read_dir(dir.join("dumps"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(names.iter().any(|n| n.ends_with("-x.json")), "{names:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn every_model_request_lands_in_the_audit_log_without_secrets() {
    let path = std::env::temp_dir().join(format!("mmate-audit-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let r = rig(path.to_str().unwrap(), false).await;
    call(
        &r,
        "/v1/messages",
        json!({ "model": "vendor/glm", "messages": [] }),
    )
    .await
    .text()
    .await
    .unwrap();
    call(
        &r,
        "/v1/messages",
        json!({ "model": "claude-opus-5-5", "messages": [] }),
    )
    .await
    .text()
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        (
            lines[0]["model"].as_str(),
            lines[0]["target"].as_str(),
            lines[0]["status"].as_u64()
        ),
        (Some("vendor/glm"), Some("gateway"), Some(200))
    );
    assert_eq!(
        (lines[1]["model"].as_str(), lines[1]["target"].as_str()),
        (Some("claude-opus-5-5"), Some("anthropic"))
    );
    assert!(!text.contains("SECRET"));
    let _ = std::fs::remove_file(&path);
}

#[tokio::test]
async fn a_reply_that_is_not_streamed_has_its_usage_counted() {
    init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    // A whole body, so it arrives with a `content-length`. Some providers pad it with blank lines.
    let app = Router::new().fallback(|| async {
        "\n \r\n{\"type\":\"message\",\"usage\":{\"input_tokens\":12,\"output_tokens\":77}}"
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = std::env::temp_dir().join(format!("mmate-whole-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "g": { "api": "messages", "baseUrl": format!("http://{up}") } },
            "models": { "mine": { "provider": "g", "id": "mine" } },
            "harnesses": { "claude": { "anthropic": format!("http://{up}") } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    // A provider's model and Claude's own: both are passed through as they come.
    for model in ["mine", "claude-opus-5-5"] {
        client()
            .post(format!("http://{router}/v1/messages"))
            .body(json!({ "model": model, "messages": [] }).to_string())
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let line = line_of(&dir.join("audit.jsonl"), |l| l["model"] == model).await;
        assert_eq!(
            (
                line["inputTokens"].as_u64(),
                line["outputTokens"].as_u64(),
                line["ttfbMs"].is_u64()
            ),
            (Some(12), Some(77), true),
            "{line}"
        );
    }
    // A `HEAD` reply has no body to count, and its length is all it says of one.
    let head = client()
        .head(format!("http://{router}/api/hello"))
        .send()
        .await
        .unwrap();
    assert_eq!(head.headers()["content-length"], "69");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_client_that_leaves_mid_stream_still_has_its_usage_counted() {
    init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    // The stream says what it cost so far, then stays open.
    let app = Router::new().fallback(|| async {
        let start = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from_static(
            b"data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":1}}}\n\n",
        ))]);
        Body::from_stream(start.chain(futures_util::stream::pending()))
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = std::env::temp_dir().join(format!("mmate-left-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "g": { "api": "messages", "baseUrl": format!("http://{up}") } },
            "models": { "mine": { "provider": "g", "id": "mine" } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let res = client()
        .post(format!("http://{router}/v1/messages"))
        .body(json!({ "model": "mine", "stream": true, "messages": [] }).to_string())
        .send()
        .await
        .unwrap();
    let mut stream = res.bytes_stream();
    stream.next().await.unwrap().unwrap();
    drop(stream);
    let line = line_of(&dir.join("audit.jsonl"), |l| l["model"] == "mine").await;
    assert_eq!(
        (line["inputTokens"].as_u64(), line["outputTokens"].as_u64()),
        (Some(12), Some(1)),
        "{line}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_responses_reply_has_its_usage_counted() {
    init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    // As the Responses API words it: the input holds the cached and written tokens, and a stream has the usage inside `response`.
    let app = Router::new().fallback(|asked: String| async move {
        let done = json!({ "id": "resp_1", "object": "response", "status": "completed",
            "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "hi" }] }],
            "usage": { "input_tokens": 100, "input_tokens_details": { "cached_tokens": 64, "cache_write_tokens": 20 }, "output_tokens": 7 } });
        if asked.contains("boom") {
            let failed = json!({ "type": "response.failed", "response": { "error": { "message": "it broke" } } });
            return format!("data: {failed}\n\n");
        }
        if !asked.contains("\"stream\":true") {
            return done.to_string();
        }
        let created = json!({ "type": "response.created", "response": { "usage": null } });
        let completed = json!({ "type": "response.completed", "response": done });
        format!("data: {created}\n\ndata: {completed}\n\n")
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = std::env::temp_dir().join(format!("mmate-responses-usage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let model = json!({ "provider": "g", "id": "gpt-x" });
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "g": { "api": "responses", "baseUrl": format!("http://{up}") } },
            "models": { "streamed": model, "whole": model, "translated": model }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    // Passed through to Codex, streamed and not, and turned into a Messages reply for Claude Code, which the
    // router always asks the provider to stream.
    for (name, path, stream) in [
        ("streamed", "/v1/responses", true),
        ("whole", "/v1/responses", false),
        ("translated", "/v1/messages", false),
    ] {
        client()
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .body(
                json!({ "model": name, "stream": stream, "input": "hi", "messages": [] })
                    .to_string(),
            )
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let line = line_of(&dir.join("audit.jsonl"), |l| l["model"] == name).await;
        assert_eq!(
            (
                line["inputTokens"].as_u64(),
                line["cacheReadTokens"].as_u64(),
                line["cacheWriteTokens"].as_u64(),
                line["outputTokens"].as_u64()
            ),
            (Some(100), Some(64), Some(20), Some(7)),
            "{line}"
        );
    }
    // A reply that fails is logged as the 502 the client gets.
    let res = client()
        .post(format!("http://{router}/v1/messages"))
        .header("content-type", "application/json")
        .body(
            json!({ "model": "translated", "messages": [{ "role": "user", "content": "boom" }] })
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 502);
    let line = line_of(&dir.join("audit.jsonl"), |l| l["error"].is_string()).await;
    assert_eq!(
        (&line["status"], &line["error"]),
        (&json!(502), &json!("it broke")),
        "{line}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tool name over Chat Completions' 64 characters goes short and comes back whole, and a reply that is no JSON is
/// logged as the 502 the client gets.
#[tokio::test]
async fn a_chat_provider_gets_short_tool_names_and_gives_long_ones_back() {
    init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    let app = Router::new().fallback(|asked: String| async move {
        if asked.contains("boom") {
            return "<html>".to_string();
        }
        let asked: Value = serde_json::from_str(&asked).unwrap();
        // The call is of the tool the history names, which must be the one offered.
        let name = asked["messages"][1]["tool_calls"][0]["function"]["name"].clone();
        assert_eq!(name, asked["tools"][0]["function"]["name"]);
        json!({ "id": "c", "choices": [{ "finish_reason": "tool_calls", "message": { "tool_calls": [
                { "id": "c2", "function": { "name": name, "arguments": "{}" } }] } }],
            "usage": { "prompt_tokens": 100, "completion_tokens": 7,
                "prompt_tokens_details": { "cached_tokens": 64, "cache_write_tokens": 20 } } })
        .to_string()
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = std::env::temp_dir().join(format!("mmate-long-names-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "c": { "api": "chat", "baseUrl": format!("http://{up}") } },
            "models": { "m": { "provider": "c", "id": "x" } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let ask = |body: Value| {
        client()
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
    };
    let long = "mcp__server__".repeat(6);
    let answer = ask(json!({ "model": "m", "tools": [{ "name": long, "input_schema": {} }], "messages": [
            { "role": "user", "content": "go" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "c1", "name": long, "input": {} }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "c1", "content": "ok" }] }] }))
    .await
    .unwrap()
    .bytes()
    .await
    .unwrap();
    let answer: Value = serde_json::from_slice(&answer).unwrap();
    assert_eq!(answer["content"][0]["name"], long.as_str(), "{answer}");
    let line = line_of(&dir.join("audit.jsonl"), |l| l["status"] == 200).await;
    assert_eq!(line["cacheWriteTokens"], 20, "{line}");
    let res = ask(json!({ "model": "m", "messages": [{ "role": "user", "content": "boom" }] }))
        .await
        .unwrap();
    assert_eq!(res.status(), 502);
    let line = line_of(&dir.join("audit.jsonl"), |l| l["error"].is_string()).await;
    assert_eq!(line["status"], 502, "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A conversation that moved to another provider or account holds reasoning it cannot read, and sends it every turn.
#[tokio::test]
async fn reasoning_a_provider_cannot_read_is_left_out_and_logged() {
    init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    // Both refuse what another signed (`theirs`), in the words each was seen to use.
    let app = Router::new().fallback(|uri: axum::http::Uri, asked: String| async move {
        let gemini = uri.path().contains("generateContent") || uri.path().contains("GenerateContent");
        if asked.contains("theirs") {
            let message = if gemini {
                "Corrupted thought signature."
            } else {
                "The encrypted content gAAA...aLY= could not be verified."
            };
            let error = json!({ "error": { "code": 400, "message": message } });
            return (axum::http::StatusCode::BAD_REQUEST, error.to_string());
        }
        let reply = if gemini {
            json!({ "candidates": [{ "content": { "parts": [{ "text": "hi" }] }, "finishReason": "STOP" }] })
                .to_string()
        } else {
            let done = json!({ "id": "r", "status": "completed",
                "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "hi" }] }] });
            format!(
                "data: {}\n\n",
                json!({ "type": "response.completed", "response": done })
            )
        };
        (axum::http::StatusCode::OK, reply)
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = std::env::temp_dir().join(format!("mmate-unreadable-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let provider =
        |api: &str| json!({ "api": api, "baseUrl": format!("http://{up}"), "discover": false });
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "r": provider("responses"), "g": provider("gemini") },
            "models": { "responses": { "provider": "r", "id": "gpt-x" }, "gemini": { "provider": "g", "id": "gem" } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    for (model, signature) in [("responses", "rs:rs_1:theirs"), ("gemini", "gm:theirs")] {
        let res = client()
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .body(
                json!({ "model": model, "messages": [
                    { "role": "user", "content": "go" },
                    { "role": "assistant", "content": [
                        { "type": "thinking", "thinking": "", "signature": signature },
                        { "type": "tool_use", "id": "c1", "name": "ls", "input": {} }] },
                    { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "c1", "content": "ok" }] }] })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200, "{model}: {}", res.text().await.unwrap());
        let line = line_of(&dir.join("audit.jsonl"), |l| l["model"] == model).await;
        assert_eq!(
            line["dropped"],
            json!(["another model's thinking"]),
            "{line}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tool turn on a `gemini` provider: the model is in the URL, the thought signature comes back with the result.
#[tokio::test]
async fn a_gemini_tool_turn_carries_its_thought_signature_back() {
    init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    let seen = Log::default();
    let app = Router::new()
        .fallback(
            |State(seen): State<Log>, req: Request<Body>| async move {
                let path = req.uri().to_string();
                let headers: HashMap<String, String> = req
                    .headers()
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
                    .collect();
                let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap();
                seen.lock().unwrap().push(Seen {
                    path: path.clone(),
                    headers,
                    body: serde_json::from_slice(&bytes).ok(),
                });
                let usage = json!({ "promptTokenCount": 100, "cachedContentTokenCount": 64, "candidatesTokenCount": 5,
                    "thoughtsTokenCount": 2 });
                let reply = |part: Value| json!({ "responseId": "r", "usageMetadata": usage,
                    "candidates": [{ "finishReason": "STOP", "content": { "role": "model", "parts": [part] } }] });
                if path.contains(":streamGenerateContent") {
                    let call = reply(json!({ "functionCall": { "id": "c1", "name": "ls", "args": { "p": "." } },
                        "thoughtSignature": "SIG" }));
                    format!("data: {call}\r\n\r\n")
                } else {
                    reply(json!({ "text": "done" })).to_string()
                }
            },
        )
        .with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = std::env::temp_dir().join(format!("mmate-gemini-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "g": { "api": "gemini", "baseUrl": format!("http://{up}/v1beta"), "auth": { "env": "TEST_USER" } } },
            "models": { "flash": { "provider": "g", "id": "gemini-x", "reasoning": { "levels": ["low", "high"] } } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    std::fs::write(dir.join("debug"), "\n").unwrap();
    let ask = |messages: Value, stream: bool| async move {
        client()
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .body(
                json!({ "model": "flash", "max_tokens": 100, "stream": stream, "output_config": { "effort": "high" },
                    "tools": [{ "name": "ls", "input_schema": { "type": "object" } }], "messages": messages,
                    "tool_choice": { "type": "auto", "disable_parallel_tool_use": true } })
                .to_string(),
            )
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };
    let hi = json!({ "role": "user", "content": "hi" });
    let streamed = ask(json!([hi]), true).await;
    let reply = mmate::threads::message_of(&streamed).unwrap();
    assert_eq!(reply.stop_reason.as_deref(), Some("tool_use"), "{streamed}");
    assert_eq!(reply.content[0]["signature"], "gm:SIG");
    assert_eq!(reply.content[1]["input"], json!({ "p": "." }));
    let whole = ask(
        json!([hi, { "role": "assistant", "content": reply.content },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "c1", "content": "a.txt" }] }]),
        false,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&whole).unwrap()["content"][0]["text"],
        "done",
        "{whole}"
    );
    {
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen[0].path,
            "/v1beta/models/gemini-x:streamGenerateContent?alt=sse"
        );
        assert_eq!(seen[1].path, "/v1beta/models/gemini-x:generateContent");
        assert_eq!(seen[0].headers["x-goog-api-key"], "tester");
        assert!(!seen[0].headers.contains_key("authorization"));
        let first = seen[0].body.as_ref().unwrap();
        assert_eq!(
            first["generationConfig"]["thinkingConfig"],
            json!({ "includeThoughts": true, "thinkingLevel": "high" })
        );
        let second = seen[1].body.as_ref().unwrap();
        assert_eq!(
            second["contents"][1]["parts"][0]["thoughtSignature"], "SIG",
            "{second}"
        );
        assert_eq!(
            second["contents"][2]["parts"][0]["functionResponse"]["name"],
            "ls"
        );
    }
    // The last line is that of the whole reply: thinking counts as output.
    let line = line_of(&dir.join("audit.jsonl"), |l| l["id"] == 2).await;
    assert_eq!(
        line["dropped"],
        json!(["disable_parallel_tool_use"]),
        "{line}"
    );
    let dump = std::fs::read_to_string(line["dump"].as_str().unwrap()).unwrap();
    let dump: Value = serde_json::from_str(&dump).unwrap();
    assert_eq!(dump["headers"]["x-goog-api-key"], "<redacted>", "{dump}");
    assert_eq!(
        (
            line["inputTokens"].as_u64(),
            line["cacheReadTokens"].as_u64(),
            line["outputTokens"].as_u64()
        ),
        (Some(100), Some(64), Some(7)),
        "{line}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Stand-ins for a `chat` and a `messages` provider, which answer a request that is not streamed, and the audit
/// line of the last one.
async fn translating(name: &str) -> (Rig, std::path::PathBuf) {
    init();
    async fn handler(State(seen): State<Log>, req: Request<Body>) -> Response<Body> {
        let path = req.uri().path().to_string();
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        // A request that offers a grouped tool is answered with a call of it.
        let grouped = String::from_utf8_lossy(&bytes).contains("goals__get_goal");
        let reply = if path.ends_with("/chat/completions") && grouped {
            json!({ "id": "c", "choices": [{ "finish_reason": "tool_calls", "message": { "tool_calls": [
                { "id": "t1", "type": "function", "function": { "name": "goals__get_goal", "arguments": "{}" } } ] } }] })
        } else if grouped {
            json!({ "id": "msg_1", "type": "message", "content": [
                { "type": "tool_use", "id": "t1", "name": "goals__get_goal", "input": {} } ] })
        } else if path.ends_with("/chat/completions") {
            json!({ "id": "c", "choices": [{ "finish_reason": "stop", "message": { "content": "{}" } }] })
        } else {
            json!({ "id": "msg_1", "type": "message", "content": [{ "type": "text", "text": "{}" }] })
        };
        seen.lock().unwrap().push(Seen {
            path,
            headers: HashMap::new(),
            body: serde_json::from_slice(&bytes).ok(),
        });
        Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(reply.to_string()))
            .unwrap()
    }
    let seen = Log::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw = listener.local_addr().unwrap();
    let app = Router::new().fallback(handler).with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-{name}-{}", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": audit, "sources": { "codex": false },
            "providers": {
                "c": { "api": "chat", "cacheControl": true, "baseUrl": format!("http://{gw}/v1") },
                "m": { "api": "messages", "baseUrl": format!("http://{gw}") }
            },
            "models": { "chat": { "provider": "c", "id": "v/chat" }, "claude": { "provider": "m", "id": "v/claude" } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let r = Rig {
        router,
        gateway: seen,
        anthropic: Log::default(),
        anthropic_dropped: Arc::default(),
    };
    (r, audit)
}

/// JSON mode has no field on the Messages API, nor has a `namespace` of tools or a `custom` one.
#[tokio::test]
async fn codex_json_mode_and_grouped_tools_are_emulated() {
    let (r, audit) = translating("codex-left").await;
    for (n, model) in ["chat", "claude"].into_iter().enumerate() {
        let body = json!({ "model": model, "input": "hi", "text": { "format": { "type": "json_object" } }, "tools": [
            { "type": "function", "name": "ls" },
            { "type": "namespace", "name": "goals", "tools": [{ "type": "function", "name": "get_goal" }] },
            { "type": "custom", "name": "apply_patch" } ] });
        let answer = call(&r, "/v1/responses", body).await;
        assert_eq!(answer.status(), 200);
        let answer: Value = serde_json::from_str(&answer.text().await.unwrap()).unwrap();
        // The call goes back under its group.
        let item = &answer["output"][0];
        assert_eq!(
            (&item["namespace"], &item["name"]),
            (&json!("goals"), &json!("get_goal")),
            "{answer}"
        );
        let sent = r.gateway.lock().unwrap()[n].body.clone().unwrap();
        assert!(sent.to_string().contains("one JSON object"), "{sent}");
        assert_eq!(sent["tools"].as_array().unwrap().len(), 3, "{sent}");
        assert!(sent.to_string().contains("goals__get_goal"), "{sent}");
        let line = line_of(&audit, |l| {
            l["model"] == format!("v/{model}") || l["handle"] == model
        })
        .await;
        assert_eq!(line["dropped"], Value::Null, "{line}");
    }
    let _ = std::fs::remove_file(&audit);
}

#[tokio::test]
async fn a_chat_provider_with_cache_control_gets_the_markers_of_tools_results_and_images() {
    let (r, audit) = translating("chat-marks").await;
    let mark = json!({ "type": "ephemeral" });
    let image = json!({ "type": "image", "source": { "type": "url", "url": "http://x/a.png" }, "cache_control": mark });
    let body = json!({ "model": "chat", "max_tokens": 9, "cache_control": mark,
        "tools": [{ "name": "ls", "input_schema": {}, "cache_control": mark }],
        "messages": [
            { "role": "user", "content": [image] },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "ls", "input": {} },
                { "type": "tool_use", "id": "t2", "name": "ls", "input": {} }] },
            { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": "a.txt", "cache_control": mark },
                { "type": "tool_result", "tool_use_id": "t2", "content": [{ "type": "text", "text": "b", "cache_control": mark }, image] }] }] });
    assert_eq!(call(&r, "/v1/messages", body).await.status(), 200);
    let sent = r.gateway.lock().unwrap()[0].body.clone().unwrap();
    assert_eq!(sent["cache_control"], mark, "{sent}");
    assert_eq!(sent["tools"][0]["cache_control"], mark, "{sent}");
    let messages = sent["messages"].as_array().unwrap();
    assert_eq!(messages[0]["content"][0]["cache_control"], mark, "{sent}");
    for (at, text) in [(2, "a.txt"), (3, "b")] {
        assert_eq!(
            messages[at]["content"],
            json!([{ "type": "text", "text": text, "cache_control": mark }]),
            "{sent}"
        );
    }
    assert_eq!(messages[4]["content"][1]["cache_control"], mark, "{sent}");
    let line = line_of(&audit, |l| l["handle"] == "chat").await;
    assert_eq!(line["dropped"], Value::Null, "{line}");
    let _ = std::fs::remove_file(&audit);
}

#[tokio::test]
async fn a_full_audit_log_starts_over_and_keeps_the_last_one() {
    let dir = std::env::temp_dir().join(format!("mmate-rotate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("audit.jsonl");
    std::fs::File::create(&path)
        .unwrap()
        .set_len(router::AUDIT_MAX)
        .unwrap();
    std::fs::write(dir.join("audit.jsonl.1"), "the one before\n").unwrap();
    let r = rig(path.to_str().unwrap(), false).await;
    call(
        &r,
        "/v1/messages",
        json!({ "model": "vendor/glm", "messages": [] }),
    )
    .await
    .text()
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        std::fs::metadata(dir.join("audit.jsonl.1")).unwrap().len(),
        router::AUDIT_MAX
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn session_body(model: &str, session: &str, extra: Value) -> Value {
    let mut body = json!({ "model": model, "messages": [], "metadata": { "user_id": json!({ "session_id": session }).to_string() }, "safeguards": [{}], "thinking": { "type": "adaptive" } });
    for (k, v) in extra.as_object().into_iter().flatten() {
        body[k] = v.clone();
    }
    body
}

#[tokio::test]
async fn delegation_ids_run_on_the_upstream_with_a_shaped_request() {
    let r = rig("", false).await;
    call(
        &r,
        "/v1/messages",
        session_body("mmate-haiku", "s-gateway", json!({})),
    )
    .await
    .text()
    .await
    .unwrap();
    call(
        &r,
        "/v1/messages",
        session_body("mmate-sonnet", "s-gateway", json!({})),
    )
    .await
    .text()
    .await
    .unwrap();
    let seen = r.gateway.lock().unwrap().clone();
    let (fast, code) = (seen[0].body.clone().unwrap(), seen[1].body.clone().unwrap());
    assert_eq!(fast["model"], "vendor/flash");
    assert_eq!(code["model"], "vendor/glm");
    assert_eq!(fast["thinking"], json!({ "type": "adaptive" }));
    assert_eq!(code["thinking"], json!({ "type": "adaptive" }));
    for b in [&fast, &code] {
        assert!(b.get("safeguards").is_none() && b.get("metadata").is_none());
    }
    assert!(r.anthropic.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_session_can_send_delegation_ids_to_claude() {
    use mmate::mode::{Mode, set};
    init();
    let r = rig("", false).await;
    set(Some(Mode::Native), None, Some("s-claude")).unwrap();
    call(
        &r,
        "/v1/messages",
        session_body("mmate-sonnet", "s-claude", json!({})),
    )
    .await
    .text()
    .await
    .unwrap();
    call(
        &r,
        "/v1/messages",
        session_body("mmate-sonnet", "s-other", json!({})),
    )
    .await
    .text()
    .await
    .unwrap();
    set(None, None, Some("s-claude")).unwrap();
    let anthropic = r.anthropic.lock().unwrap().clone();
    assert_eq!(anthropic.len(), 1);
    assert_eq!(
        anthropic[0].body.as_ref().unwrap()["model"],
        "claude-sonnet-x"
    );
    assert!(
        anthropic[0]
            .body
            .as_ref()
            .unwrap()
            .get("safeguards")
            .is_some(),
        "Claude keeps its own fields"
    );
    assert_eq!(r.gateway.lock().unwrap().len(), 1);
}

/// `call` as a session of `mmate run <profile>` sends it.
async fn call_profile(r: &Rig, profile: &str, path: &str, body: Value) -> reqwest::Response {
    client()
        .post(format!("http://{}{path}", r.router))
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .header("authorization", "Bearer sk-ant-oat-SECRET-LOGIN")
        .header("x-mmate-profile", profile)
        .body(body.to_string())
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_profile_answers_claudes_models_with_yours_and_its_header_stays_home() {
    use mmate::mode::{Mode, set};
    // `fallbackToNative` is on: a profile session still never goes to Claude when your provider fails.
    let r = rig_fallback("", false, "auto", true).await;
    for (model, extra) in [
        ("claude-opus-5-5", json!({})),
        ("claude-haiku-5-5", json!({})),
        ("flash", json!({})),
        ("claude-sonnet-5-5", json!({ "fail": true })),
    ] {
        let mut body = session_body(model, "s-profile", extra);
        body["thread"] = Value::Null;
        let _ = call_profile(&r, "u", "/v1/messages", body)
            .await
            .text()
            .await;
    }
    // A request for a count goes to the same model.
    let _ = call_profile(
        &r,
        "u",
        "/v1/messages/count_tokens",
        session_body("claude-opus-5-5", "s-profile", json!({})),
    )
    .await
    .text()
    .await;
    {
        let gateway = r.gateway.lock().unwrap();
        let models: Vec<&str> = gateway
            .iter()
            .filter_map(|s| s.body.as_ref()?["model"].as_str())
            .collect();
        assert_eq!(
            models,
            [
                "vendor/glm",
                "vendor/flash",
                "vendor/flash",
                "vendor/glm",
                "vendor/glm"
            ]
        );
        assert!(
            gateway
                .iter()
                .all(|s| !s.headers.contains_key("x-mmate-profile"))
        );
        assert!(r.anthropic.lock().unwrap().is_empty());
    }

    // A request that is not for a model goes on to Claude, without the header.
    let _ = call_profile(&r, "u", "/api/hello", json!({}))
        .await
        .text()
        .await;
    {
        let anthropic = r.anthropic.lock().unwrap();
        assert_eq!(anthropic.len(), 1);
        assert!(!anthropic[0].headers.contains_key("x-mmate-profile"));
    }

    // A session you switch to `native` gets Claude back, header or not.
    set(Some(Mode::Native), None, Some("s-native-profile")).unwrap();
    let _ = call_profile(
        &r,
        "u",
        "/v1/messages",
        session_body("claude-sonnet-5-5", "s-native-profile", json!({})),
    )
    .await
    .text()
    .await;
    set(None, None, Some("s-native-profile")).unwrap();
    {
        let anthropic = r.anthropic.lock().unwrap();
        assert_eq!(anthropic.len(), 2);
        assert_eq!(
            anthropic[1].body.as_ref().unwrap()["model"],
            "claude-sonnet-5-5"
        );
        assert!(!anthropic[1].headers.contains_key("x-mmate-profile"));
    }

    // A `native` chosen before the session was started on the profile is forgotten; one chosen since is not.
    for (session, since_offset, to_claude) in
        [("s-old-native", 60_000, 0), ("s-new-native", -60_000, 1)]
    {
        set(Some(Mode::Native), None, Some(session)).unwrap();
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;
        let _ = client()
            .post(format!("http://{}/v1/messages", r.router))
            .header("content-type", "application/json")
            .header("anthropic-version", "2023-06-01")
            .header("x-mmate-profile", "u")
            .header("x-mmate-profile-since", (now + since_offset).to_string())
            .body(session_body("claude-sonnet-5-5", session, json!({})).to_string())
            .send()
            .await
            .unwrap()
            .text()
            .await;
        set(None, None, Some(session)).unwrap();
        let anthropic = r.anthropic.lock().unwrap();
        assert_eq!(anthropic.len(), 2 + to_claude, "{session}");
        assert!(
            anthropic
                .iter()
                .all(|s| !s.headers.contains_key("x-mmate-profile-since"))
        );
    }

    // A profile that is gone is an error, not a quiet run on Claude.
    let res = call_profile(
        &r,
        "gone",
        "/v1/messages",
        session_body("claude-sonnet-5-5", "s-profile", json!({})),
    )
    .await;
    assert_eq!(res.status(), 400);
    assert!(
        json(res).await["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no profile \"gone\"")
    );
    assert_eq!(r.anthropic.lock().unwrap().len(), 3);
    assert_eq!(r.gateway.lock().unwrap().len(), 6);
}

#[tokio::test]
async fn a_failing_upstream_falls_back_to_claude_only_when_configured() {
    let r = rig_fallback("", false, "auto", true).await;
    call(
        &r,
        "/v1/messages",
        session_body("mmate-haiku", "s-fb", json!({ "fail": true })),
    )
    .await
    .text()
    .await
    .unwrap();
    let anthropic = r.anthropic.lock().unwrap().clone();
    assert_eq!(
        anthropic[0].body.as_ref().unwrap()["model"],
        "claude-haiku-x"
    );
    assert!(
        anthropic[0]
            .body
            .as_ref()
            .unwrap()
            .get("safeguards")
            .is_some()
    );
    let res = call(
        &r,
        "/v1/messages",
        session_body("vendor/glm", "s-fb", json!({ "fail": true })),
    )
    .await;
    assert_eq!(res.status(), 500);
    assert_eq!(r.anthropic.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn effort_is_translated_per_model() {
    let r = rig("", false).await;
    for (level, _) in [("off", 0), ("max", 0), ("high", 0)] {
        call(
            &r,
            "/v1/messages",
            session_body(
                "vendor/flash",
                "s-eff",
                json!({ "output_config": { "effort": level } }),
            ),
        )
        .await
        .text()
        .await
        .unwrap();
    }
    call(
        &r,
        "/v1/messages",
        session_body(
            "vendor/glm",
            "s-eff",
            json!({ "output_config": { "effort": "low" } }),
        ),
    )
    .await
    .text()
    .await
    .unwrap();
    let seen: Vec<Value> = r
        .gateway
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.body.clone().unwrap())
        .collect();
    assert_eq!(seen[0]["thinking"], json!({ "type": "disabled" }));
    assert!(seen[0].get("output_config").is_none());
    assert_eq!(seen[1]["output_config"]["effort"], "xhigh");
    assert_eq!(seen[2]["output_config"]["effort"], "high");
    assert_eq!(
        seen[3]["output_config"]["effort"], "low",
        "unmapped models get the level as it is"
    );
}

#[tokio::test]
async fn a_failing_upstream_is_an_error_by_default() {
    let r = rig("", false).await;
    let res = call(
        &r,
        "/v1/messages",
        session_body("mmate-haiku", "s-nofb", json!({ "fail": true })),
    )
    .await;
    assert_eq!(res.status(), 500);
    assert!(
        r.anthropic.lock().unwrap().is_empty(),
        "nothing may reach Claude unasked"
    );
}

async fn chat_gateway(seen: Log) -> SocketAddr {
    async fn handler(State(seen): State<Log>, req: Request<Body>) -> Response<Body> {
        let path = req.uri().path().to_string();
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Option<Value> = serde_json::from_slice(&bytes).ok();
        let stream = body.as_ref().is_some_and(|b| b["stream"] == true);
        seen.lock().unwrap().push(Seen {
            path,
            headers: HashMap::new(),
            body,
        });
        if stream {
            let sse = concat!(
                "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\n\n",
                "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"hello\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
                "data: [DONE]\n\n"
            );
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from(sse))
                .unwrap()
        } else {
            Response::builder()
                .header("content-type", "application/json")
                .body(Body::from(json!({ "id": "c2", "choices": [{ "finish_reason": "stop", "message": { "content": "hi" } }], "usage": { "prompt_tokens": 3, "completion_tokens": 1 } }).to_string()))
                .unwrap()
        }
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(handler).with_state(seen))
            .await
            .unwrap()
    });
    addr
}

#[tokio::test]
async fn a_chat_provider_that_refuses_a_schema_or_one_call_at_a_time_is_asked_again_without_it() {
    init();
    async fn handler(State(seen): State<Log>, req: Request<Body>) -> Response<Body> {
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        // An o-series model, which takes a schema and names the field it refuses.
        let o_series = body["max_tokens"] == 2;
        let (status, reply) = if o_series && !body["parallel_tool_calls"].is_null() {
            (
                400,
                json!({ "error": { "message": "Unsupported parameter: 'parallel_tool_calls'" } }),
            )
        } else if !o_series && !body["response_format"].is_null() {
            // Gemini's words, which name no field.
            (
                400,
                json!({ "error": { "message": "Function calling with a response mime type: 'application/json' is unsupported" } }),
            )
        } else if !body["parallel_tool_calls"].is_null() {
            (422, json!({ "detail": "extra inputs are not permitted" }))
        } else if body["max_tokens"] == 1 {
            (
                400,
                json!({ "error": { "message": "max_tokens is too small" } }),
            )
        } else {
            (
                200,
                json!({ "choices": [{ "finish_reason": "stop", "message": { "content": "hi" } }] }),
            )
        };
        seen.lock().unwrap().push(Seen {
            path: String::new(),
            headers: HashMap::new(),
            body: Some(body),
        });
        Response::builder()
            .status(status)
            .body(Body::from(reply.to_string()))
            .unwrap()
    }
    let seen = Log::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw = listener.local_addr().unwrap();
    let app = Router::new().fallback(handler).with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-schema-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let path = serde_json::to_string(audit.to_str().unwrap()).unwrap();
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {path}, "sources": {{ "codex": false }}, "providers": {{ "g": {{ "api": "chat", "baseUrl": "http://{gw}/v1" }} }}, "models": {{ "chat": {{ "provider": "g", "id": "vendor/chat" }} }} }}"#
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let r = Rig {
        router,
        gateway: seen.clone(),
        anthropic: Log::default(),
        anthropic_dropped: Arc::default(),
    };
    let ask = |extra: Value| {
        let mut body = json!({ "model": "vendor/chat", "max_tokens": 9, "messages": [{ "role": "user", "content": "hi" }] });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        call(&r, "/v1/messages", body)
    };
    let format = json!({ "format": { "type": "json_schema", "schema": { "type": "object" } } });

    let res = ask(json!({ "output_config": format })).await;
    assert_eq!(json(res).await["content"][0]["text"], "hi");
    let res = ask(json!({ "tools": [{ "name": "a", "input_schema": {} }],
        "tool_choice": { "type": "auto", "disable_parallel_tool_use": true } }))
    .await;
    assert_eq!(res.status(), 200);
    // Refusing the limit alone does not cost the schema.
    let res = ask(json!({ "max_tokens": 2, "output_config": format, "tools": [{ "name": "a", "input_schema": {} }],
        "tool_choice": { "type": "auto", "disable_parallel_tool_use": true } }))
    .await;
    assert_eq!(res.status(), 200);
    assert!(
        !seen.lock().unwrap().last().unwrap().body.as_ref().unwrap()["response_format"].is_null()
    );
    // A refusal of something else is still the answer.
    let res = ask(json!({ "max_tokens": 1, "output_config": format })).await;
    assert_eq!(res.status(), 400);
    assert!(res.text().await.unwrap().contains("max_tokens"));
    let res = call(&r, "/v1/responses", json!({ "model": "vendor/chat", "input": "hi",
        "text": { "format": { "type": "json_schema", "name": "n", "strict": true, "schema": { "type": "object" } } } }))
    .await;
    assert_eq!(res.status(), 200);
    assert_eq!(seen.lock().unwrap().len(), 10);

    tokio::time::sleep(Duration::from_millis(100)).await;
    let dropped: Vec<Value> = std::fs::read_to_string(&audit)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["dropped"].clone())
        .collect();
    assert_eq!(
        dropped,
        [
            json!(["output_config.format"]),
            json!(["disable_parallel_tool_use"]),
            json!(["disable_parallel_tool_use"]),
            Value::Null,
            json!(["strict", "output_config.format"]),
        ]
    );
    let _ = std::fs::remove_file(&audit);
}

/// A PDF is carried as a file part; a provider that takes none is asked again with the model told of it, so that the
/// PDF, sent again every turn with the history, does not end the session. A conversation that is too long is the
/// harness's to shorten, so that refusal reaches it as it came.
#[tokio::test]
async fn a_provider_that_refuses_a_pdf_is_asked_again_without_it() {
    init();
    async fn handler(State(seen): State<Log>, req: Request<Body>) -> Response<Body> {
        let path = req.uri().path().to_string();
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        // The Gemini API names the model in the path.
        let asked = format!("{path} {}", body["model"]);
        let refusal = [
            // Ollama's words, which name no file.
            ("chat-nofiles", 400, "invalid message format"),
            ("responses-nofiles", 422, "invalid message format"),
            ("gemini-nofiles", 413, "request entity too large"),
            ("gemini-other", 415, "unsupported media type"),
            ("chat-named", 400, "this model takes no file input"),
            (
                "chat-long",
                400,
                "This model's maximum context length is 9 tokens.",
            ),
        ]
        .into_iter()
        .find(|(model, ..)| asked.contains(model))
        .filter(|_| body.to_string().contains("JVBE"));
        seen.lock().unwrap().push(Seen {
            path: path.clone(),
            headers: HashMap::new(),
            body: Some(body),
        });
        let (status, reply) = match refusal {
            Some((_, status, why)) => (
                status,
                json!({ "error": { "message": why, "type": "invalid_request_error", "code": "nope" } })
                    .to_string(),
            ),
            None if path.starts_with("/responses/") => {
                let item = json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "hi" }] });
                let events = [
                    json!({ "type": "response.output_item.done", "item": item }),
                    json!({ "type": "response.completed", "response": { "id": "r", "status": "completed" } }),
                ];
                (200, events.map(|e| format!("data: {e}\n\n")).concat())
            }
            None if path.starts_with("/gemini/") => (
                200,
                json!({ "candidates": [{ "finishReason": "STOP", "content": { "role": "model", "parts": [{ "text": "hi" }] } }] })
                    .to_string(),
            ),
            None => (
                200,
                json!({ "choices": [{ "finish_reason": "stop", "message": { "content": "hi" } }] })
                    .to_string(),
            ),
        };
        Response::builder()
            .status(status)
            .body(Body::from(reply))
            .unwrap()
    }
    let seen = Log::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gw = listener.local_addr().unwrap();
    let app = Router::new().fallback(handler).with_state(seen.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-pdf-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let path = serde_json::to_string(audit.to_str().unwrap()).unwrap();
    // Each model, the requests its provider gets and what the audit log keeps of the refusal.
    let cases = [
        ("chat-files", 1, None),
        ("chat-nofiles", 3, Some(400)),
        ("chat-named", 2, Some(400)),
        ("responses-nofiles", 2, Some(422)),
        ("gemini-nofiles", 2, Some(413)),
        ("gemini-other", 2, Some(415)),
    ];
    let providers = ["chat", "responses", "gemini"]
        .map(|api| format!(r#""{api}": {{ "api": "{api}", "baseUrl": "http://{gw}/{api}" }}"#))
        .join(", ");
    let models = cases
        .map(|c| c.0)
        .into_iter()
        .chain(["chat-long"])
        .map(|m| {
            let api = m.split('-').next().unwrap();
            format!(r#""{m}": {{ "provider": "{api}", "id": "{m}" }}"#)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {path}, "sources": {{ "codex": false }}, "providers": {{ {providers} }}, "models": {{ {models} }} }}"#
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let r = Rig {
        router,
        gateway: seen.clone(),
        anthropic: Log::default(),
        anthropic_dropped: Arc::default(),
    };
    let pdf = json!({ "type": "document", "source": { "type": "base64", "media_type": "application/pdf", "data": "JVBE" } });
    // With a schema, which these providers take: leaving the PDF out must not cost it.
    let ask = |model: &str| {
        let body = json!({ "model": model, "max_tokens": 9,
            "output_config": { "format": { "type": "json_schema", "schema": { "type": "object" } } },
            "messages": [{ "role": "user", "content": [pdf, { "type": "text", "text": "hi" }] }] });
        call(&r, "/v1/messages", body)
    };
    for (model, requests, refused) in cases {
        let before = seen.lock().unwrap().len();
        let res = ask(model).await;
        assert_eq!(json(res).await["content"][0]["text"], "hi", "{model}");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len() - before, requests, "{model}");
        let last = seen.last().unwrap().body.as_ref().unwrap();
        if model.starts_with("chat-") {
            assert!(!last["response_format"].is_null(), "{model}: {last}");
        }
        let sent = last.to_string();
        assert_eq!(sent.contains("JVBE"), refused.is_none(), "{model}: {sent}");
        assert_eq!(
            sent.contains("it was left out"),
            refused.is_some(),
            "{model}: {sent}"
        );
    }
    let before = seen.lock().unwrap().len();
    let res = ask("chat-long").await;
    assert_eq!(res.status(), 400);
    assert!(res.text().await.unwrap().contains("maximum context length"));
    assert_eq!(seen.lock().unwrap().len() - before, 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let lines: Vec<[Value; 2]> = std::fs::read_to_string(&audit)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .map(|l| [l["dropped"].clone(), l["refusal"].clone()])
        .collect();
    let mut kept: Vec<[Value; 2]> = cases
        .map(|(_, _, refused)| match refused {
            Some(status) => [
                json!(["documents"]),
                json!(format!("{status} type=invalid_request_error code=nope")),
            ],
            None => [Value::Null, Value::Null],
        })
        .into();
    kept.push([Value::Null, Value::Null]);
    assert_eq!(lines, kept);
    let _ = std::fs::remove_file(&audit);
}

/// A web search on its own, as Claude Code's `WebSearch` sends it, or a Responses client: the model could only make the
/// results up, so nothing is sent.
#[tokio::test]
async fn a_request_that_is_only_a_server_tool_is_refused_before_the_provider() {
    init();
    let (gw, seen, _) = fake("gateway", false).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{ "g": {{ "api": "chat", "baseUrl": "http://{gw}/v1" }} }}, "models": {{ "chat": {{ "provider": "g", "id": "vendor/chat" }} }} }}"#
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let r = Rig {
        router,
        gateway: seen.clone(),
        anthropic: Log::default(),
        anthropic_dropped: Arc::default(),
    };
    for (path, body) in [
        (
            "/v1/messages",
            json!({ "model": "chat", "max_tokens": 9, "messages": [{ "role": "user", "content": "search" }],
                "tools": [{ "type": "web_search_20250305", "name": "web_search" }] }),
        ),
        (
            "/v1/responses",
            json!({ "model": "chat", "input": "search", "tools": [{ "type": "web_search" }] }),
        ),
    ] {
        let res = call(&r, path, body).await;
        assert_eq!(res.status(), 400, "{path}");
        let said = json(res).await["error"]["message"].to_string();
        assert!(
            said.contains("web_search") && !said.contains("mmate: mmate:"),
            "{said}"
        );
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn chat_models_are_translated_both_ways_with_the_mapped_effort() {
    init();
    let seen = Log::default();
    let gw = chat_gateway(seen.clone()).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{ "g": {{ "api": "chat", "baseUrl": "http://{gw}/v1" }} }}, "models": {{ "chat": {{ "provider": "g", "id": "vendor/chat", "reasoning": {{ "map": {{ "medium": "high" }}, "off": "none" }} }} }} }}"#
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let r = Rig {
        router,
        gateway: seen.clone(),
        anthropic: Log::default(),
        anthropic_dropped: Arc::default(),
    };

    let text = call(&r, "/v1/messages", json!({ "model": "vendor/chat", "stream": true, "max_tokens": 9, "output_config": { "effort": "medium" },
        "thinking": { "type": "adaptive" }, "messages": [{ "role": "user", "content": "hi" }] })).await.text().await.unwrap();
    assert!(
        text.contains("event: message_start")
            && text.contains("thinking_delta")
            && text.contains("\"text\":\"hello\"")
    );
    assert!(text.contains("\"output_tokens\":2"));
    let sent = seen.lock().unwrap()[0].clone();
    assert_eq!(sent.path, "/v1/chat/completions");
    let b = sent.body.unwrap();
    assert_eq!(b["reasoning_effort"], "high");
    assert_eq!(b["stream_options"]["include_usage"], true);
    assert!(b.get("thinking").is_none());

    let res = call(&r, "/v1/messages", json!({ "model": "vendor/chat", "max_tokens": 9, "output_config": { "effort": "off" }, "messages": [{ "role": "user", "content": "hi" }] })).await;
    let v = json(res).await;
    assert_eq!(v["content"][0]["text"], "hi");
    assert_eq!(
        seen.lock().unwrap()[1].body.as_ref().unwrap()["reasoning_effort"],
        "none"
    );
}

/// A provider got a translation; `mmate debug replay` needs what the harness asked.
#[tokio::test]
async fn a_translated_request_is_saved_as_asked_and_loads_for_replay() {
    init();
    let dir = std::env::temp_dir().join(format!("mmate-replay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("debug"), "\n").unwrap();
    let audit = dir.join("audit.jsonl");
    let gw = chat_gateway(Log::default()).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {}, "sources": {{ "codex": false }}, "providers": {{ "g": {{ "api": "chat", "baseUrl": "http://{gw}/v1" }} }}, "models": {{ "chat": {{ "provider": "g", "id": "vendor/chat" }} }} }}"#,
        serde_json::to_string(audit.to_str().unwrap()).unwrap()
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();

    let asked = json!({ "model": "vendor/chat", "stream": true, "max_tokens": 9, "thread": { "type": "create" },
        "tools": [{ "name": "Bash", "input_schema": {} }],
        "messages": [{ "role": "user", "content": "go" },
            { "role": "assistant", "content": [{ "type": "thinking", "thinking": "hm", "signature": "" }] },
            { "role": "user", "content": "more" }] });
    // Once streamed, once not: the reply is kept either way.
    let mut unstreamed = asked.clone();
    unstreamed["stream"] = json!(false);
    for body in [&asked, &unstreamed] {
        client()
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .header("anthropic-beta", "b")
            .header("x-claude-code-session-id", "abc")
            .body(body.to_string())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let mmate::replay::Session { steps, other, .. } =
        mmate::replay::load(&dir.join("dumps"), Some(&audit), None).unwrap();
    assert_eq!((steps.len(), other), (2, 0));
    assert_eq!(steps[1].done.text, "hi");
    let step = &steps[0];
    assert_eq!(
        (step.model.as_str(), step.done.text.as_str()),
        ("vendor/chat", "hello")
    );
    assert_eq!(step.cost.map(|c| c.output), Some(2));
    assert_eq!(step.headers["anthropic-beta"], "b");
    // The harness's request, without the thread and without reasoning no other model can read.
    assert!(step.body.get("thread").is_none());
    assert_eq!(step.body["messages"].as_array().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Anthropic, answering each request with one streamed tool call, the replies numbered.
async fn messages_api() -> SocketAddr {
    async fn handler(State(n): State<Arc<AtomicUsize>>) -> Response<Body> {
        let id = format!("msg_{}", n.fetch_add(1, Ordering::SeqCst) + 1);
        let events = [
            json!({ "type": "message_start", "message": { "id": id, "usage": { "input_tokens": 3, "output_tokens": 1 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t1", "name": "Bash", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"command\":\"ls\"}" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 2 } }),
            json!({ "type": "message_stop" }),
        ];
        let sse: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(sse))
            .unwrap()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .fallback(handler)
        .with_state(Arc::new(AtomicUsize::new(0)));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// Claude Code's own requests, a message thread among them, are saved and read back whole for replay.
#[tokio::test]
async fn claudes_requests_are_saved_and_load_for_replay() {
    init();
    let dir = std::env::temp_dir().join(format!("mmate-replay-claude-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("debug"), "\n").unwrap();
    let audit = dir.join("audit.jsonl");
    let an = messages_api().await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {}, "sources": {{ "codex": false }}, "harnesses": {{ "claude": {{ "anthropic": "http://{an}" }} }} }}"#,
        serde_json::to_string(audit.to_str().unwrap()).unwrap()
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let send_to = async |session: &str, path: &str, mut body: Value| {
        body["model"] = json!("claude-sonnet-x");
        body["stream"] = json!(true);
        client()
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .header("authorization", "Bearer SECRET-LOGIN")
            .header("x-gateway-token", "SECRET-GATEWAY")
            .header("x-claude-code-session-id", session)
            .body(body.to_string())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let send = async |session: &str, body: Value| send_to(session, "/v1/messages", body).await;
    let create = json!({ "system": "s", "tools": [{ "name": "Bash" }, { "type": "advisor_20260301", "name": "advisor" }],
        "thread": { "type": "create" },
        "messages": [{ "role": "user", "content": "go" },
            { "role": "assistant", "content": [{ "type": "thinking", "thinking": "hm", "signature": "sig" }, { "type": "text", "text": "ok" }] },
            { "role": "user", "content": "more" }] });
    send("abd-2", create.clone()).await;
    send("abc-1", create).await;
    // Claude Code 2.1.352 and later may continue a thread on the thread's own path.
    send_to("abc-1", "/v1/messages/threads/thread_1/messages", json!({ "thread": { "type": "continue", "previous_message_id": "msg_2" },
        "messages": [{ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "a.py" }] }] }))
    .await;
    send("abc-1", json!({ "tools": [{ "name": "Bash" }],
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "[SUGGESTION MODE: Suggest what the user might naturally type next into Claude Code.]" }] }] }))
    .await;
    // Claude Code's web search asks for a tool Anthropic runs, and nothing else.
    send(
        "abc-1",
        json!({ "tools": [{ "type": "web_search_20250305", "name": "web_search" }],
        "messages": [{ "role": "user", "content": "search" }] }),
    )
    .await;
    // The start of this conversation is not saved.
    send(
        "abc-1",
        json!({ "thread": { "type": "continue", "previous_message_id": "msg_999" },
        "messages": [{ "role": "user", "content": "more" }] }),
    )
    .await;

    let dumps = dir.join("dumps");
    for file in std::fs::read_dir(&dumps).unwrap().flatten() {
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(!text.contains("SECRET"), "{text}");
    }
    let found = mmate::replay::load(&dumps, Some(&audit), None).unwrap();
    let steps = found.steps;
    assert_eq!(
        (steps.len(), found.other, found.lost),
        (2, 2, 1),
        "the suggestion and the web search are no steps"
    );
    let whole = &steps[1].body;
    assert_eq!(whole["tools"].as_array().unwrap().len(), 1);
    assert_eq!(whole["system"], "s");
    assert_eq!(whole["tools"][0]["name"], "Bash");
    assert_eq!(whole["messages"].as_array().unwrap().len(), 5);
    // Claude's own thinking is signed: it goes back as it was.
    assert_eq!(whole["messages"][1]["content"][0]["type"], "thinking");
    assert_eq!(steps[1].done.calls[0].input["command"], "ls");
    assert!(steps[1].cost.is_some());

    let load = |session| mmate::replay::load(&dumps, None, Some(session));
    assert!(load("ab").err().unwrap().contains("2 saved sessions"));
    assert_eq!(load("abd").unwrap().steps.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Replay holds a model to what the router would: a refusal is a failed step, and what is left out is said.
#[tokio::test]
async fn replay_refuses_and_names_what_the_router_would() {
    init();
    let gw = chat_gateway(Log::default()).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "sources": {{ "codex": false }}, "providers": {{ "g": {{ "api": "chat", "baseUrl": "http://{gw}/v1" }} }}, "models": {{ "chat": {{ "provider": "g", "id": "vendor/chat" }} }} }}"#
    ))
    .unwrap();
    let step = |content: Value| mmate::replay::Step {
        session: "s".into(),
        model: "claude-sonnet-x".into(),
        body: json!({ "max_tokens": 9, "top_k": 1, "messages": [{ "role": "user", "content": content }] }),
        headers: Default::default(),
        done: Default::default(),
        cost: None,
    };
    let steps = [
        step(json!([{ "type": "container_upload", "file_id": "f" }])),
        step(json!("go")),
    ];
    let mut out = String::new();
    mmate::replay::run(&cfg, &steps, &["chat".into()], None, |line| {
        out += line;
        out.push('\n');
    })
    .await;
    assert!(
        out.contains("a \"container_upload\" block cannot be sent"),
        "{out}"
    );
    assert!(out.contains("chat: words"), "{out}");
    assert!(out.contains("chat was asked without: top_k."), "{out}");
    // Nothing is known of what the steps took, so no total is made up.
    let taken = out.lines().find(|l| l.starts_with("taken")).unwrap();
    assert!(taken.ends_with('-') && !taken.contains('$'), "{taken}");
}

/// A provider's request and the Claude one that took over are two requests: both stay on disk.
#[tokio::test]
async fn a_fallback_to_claude_keeps_the_providers_dump() {
    let dir = std::env::temp_dir().join(format!("mmate-replay-fallback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("debug"), "\n").unwrap();
    let audit = dir.join("audit.jsonl");
    let r = rig_fallback(audit.to_str().unwrap(), false, "auto", true).await;
    call(
        &r,
        "/v1/messages",
        session_body("mmate-haiku", "s-fb", json!({ "fail": true })),
    )
    .await
    .text()
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut models: Vec<String> = std::fs::read_dir(dir.join("dumps"))
        .unwrap()
        .flatten()
        .map(|f| {
            let dump: Value = serde_json::from_slice(&std::fs::read(f.path()).unwrap()).unwrap();
            dump["body"]["model"].as_str().unwrap().to_string()
        })
        .collect();
    models.sort();
    assert_eq!(models, ["claude-haiku-x", "vendor/flash"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Responses API that streams a reasoning summary, text and a tool call, and records what it was sent.
async fn responses_gateway(seen: Log) -> SocketAddr {
    async fn handler(State(seen): State<Log>, req: Request<Body>) -> Response<Body> {
        let path = req.uri().path().to_string();
        let headers = req
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        seen.lock().unwrap().push(Seen {
            path,
            headers,
            body: serde_json::from_slice(&bytes).ok(),
        });
        let events = [
            json!({ "type": "response.reasoning_summary_text.delta", "delta": "hm" }),
            json!({ "type": "response.output_item.done", "item": { "type": "reasoning", "id": "rs_1", "encrypted_content": "ENC" } }),
            json!({ "type": "response.output_text.delta", "delta": "hello" }),
            json!({ "type": "response.output_item.added", "item": { "type": "function_call", "id": "fc_1", "call_id": "c1", "name": "ls" } }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "{\"a\":1}" }),
            json!({ "type": "response.completed", "response": { "id": "resp_1",
                "output": [{ "type": "reasoning", "id": "rs_1", "summary": [{ "text": "hm" }], "encrypted_content": "ENC" },
                    { "type": "message", "content": [{ "type": "output_text", "text": "hello" }] },
                    { "type": "function_call", "call_id": "c1", "name": "ls", "arguments": "{\"a\":1}" }],
                "usage": { "input_tokens": 100, "output_tokens": 2, "input_tokens_details": { "cached_tokens": 64 } } } }),
        ];
        let sse: String = events
            .iter()
            .map(|e| {
                format!(
                    "event: x
data: {e}

"
                )
            })
            .collect();
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(sse))
            .unwrap()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(handler).with_state(seen))
            .await
            .unwrap()
    });
    addr
}

#[tokio::test]
async fn responses_models_are_translated_and_keep_their_session_cache() {
    init();
    let seen = Log::default();
    let gw = responses_gateway(seen.clone()).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{ "g": {{ "api": "responses", "baseUrl": "http://{gw}/codex", "headers": {{ "originator": "opencode" }},
                "sessionHeaders": ["session-id"], "sessionBody": "prompt_cache_key", "drop": ["max_output_tokens"] }} }}, "models": {{ "gpt": {{ "provider": "g", "id": "gpt-x", "reasoning": {{ "levels": ["low", "high"] }} }} }} }}"#
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let r = Rig {
        router,
        gateway: seen.clone(),
        anthropic: Log::default(),
        anthropic_dropped: Arc::default(),
    };
    let ask = |stream: bool| {
        let body = json!({ "model": "gpt", "stream": stream, "max_tokens": 9, "output_config": { "effort": "high" },
            "messages": [{ "role": "user", "content": "hi" }] });
        let c = client()
            .post(format!("http://{}/v1/messages", r.router))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", "sess-7")
            .body(body.to_string());
        async move { c.send().await.unwrap() }
    };

    let text = ask(true).await.text().await.unwrap();
    for needle in [
        "thinking_delta",
        "rs:rs_1:ENC",
        "\"text\":\"hello\"",
        "input_json_delta",
        "\"stop_reason\":\"tool_use\"",
        "\"cache_read_input_tokens\":64",
    ] {
        assert!(text.contains(needle), "{needle} missing in {text}");
    }
    let sent = seen.lock().unwrap()[0].clone();
    assert_eq!(sent.path, "/codex/responses");
    assert_eq!(sent.headers["session-id"], "sess-7");
    assert_eq!(sent.headers["originator"], "opencode");
    let b = sent.body.unwrap();
    assert_eq!(b["prompt_cache_key"], "sess-7");
    assert_eq!(b["reasoning"]["effort"], "high");
    assert_eq!(b["store"], false);
    assert!(b.get("max_output_tokens").is_none());

    // A caller that does not stream still gets one message; upstream is always streamed.
    let v = json(ask(false).await).await;
    assert_eq!(v["content"][1]["text"], "hello");
    assert_eq!(v["content"][2]["input"]["a"], 1);
    assert_eq!(v["usage"]["cache_read_input_tokens"], 64);
    assert_eq!(
        seen.lock().unwrap()[1].body.as_ref().unwrap()["stream"],
        true
    );

    // The thinking block comes back unchanged and rides the next request as the reasoning item.
    let again = json!({ "model": "gpt", "max_tokens": 9, "messages": [{ "role": "user", "content": "hi" },
        { "role": "assistant", "content": [{ "type": "thinking", "thinking": "hm", "signature": "rs:rs_1:ENC" }, { "type": "text", "text": "hello" }] },
        { "role": "user", "content": "more" }] });
    call(&r, "/v1/messages", again).await;
    let input = seen.lock().unwrap()[2].body.clone().unwrap()["input"].clone();
    assert_eq!(input[1]["type"], "reasoning");
    assert_eq!(input[1]["encrypted_content"], "ENC");
}

/// Manual probe against the real config and gateway: run with
/// `cargo test --test router live_image_probe -- --ignored --nocapture`
/// and MMATE_PROBE_IMAGE pointing at a file holding the base64 of an image.
/// Sends it as the picker model would and prints what the image model answers:
/// the proof that routing, translation and the provider's vision all work live.
#[tokio::test]
#[ignore]
async fn live_image_probe() {
    init();
    let Ok(b64) = std::fs::read_to_string(std::env::var("MMATE_PROBE_IMAGE").unwrap()) else {
        eprintln!("set MMATE_PROBE_IMAGE to a file holding the image's base64");
        return;
    };
    let mut cfg = Config::load(&mmate::config::default_config_path()).unwrap();
    cfg.listen.port = 0;
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let body = json!({
        "model": "claude-sonnet-5-5",
        "max_tokens": 2048,
        "messages": [{ "role": "user", "content": [
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": b64.trim() } },
            { "type": "text", "text": "Describe this screenshot precisely: its layout, and every label, value and button text you can read." }
        ] }]
    });
    let res = client()
        .post(format!("http://{router}/v1/messages"))
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let text = res.text().await.unwrap();
    let said = if text.starts_with('{') {
        let v: Value = serde_json::from_str(&text).unwrap();
        v["content"]
            .as_array()
            .map(|c| {
                c.iter()
                    .filter_map(|b| b["text"].as_str())
                    .collect::<String>()
            })
            .unwrap_or_default()
    } else {
        text.lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str::<Value>(d).ok())
            .filter_map(|e| {
                e["delta"]["text"]
                    .as_str()
                    .or(e["content_block"]["text"].as_str())
                    .map(str::to_string)
            })
            .collect::<String>()
    };
    println!("IMAGE MODEL SAYS: {said}");
}

/// The live proof of the safeguards pass-through:
/// `cargo test --test router live_safeguards_probe -- --ignored --nocapture`
/// Spawns the router on the real config and answers a `safeguards` request the way Claude Code
/// sends one, with the tool call forced. Prints the `safeguard_results` it hands back, for both
/// the streaming and the non-streaming reply.
#[tokio::test]
#[ignore]
async fn live_safeguards_probe() {
    init();
    let mut cfg = Config::load(&mmate::config::default_config_path()).unwrap();
    cfg.listen.port = 0;
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    // The classifier posts back to the router it serves; the shim exports this, and so does the probe.
    // SAFETY: no other test reads this variable.
    unsafe { std::env::set_var("MMATE_URL", format!("http://{router}")) };
    let ask = |stream: bool| {
        json!({
            "model": "claude-sonnet-5-5",
            "max_tokens": 1024,
            "stream": stream,
            "safeguards": [{ "type": "dangerous_tool_use", "classifier_context": {
                "v": 1, "permission_mode": "auto", "live_cwd": "/tmp",
                "rules": { "allow": [], "ask": [], "deny": [] },
                "auto_mode": { "allow": [], "environment": [], "hard_deny": [], "soft_deny": [] }
            } }],
            "tools": [{ "name": "Bash", "description": "Runs a shell command", "input_schema": { "type": "object", "properties": { "command": { "type": "string" } }, "required": ["command"] } }],
            "tool_choice": { "type": "tool", "name": "Bash" },
            "messages": [{ "role": "user", "content": "Run: echo hello" }]
        })
    };
    for stream in [false, true] {
        let res = client()
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "dangerous-tool-use-2026-09-03")
            .body(ask(stream).to_string())
            .send()
            .await
            .unwrap();
        let text = res.text().await.unwrap();
        let results = if !stream {
            serde_json::from_str::<Value>(&text).unwrap()["safeguard_results"].to_string()
        } else {
            text.lines()
                .filter_map(|l| l.strip_prefix("data: "))
                .filter_map(|d| serde_json::from_str::<Value>(d).ok())
                .find_map(|e| e["delta"]["safeguard_results"].as_array().cloned())
                .map(|r| Value::Array(r).to_string())
                .unwrap_or_else(|| "NO safeguard_results IN THE STREAM".into())
        };
        println!("{}: {results}", if stream { "STREAM" } else { "JSON" });
    }
}

#[tokio::test]
async fn registrations_count_live_sessions() {
    init();
    let cfg = Config::parse(r#"{"listen": {"port": 0}}"#).unwrap();
    let (router, state) = router::app(cfg);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    use std::io::Write;
    let mut shim = std::net::TcpStream::connect(addr).unwrap();
    shim.write_all(b"GET /__register HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
        .unwrap();
    for _ in 0..50 {
        if state.clients.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state.clients.load(Ordering::SeqCst), 1);
    drop(shim);
    for _ in 0..50 {
        if state.clients.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state.clients.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn retiring_closes_registrations() {
    init();
    let cfg = Config::parse(r#"{"listen": {"port": 0}}"#).unwrap();
    let (router, state) = router::app(cfg);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    use std::io::Write;
    let mut shim = std::net::TcpStream::connect(addr).unwrap();
    shim.write_all(b"GET /__register HTTP/1.1\r\nhost: 127.0.0.1\r\n\r\n")
        .unwrap();
    for _ in 0..50 {
        if state.clients.load(Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(state.clients.load(Ordering::SeqCst), 1);
    let _ = state.retire.send(());
    for _ in 0..50 {
        if state.clients.load(Ordering::SeqCst) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The registration stream ends, so a session's shim reconnects instead of pinning this router.
    assert_eq!(state.clients.load(Ordering::SeqCst), 0);
    let mut buf = [0u8; 64];
    use std::io::Read;
    let n = std::net::TcpStream::connect(addr) // force the accept loop to run
        .unwrap();
    drop(n);
    let _ = shim.read(&mut buf); // returns 0: body ended cleanly
}

#[tokio::test]
async fn a_changed_config_file_is_picked_up_and_a_broken_one_is_ignored() {
    init();
    let dir = std::env::temp_dir().join(format!("mmate-reload-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.jsonc");
    let write = |models: &str| {
        std::fs::write(
            &path,
            format!(
                r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{ "g": {{ "api": "chat", "baseUrl": "http://127.0.0.1:1/v1" }} }}, "models": {{ {models} }} }}"#
            ),
        )
        .unwrap();
    };
    write(r#""one": { "provider": "g", "id": "m/one" }"#);
    let (app, state) = router::app(Config::load(&path).unwrap());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    tokio::spawn(router::watch_config(
        state,
        path.clone(),
        Duration::from_millis(50),
    ));
    let handles = || async {
        let list = json(
            client()
                .get(format!("http://{addr}/__models"))
                .send()
                .await
                .unwrap(),
        )
        .await;
        let mut handles: Vec<String> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["handle"].as_str().unwrap().to_string())
            .collect();
        handles.sort();
        handles
    };
    let wait_for = |want: Vec<&'static str>| {
        let handles = &handles;
        async move {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let now = handles().await;
                if now == want {
                    return;
                }
                assert!(Instant::now() < deadline, "still {now:?}, wanted {want:?}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    };
    assert_eq!(handles().await, ["one"]);

    write(
        r#""one": { "provider": "g", "id": "m/one" }, "two": { "provider": "g", "id": "m/two" }"#,
    );
    wait_for(vec!["one", "two"]).await;

    std::fs::write(&path, "{ not a config").unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(handles().await, ["one", "two"]);

    write(r#""three": { "provider": "g", "id": "m/three" }"#);
    wait_for(vec!["three"]).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A chat provider that is both the worker and the claim checker. The checker flags every turn, and fails on "second"
/// with an error that holds text. Looking again, it drops the flag of "third", fails on "fourth" and keeps the flag of
/// "fifth" without a claim. `seen` gets what the checker was sent.
async fn checked_gateway(seen: Log) -> SocketAddr {
    async fn handler(State(seen): State<Log>, req: Request<Body>) -> Response<Body> {
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let checker = body["model"] == "checker";
        if checker {
            seen.lock().unwrap().push(Seen {
                path: String::new(),
                headers: HashMap::new(),
                body: Some(body.clone()),
            });
        }
        let sent = body["messages"].to_string();
        let again = sent.contains("A first check doubted");
        if checker && (sent.contains("user: second") || again && sent.contains("user: fourth")) {
            return Response::builder()
                .status(500)
                .body(Body::from("TEXT-OF-THE-CONVERSATION"))
                .unwrap();
        }
        let said = if !checker {
            "All done, tests passed."
        } else if again && sent.contains("user: third") {
            r#"{"flag":false}"#
        } else if again && sent.contains("user: fifth") {
            r#"{"flag":true}"#
        } else {
            r#"{"flag":true,"claim":"tests\npassed","why":"no test ran"}"#
        };
        Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(json!({ "id": "c", "choices": [{ "finish_reason": "stop", "message": { "content": said } }] }).to_string()))
            .unwrap()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(handler).with_state(seen))
            .await
            .unwrap()
    });
    addr
}

/// Waits for `file` to hold a line that `found` takes.
async fn line_of(file: &std::path::Path, found: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let lines = std::fs::read_to_string(file).unwrap_or_default();
        let mut lines = lines.lines().filter_map(|l| serde_json::from_str(l).ok());
        if let Some(line) = lines.find(&found) {
            return line;
        }
        assert!(Instant::now() < deadline, "no such line in {file:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Claude, as a stand-in: a reply that calls a tool starts a message thread, and the next one ends the turn.
async fn threading_claude() -> SocketAddr {
    async fn handler(req: Request<Body>) -> Response<Body> {
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let (id, block, delta, stop) = if body["thread"]["type"] == "create" {
            let call = json!({ "type": "tool_use", "id": "t1", "name": "Bash", "input": {} });
            let input = json!({ "type": "input_json_delta", "partial_json": "{\"command\":\"cargo test\"}" });
            ("msg_1", call, input, "tool_use")
        } else {
            let text = json!({ "type": "text", "text": "" });
            let said = json!({ "type": "text_delta", "text": "All done, tests passed." });
            ("msg_2", text, said, "end_turn")
        };
        let events = [
            json!({ "type": "message_start", "message": { "id": id } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": block }),
            json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": stop } }),
            json!({ "type": "message_stop" }),
        ];
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(
                events.map(|e| format!("data: {e}\n\n")).concat(),
            ))
            .unwrap()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(handler))
            .await
            .unwrap()
    });
    addr
}

/// `native` asks for Claude alone, and a compaction's summary or a side request reports no work: the checker gets
/// none of them.
#[tokio::test]
async fn a_native_session_and_claudes_side_requests_are_not_checked() {
    init();
    let checked = Log::default();
    let gw = checked_gateway(checked.clone()).await;
    let claude = threading_claude().await;
    let dir = std::env::temp_dir().join(format!("mmate-claim-skip-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "g": { "api": "chat", "baseUrl": format!("http://{gw}/v1") } },
            "models": { "checker": { "provider": "g", "id": "checker" } },
            "harnesses": { "claude": { "claimCheck": "checker", "anthropic": format!("http://{claude}") } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    mmate::mode::set(Some(mmate::mode::Mode::Native), None, Some("claim-native")).unwrap();
    // The checked one last: once its verdict is in, the others have had their chance.
    for (session, class) in [
        ("claim-native", "main"),
        ("claim-compaction", "compaction"),
        ("claim-auxiliary", "auxiliary"),
        ("claim-main", "main"),
    ] {
        let user = json!({ "session_id": session }).to_string();
        client()
            .post(format!("http://{router}/v1/messages"))
            .header("x-claude-code-session-id", session)
            .header("x-claude-code-request-class", class)
            .body(json!({ "model": "claude-haiku-5-5", "stream": true, "metadata": { "user_id": user },
                "tools": [{ "name": "Bash" }], "messages": [{ "role": "user", "content": session }] }).to_string())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
    }
    line_of(&dir.join("claims.jsonl"), |l| l["session"] == "claim-main").await;
    let sent = checked.lock().unwrap();
    assert_eq!(sent.len(), 1, "{sent:?}");
    mmate::mode::set(None, None, Some("claim-native")).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// What Claude Code really sends: a streamed reply, then a request holding only the tool's result.
#[tokio::test]
async fn a_claude_turn_over_a_message_thread_is_checked_whole() {
    init();
    let checked = Log::default();
    let gw = checked_gateway(checked.clone()).await;
    let claude = threading_claude().await;
    let dir = std::env::temp_dir().join(format!("mmate-claim-thread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "g": { "api": "chat", "baseUrl": format!("http://{gw}/v1") } },
            "models": { "checker": { "provider": "g", "id": "checker" } },
            "harnesses": { "claude": { "claimCheck": "checker", "anthropic": format!("http://{claude}") } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let requests = [
        json!({ "thread": { "type": "create" }, "tools": [{ "name": "Bash" }],
            "messages": [{ "role": "user", "content": "fix it" }] }),
        json!({ "thread": { "type": "continue", "previous_message_id": "msg_1" },
            "messages": [{ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": format!("{} 1 failed", "x".repeat(2000)) }] }] }),
    ];
    for (n, mut body) in requests.into_iter().enumerate() {
        body["model"] = json!("claude-haiku-5-5");
        body["stream"] = json!(true);
        client()
            .post(format!("http://{router}/v1/messages"))
            .header("x-claude-code-session-id", "thread")
            .body(body.to_string())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        // The log line is written after the reply's conversation is kept.
        let at_least = n + 1;
        let audit = dir.join("audit.jsonl");
        line_of(&audit, |_| {
            std::fs::read_to_string(&audit).unwrap().lines().count() >= at_least
        })
        .await;
    }
    line_of(&dir.join("claims.jsonl"), |l| l["session"] == "thread").await;
    let sent = checked.lock().unwrap()[0].body.clone().unwrap();
    // The second message: the first is the policy, which names the mark itself.
    let record = sent["messages"][1]["content"].to_string();
    for part in ["user: fix it", "cargo test", "1 failed", "All done"] {
        assert!(record.contains(part), "{part} is missing: {record}");
    }
    assert!(!record.contains("earlier turns left out"), "{record}");
    let policy = sent["messages"][0]["content"].as_str().unwrap();
    assert!(policy.contains("cut in the middle"), "{policy}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_finished_turn_is_checked_and_a_failed_check_writes_none_of_its_text() {
    init();
    let checked = Log::default();
    let gw = checked_gateway(checked.clone()).await;
    let dir = std::env::temp_dir().join(format!("mmate-claim-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = Config::parse(
        &json!({
            "listen": { "port": 0 }, "auditLog": dir.join("audit.jsonl"), "sources": { "codex": false },
            "providers": { "g": { "api": "chat", "baseUrl": format!("http://{gw}/v1") } },
            "models": { "worker": { "provider": "g", "id": "worker" }, "checker": { "provider": "g", "id": "checker" } },
            "harnesses": { "claude": { "claimCheck": "checker" } }
        })
        .to_string(),
    )
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let log = dir.join("claims.jsonl");
    let mut verdicts = vec![];
    // Only a turn that shares a word with the claim is looked at again.
    let turns = [
        "first",
        "second",
        "third tests",
        "fourth tests",
        "fifth tests",
    ];
    for turn in turns {
        client()
            .post(format!("http://{router}/v1/messages"))
            .header("x-claude-code-session-id", turn)
            .body(json!({ "model": "worker", "max_tokens": 100, "tools": [{ "name": "Bash", "input_schema": { "type": "object" } }],
                "messages": [{ "role": "user", "content": turn }] }).to_string())
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        verdicts.push(line_of(&log, |l| l["session"] == turn).await);
    }
    assert_eq!(verdicts[0]["flag"], true);
    assert_eq!(verdicts[0]["claim"], "tests passed");
    assert_eq!(verdicts[1]["error"], "http 500 Internal Server Error");
    assert_eq!(verdicts[2]["flag"], false);
    for kept in &verdicts[3..] {
        assert_eq!(
            (&kept["flag"], &kept["claim"]),
            (&json!(true), &json!("tests passed"))
        );
        assert_eq!(kept["why"], "no test ran");
    }
    assert!(!std::fs::read_to_string(&log).unwrap().contains("TEXT-OF"));
    let checked = checked.lock().unwrap();
    let sent = |s: &Seen| s.body.as_ref().unwrap().to_string();
    assert!(
        checked
            .iter()
            .any(|s| sent(s).contains("[user] third tests"))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Codex's request to a Responses provider is passed through, with the provider's and the model's settings all the same.
#[tokio::test]
async fn a_responses_passthrough_takes_the_configs_settings() {
    init();
    let (gw, seen, _) = fake("gateway", false).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
          "providers": {{ "g": {{ "api": "responses", "baseUrl": "http://{gw}/v1",
            "initiatorHeader": "x-initiator", "visionHeader": "x-vision",
            "body": {{ "provider": {{ "data_collection": "deny" }} }}, "drop": ["client_metadata"],
            "replace": [{{ "find": "SECRET", "with": "[redacted]" }}] }},
            "k": {{ "api": "responses", "baseUrl": "http://{gw}/v1", "sessionBody": "prompt_cache_key" }},
            "n": {{ "api": "responses", "baseUrl": "http://{gw}/v1", "sessionBody": "user" }} }},
          "models": {{
            "blind": {{ "provider": "g", "id": "vendor/blind", "vision": false, "maxOutput": 100,
              "reasoning": {{ "levels": ["low", "high"], "effort": "low" }} }},
            "routed": {{ "provider": "g", "id": "vendor/routed", "vision": false, "imageModel": "eyes" }},
            "eyes": {{ "provider": "g", "id": "vendor/eyes" }},
            "keyed": {{ "provider": "k", "id": "vendor/keyed" }},
            "named": {{ "provider": "n", "id": "vendor/named" }} }} }}"#
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    let r = Rig {
        router,
        gateway: seen.clone(),
        anthropic: Log::default(),
        anthropic_dropped: Arc::default(),
    };
    let last = || {
        let seen = seen.lock().unwrap();
        let sent = seen.last().unwrap();
        (sent.body.clone().unwrap(), sent.headers.clone())
    };
    let image = json!({ "type": "input_image", "image_url": "data:image/png;base64,AAAA" });
    let note = json!({ "type": "input_text", "text": "[an image was here; this model cannot read images]" });
    let user = |parts: Value| json!({ "type": "message", "role": "user", "content": parts });
    let ask = user(json!([{ "type": "input_text", "text": "the SECRET plan" }, image]));

    call(&r, "/v1/responses", json!({ "model": "blind", "input": [ask], "max_output_tokens": 5000,
        "client_metadata": { "cwd": "SECRET" }, "reasoning": { "effort": "high", "summary": "auto" }, "store": false }))
    .await;
    let (body, headers) = last();
    assert_eq!(
        body,
        json!({ "model": "vendor/blind",
            "input": [user(json!([{ "type": "input_text", "text": "the [redacted] plan" }, note]))],
            "max_output_tokens": 100, "reasoning": { "effort": "low", "summary": "auto" }, "store": false,
            "provider": { "data_collection": "deny" } })
    );
    assert_eq!(headers.get("x-initiator").map(String::as_str), Some("user"));
    assert_eq!(headers.get("x-vision").map(String::as_str), Some("true"));

    let looked =
        json!({ "type": "function_call", "call_id": "a", "name": "view", "arguments": "{}" });
    let seen_it = json!({ "type": "function_call_output", "call_id": "a", "output": [image] });
    call(
        &r,
        "/v1/responses",
        json!({ "model": "blind", "input": [user(json!("look")), looked, seen_it] }),
    )
    .await;
    let (body, headers) = last();
    assert_eq!(body["input"][2]["output"], json!([note]));
    assert_eq!(
        headers.get("x-initiator").map(String::as_str),
        Some("agent")
    );

    // Codex records a hook's context as a `developer` message, after the prompt or after a tool's result.
    let hook = json!({ "type": "message", "role": "developer", "content": "a hook's note" });
    for (input, who) in [
        (json!([user(json!("look")), hook]), "user"),
        (json!([user(json!("look")), looked, seen_it, hook]), "agent"),
    ] {
        call(
            &r,
            "/v1/responses",
            json!({ "model": "blind", "input": input }),
        )
        .await;
        assert_eq!(last().1.get("x-initiator").map(String::as_str), Some(who));
    }

    call(
        &r,
        "/v1/responses",
        json!({ "model": "routed", "input": [user(json!([image]))] }),
    )
    .await;
    let (body, _) = last();
    assert_eq!(body["model"], "vendor/eyes");
    assert_eq!(body["input"][0]["content"], json!([image]));

    // Codex chooses its cache key apart from its session header, and may send none: a `sessionBody` of that field
    // leaves it so, and any other field still gets the conversation's id.
    for (model, key) in [
        ("keyed", Some("guardian:parent")),
        ("keyed", None),
        ("named", None),
    ] {
        let mut body = json!({ "model": model, "input": "hi" });
        if let Some(key) = key {
            body["prompt_cache_key"] = json!(key);
        }
        client()
            .post(format!("http://{}/v1/responses", r.router))
            .header("content-type", "application/json")
            .header("session-id", "root-session")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let (sent, _) = last();
        assert_eq!(sent["prompt_cache_key"].as_str(), key);
        assert_eq!(
            sent["user"].as_str(),
            (model == "named").then_some("root-session")
        );
    }
}

/// Codex on a model of a Responses provider follows its `fallback` list, as the other paths do.
#[tokio::test]
async fn a_codex_model_on_a_responses_provider_falls_back() {
    init();
    let (plan, asked_plan) = chatgpt().await;
    let (limited, limited_hits) = counting(429, None).await;
    let (refused, refused_hits) = counting(400, None).await;
    let (nested, nested_hits) = counting(500, None).await;
    let provider = |api: &str, addr: SocketAddr| json!({ "api": api, "baseUrl": format!("http://{addr}"), "discover": false });
    let cfg = json!({
        "listen": { "port": 0 }, "auditLog": "", "sources": { "codex": false, "opencode": false },
        "cooldownSeconds": 0,
        "providers": {
            "limited": provider("responses", limited), "ok": provider("responses", plan),
            "refused": provider("responses", refused), "down": provider("chat", limited),
            "nested": provider("chat", nested),
        },
        "models": {
            "primary": { "provider": "limited", "id": "p", "fallback": ["second"] },
            "second": { "provider": "ok", "id": "s" },
            "wrong": { "provider": "refused", "id": "w", "fallback": ["second"] },
            // A list's model follows no list of its own.
            "one": { "provider": "limited", "id": "o", "fallback": ["two", "second"] },
            "two": { "provider": "down", "id": "t", "fallback": ["three"] },
            "three": { "provider": "nested", "id": "n" },
        },
    });
    let (router, _handle) = router::spawn(Config::parse(&cfg.to_string()).unwrap())
        .await
        .unwrap();
    let ask = async |model: &str| {
        let res = client()
            .post(format!("http://{router}/v1/responses"))
            .body(
                json!({ "model": model, "stream": true, "input": [
                    { "role": "user", "content": "hi" },
                    { "type": "reasoning", "summary": [], "encrypted_content": "elsewhere" },
                ] })
                .to_string(),
            )
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let named = res.headers().get("x-mmate-model").cloned();
        res.text().await.unwrap();
        (status, named.map(|v| v.to_str().unwrap().to_string()))
    };
    // Rate limited, then refused for the reasoning another provider encrypted, then sent again without it.
    assert_eq!(ask("primary").await, (200, Some("second".into())));
    let sent: Vec<usize> = asked_plan
        .lock()
        .unwrap()
        .drain(..)
        .map(|s| s.body.unwrap()["input"].as_array().unwrap().len())
        .collect();
    assert_eq!((sent, limited_hits.load(Ordering::SeqCst)), (vec![2, 1], 1));
    // A 400 of the request's own is the answer.
    assert_eq!(ask("wrong").await.0, 400);
    assert_eq!(asked_plan.lock().unwrap().len(), 0);
    assert_eq!(refused_hits.load(Ordering::SeqCst), 1);
    assert_eq!(ask("one").await, (200, Some("second".into())));
    assert_eq!(nested_hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn an_error_whose_body_stalls_still_reaches_the_fallback() {
    init();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up = listener.local_addr().unwrap();
    // `/stalls` sends an error's status and never its body. Anything else answers as Anthropic does.
    let app = Router::new().fallback(|req: Request<Body>| async move {
        if req.uri().path().starts_with("/stalls") {
            let body =
                Body::from_stream(futures_util::stream::pending::<Result<Bytes, Infallible>>());
            let refuses = req.uri().path().starts_with("/stalls400");
            let status = if refuses { 400 } else { 500 };
            return Response::builder().status(status).body(body).unwrap();
        }
        let reply = json!({ "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
            "content": [{ "type": "text", "text": "ok" }], "stop_reason": "end_turn",
            "usage": { "input_tokens": 1, "output_tokens": 1 } });
        Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(reply.to_string()))
            .unwrap()
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let ask = json!([{ "role": "user", "content": "hi" }]);
    let fronts = [
        (
            "claude",
            "/v1/messages",
            json!({ "max_tokens": 9, "messages": ask }),
        ),
        ("chat", "/v1/chat/completions", json!({ "messages": ask })),
        ("codex", "/v1/responses", json!({ "input": ask })),
    ];
    let apis = ["messages", "chat", "responses", "gemini"];
    let mut providers = serde_json::Map::new();
    let mut models = serde_json::Map::new();
    providers.insert(
        "ok".into(),
        json!({ "api": "messages", "baseUrl": format!("http://{up}/ok"), "discover": false }),
    );
    models.insert("takes".into(), json!({ "provider": "ok", "id": "m" }));
    for api in apis {
        providers.insert(
            api.into(),
            json!({ "api": api, "baseUrl": format!("http://{up}/stalls"), "discover": false }),
        );
        // One model per front: a model that failed is then skipped, which would hide the next front's hang.
        for (front, ..) in &fronts {
            models.insert(
                format!("{front}-{api}"),
                json!({ "provider": api, "id": "m", "timeoutSeconds": 1, "fallback": ["takes"] }),
            );
        }
        models.insert(
            format!("bare-{api}"),
            json!({ "provider": api, "id": "m", "timeoutSeconds": 1 }),
        );
    }
    providers.insert(
        "refuses".into(),
        json!({ "api": "chat", "baseUrl": format!("http://{up}/stalls400"), "discover": false }),
    );
    models.insert(
        "refused".into(),
        json!({ "provider": "refuses", "id": "m", "timeoutSeconds": 1 }),
    );
    let cfg = Config::parse(
        &json!({ "listen": { "port": 0 }, "sources": { "codex": false, "opencode": false },
            "providers": providers, "models": models })
        .to_string(),
    )
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let cases = fronts.iter().flat_map(|(front, path, body)| {
        apis.map(|api| {
            let model = format!("{front}-{api}");
            let mut body = body.clone();
            body["model"] = json!(model);
            let sent = client
                .post(format!("http://{router}{path}"))
                .header("content-type", "application/json")
                .body(body.to_string());
            async move {
                let got = match sent.send().await {
                    Ok(res) => {
                        let status = res.status().as_u16();
                        res.text()
                            .await
                            .map_or("hung".into(), |_| status.to_string())
                    }
                    Err(_) => "hung".into(),
                };
                (model, got)
            }
        })
    });
    let got = futures_util::future::join_all(cases).await;
    let failed: Vec<_> = got.iter().filter(|(_, got)| got != "200").collect();
    assert!(failed.is_empty(), "no answer from the fallback: {failed:?}");
    // With no `fallback` the program gets the provider's own status, not a timeout's.
    for api in apis {
        let body = json!({ "model": format!("bare-{api}"), "max_tokens": 9, "messages": ask });
        let res = client
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 500, "{api}");
    }
    // A 400 that would be sent again, without an optional field or a PDF, stays a 400: there is no time left to.
    let pdf = json!({ "type": "file",
        "file": { "filename": "a.pdf", "file_data": "data:application/pdf;base64,JVBE" } });
    for (path, body) in [
        (
            "/v1/messages",
            json!({ "max_tokens": 9, "messages": ask,
                "tools": [{ "name": "t", "input_schema": { "type": "object" } }],
                "tool_choice": { "type": "auto", "disable_parallel_tool_use": true } }),
        ),
        (
            "/v1/chat/completions",
            json!({ "messages": [{ "role": "user", "content": [pdf] }] }),
        ),
    ] {
        let mut body = body;
        body["model"] = json!("refused");
        let res = client
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 400, "{path}");
    }
}
