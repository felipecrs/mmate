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
    let app = Router::new().fallback(move |_: Request<Body>| {
        let asked = asked.clone();
        async move {
            asked.lock().unwrap().push(name);
            let reply = Response::builder().header("content-type", "application/json");
            if name == "anthropic" && now() < reset {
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
    // The limit resets in 11 s: longer than the 10 s the router holds one that our clock says is past.
    let reset = now() + 11;
    let anthropic = fake("anthropic", asked.clone(), reset).await;
    let mine = fake("mine", asked.clone(), reset).await;
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
              "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://{mine}" }} }},
              "models": {{ "other": {{ "provider": "p", "id": "vendor/other" }} }},
              "harnesses": {{ "claude": {{ "anthropic": "http://{anthropic}", "onUsageLimit": "other" }} }} }}"#
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = async |thread: &str| {
        let res = client
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .body(
                json!({ "model": "claude-haiku-5-5", "messages": [], "thread": { "type": thread } })
                    .to_string(),
            )
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let body: Value = serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
        (status, body)
    };

    // A thread lives at Anthropic: the other model is asked for nothing until Claude Code sends it all.
    let (status, body) = ask("continue").await;
    assert_eq!(status, 404);
    assert_eq!(body["error"]["details"]["error_code"], "thread_not_found");
    assert_eq!(ask("create").await.1["by"], "mine");
    assert_eq!(*asked.lock().unwrap(), ["anthropic", "mine"]);

    // What `mmate status` reads.
    let health = client
        .get(format!("http://{router}/__healthz"))
        .send()
        .await;
    let health: Value = serde_json::from_slice(&health.unwrap().bytes().await.unwrap()).unwrap();
    let told = |model| router::limit::limited_until(&health["claudeLimits"], model, now());
    assert_eq!(told(Some("claude-haiku-5-5")), Some(reset));
    assert_eq!(told(None), Some(reset));

    // A session on `native` asked for Claude alone, limit or not.
    mode::set(Some(Mode::Native), None, Some("s-native")).unwrap();
    let session = json!({ "session_id": "s-native" }).to_string();
    let res = client
        .post(format!("http://{router}/v1/messages"))
        .header("content-type", "application/json")
        .body(
            json!({ "model": "claude-haiku-5-5", "messages": [], "metadata": { "user_id": session } })
                .to_string(),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 429);
    assert_eq!(*asked.lock().unwrap(), ["anthropic", "mine", "anthropic"]);

    tokio::time::sleep(std::time::Duration::from_secs(
        (reset + 1).saturating_sub(now()),
    ))
    .await;
    assert_eq!(ask("create").await.1["by"], "anthropic");
}
