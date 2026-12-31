//! The Gemini API front that `agy` speaks to, on a provider of each API (ADR 0051).

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<(String, Value)>>>;

/// What the client's tool said, which an upstream gets only when the result reached it.
const RESULT: &str = "the file says 42";

fn sse(events: &[Value], end: &str) -> String {
    let data = events.iter().map(|e| format!("data: {e}\n\n"));
    data.collect::<String>() + end
}

/// Each API's reply: a call of `read_file` until the request holds its result, then text.
fn reply(path: &str, done: bool) -> String {
    let args = json!({ "Path": "a.txt" }).to_string();
    if path.starts_with("/anthropic") {
        let (block, delta, stop) = match done {
            true => (
                json!({ "type": "text", "text": "" }),
                json!({ "type": "text_delta", "text": "done" }),
                "end_turn",
            ),
            false => (
                json!({ "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {} }),
                json!({ "type": "input_json_delta", "partial_json": args }),
                "tool_use",
            ),
        };
        return sse(
            &[
                json!({ "type": "message_start", "message": { "id": "msg_1", "usage": { "input_tokens": 5 } } }),
                json!({ "type": "content_block_start", "index": 0, "content_block": block }),
                json!({ "type": "content_block_delta", "index": 0, "delta": delta }),
                json!({ "type": "content_block_stop", "index": 0 }),
                json!({ "type": "message_delta", "delta": { "stop_reason": stop }, "usage": { "output_tokens": 3 } }),
                json!({ "type": "message_stop" }),
            ],
            "",
        );
    }
    if path.starts_with("/chat") {
        let delta = match done {
            true => json!({ "content": "done" }),
            false => json!({ "tool_calls": [{ "index": 0, "id": "call_1", "type": "function",
                "function": { "name": "read_file", "arguments": args } }] }),
        };
        let finish = if done { "stop" } else { "tool_calls" };
        let chunk = |choice: Value| json!({ "id": "c", "object": "chat.completion.chunk", "choices": [choice] });
        return sse(
            &[
                chunk(json!({ "index": 0, "delta": delta })),
                chunk(json!({ "index": 0, "delta": {}, "finish_reason": finish })),
            ],
            "data: [DONE]\n\n",
        );
    }
    if path.starts_with("/resp") {
        let mut events =
            vec![json!({ "type": "response.created", "response": { "id": "resp_1" } })];
        if done {
            events.push(json!({ "type": "response.output_text.delta", "delta": "done" }));
        } else {
            events.push(json!({ "type": "response.output_item.added", "item": { "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read_file" } }));
            events.push(json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": args }));
        }
        let kind = if done { "message" } else { "function_call" };
        events.push(json!({ "type": "response.completed", "response": { "status": "completed", "output": [{ "type": kind }],
            "usage": { "input_tokens": 5, "output_tokens": 3 } } }));
        return sse(&events, "");
    }
    let part = match done {
        true => json!({ "text": "done" }),
        false => {
            json!({ "functionCall": { "name": "read_file", "args": { "Path": "a.txt" } }, "thoughtSignature": "c2ln" })
        }
    };
    sse(
        &[
            json!({ "responseId": "r1", "candidates": [{ "content": { "role": "model", "parts": [part] }, "finishReason": "STOP" }],
            "usageMetadata": { "promptTokenCount": 5, "candidatesTokenCount": 3 } }),
        ],
        "",
    )
}

async fn upstream(State(log): State<Log>, req: Request<Body>) -> Response<Body> {
    let path = req.uri().path().to_string();
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let done = body.to_string().contains(RESULT);
    log.lock().unwrap().push((path.clone(), body.clone()));
    if body.to_string().contains("OVERLOAD") {
        return Response::builder()
            .status(529)
            .header("retry-after", "7")
            .body(Body::from(
                json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } })
                    .to_string(),
            ))
            .unwrap();
    }
    // A Messages or chat request with no `stream` wants one whole reply.
    let whole =
        (path.starts_with("/anthropic") || path.starts_with("/chat")) && body["stream"] != true;
    let (kind, text) = match whole {
        true => {
            let reply = match path.starts_with("/chat") {
                true => json!({ "id": "c", "object": "chat.completion", "choices": [
                    { "index": 0, "message": { "role": "assistant", "content": "whole" }, "finish_reason": "stop" }] }),
                false => json!({ "id": "msg_2", "role": "assistant", "stop_reason": "end_turn",
                    "content": [{ "type": "text", "text": "whole" }], "usage": { "input_tokens": 1, "output_tokens": 1 } }),
            };
            ("application/json", reply.to_string())
        }
        false => ("text/event-stream", reply(&path, done)),
    };
    Response::builder()
        .header("content-type", kind)
        .body(Body::from(text))
        .unwrap()
}

