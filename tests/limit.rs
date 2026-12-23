//! `harnesses.claude.onUsageLimit` through the router: a stand-in Anthropic that rejects with the plan's
//! limit, and a stand-in model of the user's.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::mode::{self, Mode};
use mmate::router;
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Which upstream answered, in the order asked.
type Asked = Arc<Mutex<Vec<&'static str>>>;

async fn fake(name: &'static str, asked: Asked, reset: u64) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new().fallback(move |request: Request<Body>| {
        let asked = asked.clone();
        async move {
            asked.lock().unwrap().push(name);
            let reply = Response::builder().header("content-type", "application/json");
            // An API key is another account, with no plan limit.
            let limited = !request.headers().contains_key("x-api-key") && now() < reset;
            if name == "anthropic" && limited {
                return reply
                    .status(429)
                    .header("anthropic-ratelimit-unified-status", "rejected")
                    .header("anthropic-ratelimit-unified-reset", reset)
                    .header(
                        "anthropic-ratelimit-unified-representative-claim",
                        "five_hour",
                    )
                    .body(Body::from(Bytes::from_static(b"{}")))
                    .unwrap();
            }
            reply
                .body(Body::from(json!({ "by": name }).to_string()))
                .unwrap()
        }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

#[tokio::test]
async fn a_limit_moves_claude_requests_to_the_users_model_until_the_reset() {
    // SAFETY: the only test of this binary, so nothing reads the environment at the same time.
    unsafe {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::set_var("MMATE_STATE", std::env::temp_dir().join("mmate-limit-test"));
    }
    let asked = Asked::default();
    // The router holds a limit for at least 10 s: the reset is far enough past that for the exact
    // time to be Anthropic's.
    let reset = now() + 14;
    let anthropic = fake("anthropic", asked.clone(), reset).await;
    let mine = fake("mine", asked.clone(), reset).await;
    // A model of yours under a name that reads like a Claude model's: the moved request must not be
    // taken for one of Claude's, which would move it again.
    let audit = std::env::temp_dir().join(format!("mmate-limit-{}.jsonl", std::process::id()));
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {audit}, "sources": {{ "codex": false }},
              "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://{mine}" }} }},
              "models": {{ "claude-opus-api": {{ "provider": "p", "id": "vendor/other" }} }},
              "harnesses": {{ "claude": {{ "anthropic": "http://{anthropic}", "onUsageLimit": "claude-opus-api" }} }} }}"#,
        audit = json!(audit),
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = async |session: &str, thread: &str, key: Option<&str>| {
        let user = json!({ "session_id": session }).to_string();
        let body = json!({ "model": "claude-haiku-5-5", "messages": [],
            "thread": { "type": thread }, "metadata": { "user_id": user } });
        let mut request = client
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", session)
            .body(body.to_string());
        if let Some(key) = key {
            request = request.header("x-api-key", key);
        }
        let res = request.send().await.unwrap();
        let status = res.status().as_u16();
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        (status, body)
    };

    // A thread lives at Anthropic: the other model is asked for nothing until Claude Code sends it all.
    let (status, body) = ask("s1", "continue", None).await;
    assert_eq!(status, 404);
    assert_eq!(body["error"]["details"]["error_code"], "thread_not_found");
    assert_eq!(ask("s1", "create", None).await.1["by"], "mine");
    assert_eq!(*asked.lock().unwrap(), ["anthropic", "mine"]);

    // Another account's session is not moved: Claude is still asked, and answers.
    assert_eq!(ask("s2", "create", Some("k")).await.1["by"], "anthropic");

    // What `mmate status` reads.
    let told = async |session: &str| {
        let url = format!("http://{router}/__limit?session={session}&model=claude-haiku-5-5");
        let res = client.get(url).send().await.unwrap();
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        body["until"].as_u64()
    };
    assert_eq!(told("s1").await, Some(reset));
    assert_eq!(told("s2").await, None);

    // The refusal that moved the session is in the log, and is no failure.
    let failed = |session| {
        let log = std::fs::read_to_string(&audit).unwrap();
        let rows = mmate::usage::rows(&log, router::now_ms(), 60_000, Some(session));
        assert!(!rows.is_empty(), "{log}");
        rows.iter()
            .filter_map(|r| r["failed"].as_u64())
            .sum::<u64>()
    };
    assert_eq!(failed("s1"), 0);

    // A session on `native` asked for Claude alone, limit or not: its refusal is a failure.
    mode::set(Some(Mode::Native), None, Some("s-native")).unwrap();
    assert_eq!(ask("s-native", "create", None).await.0, 429);
    assert_eq!(failed("s-native"), 1);

    tokio::time::sleep(std::time::Duration::from_secs(
        (reset + 1).saturating_sub(now()),
    ))
    .await;
    assert_eq!(ask("s1", "create", None).await.1["by"], "anthropic");
    let _ = std::fs::remove_file(audit);
}
