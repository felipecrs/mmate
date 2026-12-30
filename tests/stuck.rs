//! `harnesses.claude.stuck` through the router: a stand-in Anthropic and a stand-in model of the user's.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::mode::{self, Mode};
use mmate::router;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

/// The models asked for, in the order the upstreams got them.
type Asked = Arc<Mutex<Vec<String>>>;

/// Answers every request with a streamed reply `msg_<n>` that runs `make` as the tool call `t<n>`, but
/// an Opus request with the plan's weekly Opus limit.
async fn fake(asked: Asked) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(move |req: Request<Body>| {
        let asked = asked.clone();
        async move {
            let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            let model = body["model"].as_str().unwrap();
            let n = {
                let mut asked = asked.lock().unwrap();
                asked.push(model.to_string());
                asked.len()
            };
            if model.ends_with("down") {
                return Response::builder().status(503).body(Body::from("{}")).unwrap();
            }
            if model.contains("opus") {
                return Response::builder()
                    .status(429)
                    .header("anthropic-ratelimit-unified-status", "rejected")
                    .header("anthropic-ratelimit-unified-reset", "9999999999")
                    .header("anthropic-ratelimit-unified-representative-claim", "seven_day_opus")
                    .body(Body::from("{}"))
                    .unwrap();
            }
            // A provider answers a request that is not streamed in JSON, which the router reads.
            if model.starts_with("vendor/") && body["stream"] != true {
                return Response::builder()
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"type":"message","content":[]}"#))
                    .unwrap();
            }
            let events = [
                json!({ "type": "message_start", "message": { "id": format!("msg_{n}") } }),
                json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": format!("t{n}") } }),
                json!({ "type": "content_block_delta", "index": 0, "delta": { "partial_json": r#"{"command":"make"}"# } }),
                json!({ "type": "content_block_stop", "index": 0 }),
            ];
            let text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from(Bytes::from(text)))
                .unwrap()
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

fn failed(id: &str) -> Value {
    json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": id, "is_error": true, "content": "Exit code 2" }] })
}

#[tokio::test]
async fn a_failing_command_moves_the_next_request_to_the_stronger_model() {
    let state = std::env::temp_dir().join(format!("mmate-stuck-test-{}", std::process::id()));
    // A process id comes back, and with it the `mode` of an earlier run that died before putting it back.
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state).unwrap();
    // SAFETY: the only test of this binary, so nothing reads the environment at the same time.
    unsafe {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::set_var("MMATE_STATE", &state);
    }
    let asked = Asked::default();
    let upstream = fake(asked.clone()).await;
    let audit = state
        .join("audit.jsonl")
        .to_string_lossy()
        .replace('\\', "/");
    let start = async |model: &str, rest: &str| {
        let cfg = Config::parse(&format!(
            r#"{{ "listen": {{ "port": 0 }}, "auditLog": "{audit}", "sources": {{ "codex": false }},
                  "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://{upstream}" }} }},
                  "models": {{ "big": {{ "provider": "p", "id": "vendor/big" }},
                               "down": {{ "provider": "p", "id": "vendor/down", "fallback": ["big"] }} }},
                  "harnesses": {{ "claude": {{ "anthropic": "http://{upstream}",
                                              "stuck": {{ "model": "{model}", "after": 1, "turns": 2 }} {rest} }} }} }}"#
        ))
        .unwrap();
        router::spawn(cfg).await.unwrap()
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask_as = async |session: &str, router: SocketAddr, thread: Value, messages: Vec<Value>| {
        let res = client
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", session)
            .body(json!({ "model": "claude-haiku-5-5", "tools": [{ "name": "Bash" }], "thread": thread, "messages": messages }).to_string())
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let moved = res.headers().get("x-mmate-model").cloned();
        let body = String::from_utf8(res.bytes().await.unwrap().to_vec()).unwrap();
        (status, moved, body)
    };
    let ask = async |router, thread, messages| ask_as("s", router, thread, messages).await;
    let create = json!({ "type": "create" });
    let history = vec![
        json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "make" } }] }),
        failed("t1"),
    ];

    // A Claude model: the thread is the first model's, so it is asked for again, then moved.
    let (claude, _a) = start("claude-sonnet-5-6", "").await;
    assert_eq!(ask(claude, create.clone(), vec![]).await.0, 200);
    let next = json!({ "type": "continue", "previous_message_id": "msg_1" });
    let (status, _, body) = ask(claude, next, vec![failed("t1")]).await;
    assert_eq!(status, 404);
    assert!(body.contains("thread_not_found"), "{body}");
    let (status, moved, _) = ask(claude, create.clone(), history.clone()).await;
    assert_eq!(
        (status, moved.unwrap()),
        (200, "claude-sonnet-5-6".parse().unwrap())
    );
    assert_eq!(
        *asked.lock().unwrap(),
        ["claude-haiku-5-5", "claude-sonnet-5-6"]
    );
    // A reply's audit line is written when the router lets go of its body, a moment after we have it.
    let told = || {
        let log = std::fs::read_to_string(&audit).unwrap_or_default();
        mmate::usage::stuck(&log, router::now_ms(), 60_000, Some("s"))
    };
    for _ in 0..100 {
        if told().is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(told(), Some(("claude-sonnet-5-6".to_string(), 1)));
    // The reply named the thread and the command, so the next result alone is enough to go on there.
    let next = json!({ "type": "continue", "previous_message_id": "msg_2" });
    assert_eq!(ask(claude, next, vec![failed("t2")]).await.0, 200);
    assert_eq!(asked.lock().unwrap().last().unwrap(), "claude-sonnet-5-6");

    // A model of the user's: the whole conversation goes to it, and the reply says so.
    let (mine, _b) = start("big", "").await;
    let (status, moved, _) = ask(mine, create.clone(), history.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(moved.unwrap(), "big");
    assert_eq!(asked.lock().unwrap().last().unwrap(), "vendor/big");

    // The stronger model is at its own usage limit: that limit is not the session model's.
    let (limited, _c) = start("claude-opus-5-6", r#", "onUsageLimit": "big""#).await;
    asked.lock().unwrap().clear();
    ask(limited, create.clone(), history.clone()).await;
    ask(limited, create, history.clone()).await;
    assert_eq!(
        *asked.lock().unwrap(),
        ["claude-opus-5-6", "vendor/big", "claude-haiku-5-5"]
    );

    // The stronger model is down: its `fallback` list is tried once, not once per turn owed.
    let (down, _d) = start("down", "").await;
    asked.lock().unwrap().clear();
    let history = vec![
        json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "make" } }] }),
        failed("t1"),
    ];
    let (status, moved, _) =
        ask_as("s-down", down, json!({ "type": "create" }), history.clone()).await;
    assert_eq!(*asked.lock().unwrap(), ["vendor/down", "vendor/big"]);
    assert_eq!((status, moved.unwrap()), (200, "big".parse().unwrap()));
    // One request went to the stronger model, however many models it took to answer it.
    let told_down = || {
        let log = std::fs::read_to_string(&audit).unwrap_or_default();
        mmate::usage::stuck(&log, router::now_ms(), 60_000, Some("s-down"))
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(told_down(), Some(("down".to_string(), 1)));

    // A session `models` already sends to the stronger model has nowhere to move.
    let (already, _e) = start("big", r#", "models": { "haiku": "big" }"#).await;
    asked.lock().unwrap().clear();
    let (status, moved, _) = ask_as(
        "s-already",
        already,
        json!({ "type": "create" }),
        history.clone(),
    )
    .await;
    assert_eq!((status, moved), (200, None));
    assert_eq!(*asked.lock().unwrap(), ["vendor/big"]);

    // In a profile session your model answers Claude's names, but the Claude model your `stuck` rule names still
    // goes to Claude, even when it is also the upstream id of a model of yours. The saved mode is not asked.
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
              "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://{upstream}" }} }},
              "models": {{ "big": {{ "provider": "p", "id": "vendor/big" }},
                           "paid": {{ "provider": "p", "id": "claude-sonnet-5-6" }} }},
              "profiles": {{ "u": {{ "model": "big" }} }},
              "harnesses": {{ "claude": {{ "anthropic": "http://{upstream}",
                                          "stuck": {{ "model": "claude-sonnet-5-6", "after": 1, "turns": 1 }} }} }} }}"#
    ))
    .unwrap();
    let (profiled, _f) = router::spawn(cfg).await.unwrap();
    mode::set(Some(Mode::Native), None, None).unwrap();
    asked.lock().unwrap().clear();
    let tools = json!([{ "name": "Bash" }]);
    for messages in [vec![], history.clone(), history.clone()] {
        client
            .post(format!("http://{profiled}/v1/messages"))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", "s-profile")
            .header("x-mmate-profile", "u")
            .body(
                json!({ "model": "claude-haiku-5-5", "tools": tools, "messages": messages })
                    .to_string(),
            )
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }
    assert_eq!(
        *asked.lock().unwrap(),
        ["vendor/big", "claude-sonnet-5-6", "vendor/big"]
    );
    mode::set(None, None, None).unwrap();

    // Asking for a Claude model that `models` sends elsewhere would not reach it.
    let refused = Config::parse(
        r#"{ "providers": { "p": { "api": "messages", "baseUrl": "http://127.0.0.1:1" } },
             "models": { "big": { "provider": "p", "id": "vendor/big" } },
             "harnesses": { "claude": { "models": { "sonnet": "big" }, "stuck": { "model": "claude-sonnet-5-6" } } } }"#,
    );
    assert!(
        refused
            .unwrap_err()
            .contains("harnesses.claude.stuck.model")
    );

    // A session on `native` asked for its own model alone, stuck or not.
    mode::set(Some(Mode::Native), None, Some("s-native")).unwrap();
    asked.lock().unwrap().clear();
    let who = json!({ "session_id": "s-native" }).to_string();
    client
        .post(format!("http://{claude}/v1/messages"))
        .header("x-claude-code-session-id", "s-native")
        .body(json!({ "model": "claude-haiku-5-5", "tools": [{ "name": "Bash" }], "metadata": { "user_id": who },
            "messages": [{ "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "make" } }] }, failed("t1")] }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(*asked.lock().unwrap(), ["claude-haiku-5-5"]);
}
