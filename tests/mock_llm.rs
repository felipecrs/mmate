//! The router against an independent mock of the OpenAI, Anthropic and Responses APIs:
//! [VidaiMock](https://github.com/vidaiUK/VidaiMock), embedded in the test process (no Docker, no ports
//! to juggle). Its stream shapes are not ours, so this checks the translators against more than our own
//! idea of the wire format, and its request record shows what modmate really sent.

use modmate::config::Config;
use modmate::router;
use serde_json::{Value, json};
use vidaimock::MockServer;

async fn mock() -> MockServer {
    MockServer::builder()
        .bind("127.0.0.1:0")
        .record_requests(true)
        .start()
        .await
        .expect("vidaimock")
}

async fn ask(router: std::net::SocketAddr, body: Value) -> String {
    reqwest::Client::new()
        .post(format!("http://{router}/v1/messages"))
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .header("x-claude-code-session-id", "sess-1")
        .body(body.to_string())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

fn hi(model: &str, stream: bool) -> Value {
    json!({ "model": model, "max_tokens": 50, "stream": stream, "messages": [{ "role": "user", "content": "hi" }] })
}

fn config(base: &str) -> Config {
    Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "",
            "providers": {{
              "resp": {{ "format": "responses", "baseUrl": "{base}/v1", "sessionHeaders": ["session-id"], "sessionBody": "prompt_cache_key" }},
              "chat": {{ "format": "openai", "baseUrl": "{base}/v1" }},
              "ant": {{ "format": "anthropic", "baseUrl": "{base}", "headers": {{ "anthropic-version": "2023-06-01" }} }} }},
            "models": {{
              "r": {{ "provider": "resp", "id": "gpt-4o" }},
              "c": {{ "provider": "chat", "id": "gpt-4o" }},
              "a": {{ "provider": "ant", "id": "claude-sonnet-4-5" }} }} }}"#
    ))
    .unwrap()
}

#[tokio::test]
async fn every_format_answers_through_the_router() {
    let server = mock().await;
    let (router, _h) = router::spawn(config(&server.base_url())).await.unwrap();
    for model in ["r", "c", "a"] {
        let sse = ask(router, hi(model, true)).await;
        assert!(
            sse.contains("event: message_start")
                && sse.contains("message_stop")
                && sse.contains("text_delta"),
            "{model} stream: {sse}"
        );
        let v: Value = serde_json::from_str(&ask(router, hi(model, false)).await)
            .unwrap_or_else(|e| panic!("{model}: {e}"));
        assert_eq!(v["type"], "message", "{model}: {v}");
        assert!(
            v["content"][0]["text"]
                .as_str()
                .is_some_and(|t| !t.is_empty()),
            "{model}: {v}"
        );
    }
    // What was sent: the paths of each API, and the session on the Responses one.
    let seen = server.requests();
    let paths: Vec<&str> = seen.iter().map(|r| r.path.as_str()).collect();
    for p in ["/v1/responses", "/v1/chat/completions", "/v1/messages"] {
        assert!(paths.contains(&p), "{p} not among {paths:?}");
    }
    let responses = seen.iter().find(|r| r.path == "/v1/responses").unwrap();
    assert_eq!(responses.json["prompt_cache_key"], "sess-1");
    assert_eq!(responses.json["stream"], true);
}

#[tokio::test]
async fn a_tool_loop_ends_when_the_result_is_in() {
    let server = mock().await;
    let (router, _h) = router::spawn(config(&server.base_url())).await.unwrap();
    let tool = json!({ "name": "weather", "description": "Weather", "input_schema": { "type": "object", "properties": { "city": { "type": "string" } } } });
    for model in ["r", "c", "a"] {
        let first = json!({ "model": model, "max_tokens": 200, "tools": [tool], "messages": [{ "role": "user", "content": "weather in Paris?" }] });
        let v: Value = serde_json::from_str(&ask(router, first).await).unwrap();
        let Some(call) = v["content"]
            .as_array()
            .and_then(|c| c.iter().find(|b| b["type"] == "tool_use"))
        else {
            // The mock answers in text when it decides not to call a tool: nothing to loop on.
            continue;
        };
        assert_eq!(v["stop_reason"], "tool_use", "{model}: {v}");
        let second = json!({ "model": model, "max_tokens": 200, "tools": [tool], "messages": [
            { "role": "user", "content": "weather in Paris?" },
            { "role": "assistant", "content": v["content"] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": call["id"], "content": "18C" }] } ] });
        let v: Value = serde_json::from_str(&ask(router, second).await).unwrap();
        assert_eq!(
            v["stop_reason"], "end_turn",
            "{model} kept calling the tool: {v}"
        );
    }
}
