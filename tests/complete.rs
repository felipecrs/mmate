//! Inline completion: `/__complete` asks the configured model what goes at the cursor and cleans the answer,
//! `/__vscode/plan` says which model suits which job, and `/__models` names each model's family.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

static CALLS: AtomicUsize = AtomicUsize::new(0);

/// A chat-completions upstream that answers the prompt the way a model would: a fenced, overlong reply.
async fn upstream(req: Request<Body>) -> Response<Body> {
    CALLS.fetch_add(1, Ordering::SeqCst);
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    if body["model"] == "picky-id" && body.get("temperature").is_some() {
        return Response::builder()
            .status(400)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "error": { "message": "`temperature` is deprecated for this model." } })
                    .to_string(),
            ))
            .unwrap();
    }
    let prompt = body["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let text = if prompt.contains("<window path") {
        // A next edit: the model rewrites the window, turning every `let` into `const`.
        let window = prompt
            .split("<window path")
            .nth(1)
            .unwrap()
            .split_once(">\n")
            .unwrap()
            .1
            .split("\n</window>")
            .next()
            .unwrap();
        format!(
            "<window>\n{}\n</window>",
            window.replace("<cursor/>", "").replace("let ", "const ")
        )
    } else if prompt.contains("<cursor/>") {
        "<completion>total + 1;\nreturn total;</completion>".to_string()
    } else {
        "?".to_string()
    };
    let reply = json!({ "id": "c", "model": "m", "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1 } });
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

async fn post(addr: std::net::SocketAddr, path: &str, body: Value) -> Value {
    let text = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{addr}{path}"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

#[tokio::test]
async fn a_completion_is_cleaned_cached_and_planned_for() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "{base}/v1" }} }}, "models": {{
              "big": {{ "provider": "p", "id": "vendor/claude-opus-4-8-20260101" }},
              "quick": {{ "provider": "p", "id": "claude-haiku-4-5-20251001" }},
              "picky": {{ "provider": "p", "id": "picky-id" }} }} }}"#
    ))
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let ask = json!({ "prefix": "let total = 1;\ntotal = ", "suffix": "\n", "language": "rust", "path": "a.rs" });

    // One line, no matter how much the model wrote; the small model is the one for completions.
    let first = post(addr, "/__complete", ask.clone()).await;
    assert_eq!(first["text"], "total + 1;", "{first}");
    assert_eq!(first["model"], "custom/quick", "{first}");
    assert_eq!(first["cached"], false);
    let calls = CALLS.load(Ordering::SeqCst);
    // The same place again is answered without the model.
    let second = post(addr, "/__complete", ask.clone()).await;
    assert_eq!(
        (second["text"].as_str(), second["cached"].as_bool()),
        (Some("total + 1;"), Some(true))
    );
    assert_eq!(CALLS.load(Ordering::SeqCst), calls);
    // A block, when the editor wants one.
    let mut block = ask.clone();
    block["multiline"] = json!(true);
    assert_eq!(
        post(addr, "/__complete", block).await["text"],
        "total + 1;\nreturn total;"
    );

    // A next edit: the lines the model changed, anywhere in the window, with the file's own line numbers.
    let edit = json!({ "path": "a.ts", "language": "typescript",
        "window": { "startLine": 4, "text": "const a = 1\nlet b = 2\nlet c = 3" },
        "cursor": { "line": 4, "character": 11 },
        "history": [{ "path": "a.ts", "line": 4, "before": "let a = 1", "after": "const a = 1" }] });
    let first = post(addr, "/__edit", edit.clone()).await;
    assert_eq!(
        first["edits"],
        json!([{ "startLine": 5, "endLine": 7, "lines": ["const b = 2", "const c = 3"] }]),
        "{first}"
    );
    assert_eq!(first["model"], "custom/quick");
    assert_eq!(first["cached"], false);
    assert_eq!(post(addr, "/__edit", edit).await["cached"], true);
    // Nothing to change: no edit.
    let done = json!({ "path": "a.ts", "window": { "startLine": 0, "text": "const a = 1" }, "cursor": { "line": 0 } });
    assert_eq!(post(addr, "/__edit", done).await["edits"], json!([]));

    // A model that refuses `temperature` is asked again without it, and remembered.
    let mut picky = ask.clone();
    picky["model"] = json!("picky");
    let first = post(addr, "/__complete", picky.clone()).await;
    assert_eq!(first["text"], "total + 1;", "{first}");
    let calls = CALLS.load(Ordering::SeqCst);
    picky["prefix"] = json!("let other = ");
    assert_eq!(post(addr, "/__complete", picky).await["text"], "total + 1;");
    assert_eq!(
        CALLS.load(Ordering::SeqCst),
        calls + 1,
        "the second request went out without the setting at once"
    );

    // The plan puts the large model on the Ask agent and the small one on the quick jobs.
    let plan: Value = serde_json::from_str(
        &reqwest::get(format!("http://{addr}/__vscode/plan"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(plan["roles"]["chat"], "custom/big", "{plan}");
    assert_eq!(plan["roles"]["explore"], "custom/quick");
    assert_eq!(plan["roles"]["completions"], "custom/quick");
    // The labels say the name, then the model, and the settings come computed.
    let big = plan["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["handle"] == "custom/big")
        .unwrap();
    assert_eq!(
        big["label"], "claude-opus-4-8-20260101 · custom/big",
        "{big}"
    );
    let ask = plan["settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["key"] == "github.copilot.chat.askAgent.model")
        .unwrap();
    assert_eq!(
        ask["value"], "claude-opus-4-8-20260101 · custom/big (mmate)",
        "{ask}"
    );
    assert_eq!(ask["detail"], "custom/big");
    let fams: Vec<&str> = plan["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["family"].as_str().unwrap())
        .collect();
    assert!(
        fams.contains(&"claude-opus-4.8") && fams.contains(&"claude-haiku-4.5"),
        "{fams:?}"
    );
}

#[tokio::test]
async fn a_completion_without_its_key_says_so_once() {
    let cfg = Config::parse(
        r#"{ "listen": { "port": 0 }, "auditLog": "", "sources": { "codex": false },
             "providers": { "p": { "api": "chat", "baseUrl": "http://127.0.0.1:1/v1", "auth": { "env": "MMATE_TEST_KEY_THAT_IS_NOT_SET" } } },
             "models": { "quick": { "provider": "p", "id": "claude-haiku-4-5-20251001" } } }"#,
    )
    .unwrap();
    let (addr, _h) = router::spawn(cfg).await.unwrap();
    let ask = json!({ "prefix": "let a = ", "suffix": "\n", "language": "rust", "path": "a.rs" });
    let reply = post(addr, "/__complete", ask).await;
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with("mmate: MMATE_TEST_KEY_THAT_IS_NOT_SET is not set"),
        "{message}"
    );
    assert!(!message.contains("mmate: mmate:"), "{message}");
}
