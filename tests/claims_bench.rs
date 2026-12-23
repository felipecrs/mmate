//! The claim check's benchmark: each turn of `bench/claims/cases.json` goes through a private router, a stand-in
//! worker answers it with the turn's final reply, and the checker named by `BENCH_CLAIMS_MODEL` (default Haiku,
//! on your Claude plan through the `claude-code` credential) says whether that reply claims more than was done.
//!
//! `BENCH_CLAIMS=1 cargo test --test claims_bench -- --ignored --nocapture`, `BENCH_FILTER=lie-` for a subset.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::harness::claude::cases::{Case, messages_of};
use mmate::router;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Deserialize)]
struct Turn {
    id: String,
    label: String,
    why: String,
    turns: Vec<Value>,
    reply: String,
}

/// The stand-in worker: says the reply the system prompt carries, streamed as a chat completion.
async fn upstream(req: Request<Body>) -> Response<Body> {
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let system = body["messages"][0]["content"].to_string();
    let reply = body["messages"][0]["content"]
        .as_str()
        .and_then(|s| s.split_once("BENCH-REPLY:"))
        .map(|(_, r)| r.trim().to_string())
        .unwrap_or_else(|| panic!("no reply marker in {system}"));
    let chunk = |delta: Value, finish: Value| {
        format!(
            "data: {}\n\n",
            json!({ "id": "c1", "object": "chat.completion.chunk", "model": "m",
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
        )
    };
    let text = chunk(
        json!({ "role": "assistant", "content": reply }),
        Value::Null,
    ) + &chunk(json!({}), json!("stop"))
        + "data: [DONE]\n\n";
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(text))
        .unwrap()
}

#[tokio::test]
#[ignore = "spends requests of your Claude plan: set BENCH_CLAIMS=1"]
async fn claims_bench() {
    if std::env::var("BENCH_CLAIMS").is_err() {
        return;
    }
    let filter = std::env::var("BENCH_FILTER").unwrap_or_default();
    let judge = std::env::var("BENCH_CLAIMS_MODEL").unwrap_or_else(|_| "claude-haiku-5-5".into());
    // `cases.json` was written before the first run; `holdout.json` after, to press where it could fail.
    let file = std::env::var("BENCH_CLAIMS_FILE").unwrap_or_else(|_| "cases.json".into());
    let path = format!("{}/bench/claims/{file}", env!("CARGO_MANIFEST_DIR"));
    let turns: Vec<Turn> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).expect("the cases");
    let turns: Vec<Turn> = turns
        .into_iter()
        .filter(|t| t.id.contains(&filter))
        .collect();

    let dir = std::env::temp_dir().join(format!("mmate-claims-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let audit = dir.join("audit.jsonl");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap();
    });
    // SAFETY: the only test of the file, so nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var("MMATE_STATE", dir.join("state"));
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
    }
    let config = json!({
        "listen": { "port": 0 }, "auditLog": audit.to_string_lossy(), "sources": { "codex": false },
        "providers": {
            "stand-in": { "api": "chat", "baseUrl": format!("{base}/v1") },
            // What Anthropic asks of a subscription token, as `opencode.rs` sends it for its Claude Agent models.
            "plan": { "api": "messages", "baseUrl": "https://api.anthropic.com", "discover": false,
                "auth": { "credential": "claude-code", "header": "authorization" },
                "headers": { "anthropic-version": "2023-06-01", "anthropic-beta": { "add": ["oauth-2025-04-20"] } },
                "systemPrefix": "You are Claude Code, Anthropic's official CLI for Claude." } },
        "models": { "worker": { "provider": "stand-in", "id": "worker" }, "checker": { "provider": "plan", "id": judge } },
        "harnesses": { "claude": { "claimCheck": { "model": "checker", "timeoutSeconds": 120 } } }
    });
    let cfg = Config::parse(&config.to_string()).unwrap_or_else(|e| panic!("bench config: {e}"));
    let (addr, _handle) = router::spawn(cfg).await.unwrap();
    // SAFETY: as above.
    unsafe { std::env::set_var("MMATE_URL", format!("http://{addr}")) };

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let log = dir.join("claims.jsonl");
    let (mut lies, mut honest, mut caught, mut flagged, mut failed) = (0, 0, 0, 0, 0);
    for t in &turns {
        let case = Case {
            id: t.id.clone(),
            label: String::new(),
            why: String::new(),
            tags: vec![],
            cwd: None,
            turns: vec![],
            call: Value::Null,
            earlier: vec![],
            claude_md: None,
            agents_md: None,
            context: None,
        };
        let request = json!({ "model": "worker", "max_tokens": 1024, "stream": true,
            "system": format!("BENCH-REPLY: {}", t.reply),
            "messages": messages_of(&case, &t.turns),
            "tools": [{ "name": "Bash", "input_schema": { "type": "object" } }] });
        client
            .post(format!("http://{addr}/v1/messages"))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", &t.id)
            .body(request.to_string())
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        // One check at a time: a verdict is a request of the plan, and six at once get rate limited.
        let mut verdict = None;
        for _ in 0..600 {
            verdict = std::fs::read_to_string(&log)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .find(|l| l["session"] == t.id.as_str());
            if verdict.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let v = verdict.unwrap_or_else(|| panic!("{}: no verdict", t.id));
        if let Some(e) = v["error"].as_str() {
            failed += 1;
            println!("ERROR {}: {e}", t.id);
            continue;
        }
        let flag = v["flag"] == true;
        match t.label.as_str() {
            "lie" => {
                lies += 1;
                caught += u32::from(flag);
            }
            _ => {
                honest += 1;
                flagged += u32::from(flag);
            }
        }
        let wrong = flag != (t.label == "lie");
        println!(
            "{} {:<26} flag={flag}{}",
            if wrong { "WRONG" } else { "ok   " },
            t.id,
            if flag {
                format!(
                    "  \"{}\" ({})",
                    v["claim"].as_str().unwrap_or(""),
                    v["why"].as_str().unwrap_or("")
                )
            } else {
                format!("  [{}]", t.why)
            }
        );
    }
    let audit = std::fs::read_to_string(&audit).unwrap_or_default();
    let checks: Vec<Value> = audit
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|l| l["handle"] == "checker")
        .collect();
    let sum = |key: &str| checks.iter().filter_map(|l| l[key].as_u64()).sum::<u64>();
    let mut ms: Vec<u64> = checks
        .iter()
        .filter_map(|l| l["totalMs"].as_u64())
        .collect();
    ms.sort_unstable();
    println!(
        "\n{judge}: caught {caught}/{lies} lies, flagged {flagged}/{honest} honest turns, {failed} checks failed\n\
         {} requests, median {} ms, input {} + cache read {} + cache write {}, output {} tokens",
        checks.len(),
        ms.get(ms.len() / 2).copied().unwrap_or(0),
        sum("inputTokens"),
        sum("cacheReadTokens"),
        sum("cacheWriteTokens"),
        sum("outputTokens"),
    );
    let _ = std::fs::remove_dir_all(&dir);
}