/// The parts and the last chunk of a `streamGenerateContent` reply.
fn parts(sse: &str) -> (Vec<Value>, Value) {
    let chunks: Vec<Value> = sse
        .split("\r\n\r\n")
        .filter_map(|e| e.strip_prefix("data: "))
        .map(|d| serde_json::from_str(d).unwrap())
        .collect();
    let parts = chunks
        .iter()
        .flat_map(|c| c["candidates"][0]["content"]["parts"].as_array().cloned())
        .flatten()
        .collect();
    (parts, chunks.last().cloned().unwrap_or_default())
}

#[tokio::test]
async fn agy_runs_a_tool_on_a_model_of_every_api() {
    let log: Log = Default::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(upstream).with_state(log.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-agy-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {}, "sources": {{ "codex": false, "opencode": false }},
              "providers": {{
                "claude": {{ "api": "messages", "baseUrl": "{base}/anthropic", "discover": false }},
                "local": {{ "api": "chat", "baseUrl": "{base}/chat/v1", "discover": false }},
                "resp": {{ "api": "responses", "baseUrl": "{base}/resp/v1", "discover": false }},
                "google": {{ "api": "gemini", "baseUrl": "{base}/gemini/v1beta", "discover": false }} }},
              "models": {{
                "provider/claude/a b+": {{ "provider": "claude", "id": "claude-x" }},
                "c": {{ "provider": "local", "id": "vendor/c" }},
                "r": {{ "provider": "resp", "id": "gpt-x" }},
                "g": {{ "provider": "google", "id": "gemini-x" }} }},
              "harnesses": {{ "claude": {{ "anthropic": "{base}/native" }}, "agy": {{ "model": "c" }} }} }}"#,
        json!(audit.to_string_lossy())
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = |path: String, body: Value| {
        let sent = client
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .header("x-goog-api-key", "mmate")
            .body(body.to_string())
            .send();
        async move {
            let res = sent.await.unwrap();
            (res.status().as_u16(), res.text().await.unwrap())
        }
    };
    let stream = |model: &str| format!("/v1beta/models/{model}:streamGenerateContent?alt=sse");
    let go = json!({ "role": "user", "parts": [{ "text": "read a.txt" }] });
    let tools = json!([{ "functionDeclarations": [{ "name": "read_file", "description": "Reads", "parametersJsonSchema": {
        "type": "object", "properties": { "Path": { "type": "string" } } } }] }]);

    // As `agy` puts a name in the path: a space escaped, a slash and a plus as they are.
    for model in ["provider/claude/a%20b+", "c", "r", "g"] {
        let first = json!({ "contents": [go], "tools": tools,
            "generationConfig": { "thinkingConfig": { "includeThoughts": true, "thinkingBudget": -1 } } });
        let (status, sse) = ask(stream(model), first).await;
        assert_eq!(status, 200, "{model}: {sse}");
        let (said, last) = parts(&sse);
        let call = said
            .iter()
            .find(|p| p["functionCall"].is_object())
            .unwrap_or_else(|| panic!("{model} made no call: {sse}"));
        assert_eq!(call["functionCall"]["name"], "read_file", "{model}");
        assert_eq!(call["functionCall"]["args"]["Path"], "a.txt", "{model}");
        assert_eq!(last["candidates"][0]["finishReason"], "STOP", "{model}");
        assert!(
            last["usageMetadata"]["totalTokenCount"].is_u64(),
            "{model}: {sse}"
        );
        let asked = log.lock().unwrap().last().unwrap().1.to_string();
        assert!(
            asked.contains("read_file") && asked.contains("read a.txt"),
            "{model}: {asked}"
        );

        // What `agy` sends next: the reply's parts, then the result, in a turn it also calls `model`.
        let result = json!({ "functionResponse": { "id": call["functionCall"]["id"], "name": "read_file",
            "response": { "output": RESULT } } });
        let second = json!({ "tools": tools, "contents": [go,
            { "role": "model", "parts": said }, { "role": "model", "parts": [result] }] });
        let (status, sse) = ask(stream(model), second).await;
        assert_eq!(status, 200, "{model}: {sse}");
        let said = parts(&sse).0;
        assert!(said.iter().any(|p| p["text"] == "done"), "{model}: {sse}");
        let asked = log.lock().unwrap().last().unwrap().1.clone();
        // Gemini gets its own signature back, through the whole way there and back.
        if model == "g" {
            assert!(
                asked.to_string().contains("\"thoughtSignature\":\"c2ln\""),
                "{asked}"
            );
        }
    }

    // A Gemini model that `agy` asks for on its own is answered by `harnesses.agy.model`, and a whole reply too.
    let before = log.lock().unwrap().len();
    let (status, whole) = ask(
        "/v1beta/models/gemini-3.1-flash-lite:generateContent".into(),
        json!({ "contents": [go] }),
    )
    .await;
    assert_eq!(status, 200, "{whole}");
    assert_eq!(log.lock().unwrap()[before].0, "/chat/v1/chat/completions");
    let (status, whole) = ask(
        "/v1beta/models/provider%2Fclaude%2Fa%20b+:generateContent".into(),
        json!({ "contents": [go] }),
    )
    .await;
    assert_eq!(status, 200, "{whole}");
    let whole: Value = serde_json::from_str(&whole).unwrap();
    assert_eq!(
        whole["candidates"][0]["content"]["parts"][0]["text"],
        "whole"
    );

    // Errors are Google's, and nothing of the Gemini API is passed on to Anthropic.
    let before = log.lock().unwrap().len();
    for (path, code, name) in [
        (stream("nope"), 404, "NOT_FOUND"),
        ("/v1beta/models/c:countTokens".into(), 404, "NOT_FOUND"),
        ("/v1beta/cachedContents".into(), 404, "NOT_FOUND"),
    ] {
        let (status, body) = ask(path.clone(), json!({ "contents": [go] })).await;
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            (status, &body["error"]["status"]),
            (code, &json!(name)),
            "{path}"
        );
    }
    let refused = json!({ "contents": [go], "tools": [{ "googleSearch": {} }] });
    let (status, body) = ask(stream("c"), refused).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body.contains("INVALID_ARGUMENT") && body.contains("googleSearch"),
        "{body}"
    );
    let list = client
        .get(format!("http://{router}/v1beta/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(list.status().as_u16(), 404);
    assert_eq!(log.lock().unwrap().len(), before);

    // The audit log names the harness, the model it asked for and the one that answered.
    let lines = std::fs::read_to_string(&audit).unwrap();
    let lines: Vec<Value> = lines
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(
        lines.iter().any(|l| l["harness"] == "agy"
            && l["model"] == "gemini-3.1-flash-lite"
            && l["handle"] == "c"),
        "{lines:?}"
    );
    let _ = std::fs::remove_file(audit);
}

#[tokio::test]
async fn agys_own_names_limits_efforts_and_errors() {
    let log: Log = Default::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(upstream).with_state(log.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-agy-names-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {}, "sources": {{ "codex": false, "opencode": false }},
              "providers": {{
                "claude": {{ "api": "messages", "baseUrl": "{base}/anthropic", "discover": false }},
                "local": {{ "api": "chat", "baseUrl": "{base}/chat/v1", "discover": false }},
                "google": {{ "api": "gemini", "baseUrl": "{base}/gemini/v1beta", "discover": false }} }},
              "models": {{
                "o": {{ "provider": "claude", "id": "claude-opus-4-8", "maxOutput": 64000 }},
                "c": {{ "provider": "local", "id": "vendor/c" }},
                "gemini-own": {{ "provider": "google", "id": "gemini-y" }},
                "provider/google/gemini-3.1-flash-lite": {{ "provider": "google", "id": "gemini-3.1-flash-lite" }} }},
              "harnesses": {{ "agy": {{ "model": "c", "models": {{ "gemini-mapped": "o" }} }} }} }}"#,
        json!(audit.to_string_lossy())
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    // The reply, and the path and body the provider got.
    let ask = async |model: &str, text: &str, config: Value| {
        let res = client
            .post(format!(
                "http://{router}/v1beta/models/{model}:streamGenerateContent?alt=sse"
            ))
            .header("content-type", "application/json")
            .body(json!({ "contents": [{ "role": "user", "parts": [{ "text": text }] }], "generationConfig": config }).to_string())
            .send()
            .await
            .unwrap();
        let (status, headers) = (res.status().as_u16(), res.headers().clone());
        let body = res.text().await.unwrap();
        let (path, sent) = log.lock().unwrap().last().unwrap().clone();
        (status, headers, body, path, sent)
    };

    // A provider's model with the upstream id of one of `agy`'s own does not take it from `harnesses.agy.model`.
    let (status, .., path, _) = ask("gemini-3.1-flash-lite", "hi", json!({})).await;
    assert_eq!((status, path.as_str()), (200, "/chat/v1/chat/completions"));
    // One whose handle is that very name does.
    let (status, .., path, _) = ask("gemini-own", "hi", json!({})).await;
    assert_eq!(status, 200);
    assert!(path.starts_with("/gemini/"), "{path}");

    // `harnesses.agy.models`, on a Claude that thinks adaptively, asked for no more than its `maxOutput`.
    let asks = json!({ "maxOutputTokens": 65536,
        "thinkingConfig": { "includeThoughts": true, "thinkingLevel": "HIGH" } });
    let (status, _, body, path, sent) = ask("gemini-mapped", "hi", asks.clone()).await;
    assert_eq!(
        (status, path.as_str()),
        (200, "/anthropic/v1/messages"),
        "{body}"
    );
    assert_eq!(sent["thinking"]["type"], "adaptive", "{sent}");
    assert_eq!(sent["output_config"]["effort"], "high", "{sent}");
    assert_eq!(sent["max_tokens"], 64000, "{sent}");

    // With no `maxOutput` it is asked for less than `agy` asks, and an effort it cannot take is logged.
    let (status, .., sent) = ask("c", "hi", asks).await;
    assert_eq!(status, 200);
    assert_eq!(sent["max_tokens"], 32000, "{sent}");
    assert!(sent["reasoning_effort"].is_null(), "{sent}");

    // A PDF reaches a chat model as a file.
    let pdf = json!({ "contents": [{ "role": "user", "parts": [
        { "inlineData": { "mimeType": "application/pdf", "data": "JVBERi0=" } }, { "text": "sum it up" }] }] });
    let res = client
        .post(format!(
            "http://{router}/v1beta/models/c:streamGenerateContent?alt=sse"
        ))
        .header("content-type", "application/json")
        .body(pdf.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    res.text().await.unwrap();
    let sent = log.lock().unwrap().last().unwrap().1.to_string();
    assert!(
        sent.contains(r#""type":"file""#) && sent.contains("JVBERi0="),
        "{sent}"
    );

    // A provider's error comes back as Google's, where 529 is 503.
    let (status, headers, body, ..) = ask("c", "OVERLOAD", json!({})).await;
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (status, &body["error"]["status"]),
        (503, &json!("UNAVAILABLE")),
        "{body}"
    );
    assert!(body.to_string().contains("Overloaded"), "{body}");
    assert_eq!(headers["retry-after"], "7");

    let lines = std::fs::read_to_string(&audit).unwrap();
    assert!(
        lines.lines().any(|l| {
            let l: Value = serde_json::from_str(l).unwrap();
            l["handle"] == "c" && l["dropped"] == json!(["reasoning_effort"])
        }),
        "{lines}"
    );
    let _ = std::fs::remove_file(audit);
}
