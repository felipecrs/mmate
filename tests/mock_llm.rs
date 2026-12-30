//! The router against an independent mock of the OpenAI, Anthropic and Responses APIs:
//! [VidaiMock](https://github.com/vidaiUK/VidaiMock), embedded in the test process (no Docker, no ports
//! to juggle). Its stream shapes are not ours, so this checks the translators against more than our own
//! idea of the wire format, and its request record shows what mmate really sent.

use mmate::config::Config;
use mmate::router;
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
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{
              "resp": {{ "api": "responses", "baseUrl": "{base}/v1", "sessionHeaders": ["session-id"], "sessionBody": "prompt_cache_key" }},
              "chat": {{ "api": "chat", "baseUrl": "{base}/v1" }},
              "ant": {{ "api": "messages", "baseUrl": "{base}", "headers": {{ "anthropic-version": "2023-06-01" }} }} }}, "models": {{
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

async fn codex(router: std::net::SocketAddr, body: Value) -> (u16, String) {
    let res = reqwest::Client::new()
        .post(format!("http://{router}/v1/responses"))
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    (res.status().as_u16(), res.text().await.unwrap())
}

fn asks(model: &str, stream: bool) -> Value {
    json!({ "model": model, "stream": stream, "instructions": "be brief", "reasoning": { "effort": "low" },
        "input": [{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }] })
}

/// What Codex and the ChatGPT app do: speak Responses to mmate, whatever the model behind speaks.
#[tokio::test]
async fn a_responses_client_reaches_every_kind_of_model() {
    let server = mock().await;
    let (router, _h) = router::spawn(config(&server.base_url())).await.unwrap();
    for model in ["r", "c", "a"] {
        let (status, sse) = codex(router, asks(model, true)).await;
        assert_eq!(status, 200, "{model}: {sse}");
        for needle in [
            "event: response.created",
            "response.output_text.delta",
            "event: response.completed",
        ] {
            assert!(sse.contains(needle), "{model} stream lacks {needle}: {sse}");
        }
        let (status, body) = codex(router, asks(model, false)).await;
        assert_eq!(status, 200, "{model}: {body}");
        let v: Value =
            serde_json::from_str(&body).unwrap_or_else(|e| panic!("{model}: {e}: {body}"));
        assert_eq!(v["status"], "completed", "{model}: {v}");
        assert!(
            v["output"].as_array().is_some_and(|o| !o.is_empty()),
            "{model}: {v}"
        );
    }
    // The Responses provider got the client's request as it was (only the model is the provider's).
    let seen = server.requests();
    let direct = seen
        .iter()
        .find(|r| r.path == "/v1/responses" && r.json["instructions"] == "be brief")
        .unwrap();
    assert_eq!(direct.json["model"], "gpt-4o");
    // The others were rebuilt in their own API.
    assert!(seen.iter().any(
        |r| r.path == "/v1/chat/completions" && r.json["messages"][0]["content"] == "be brief"
    ));
    assert!(
        seen.iter()
            .any(|r| r.path == "/v1/messages" && r.json["system"][0]["text"] == "be brief")
    );
    // An unknown model is the client's mistake, said in OpenAI's error shape.
    let (status, body) = codex(router, asks("nope", false)).await;
    assert_eq!(status, 404);
    assert!(body.contains("\"error\""));
}

/// Codex picks its own model (`harnesses.codex.models` maps it), and some versions name the conversation
/// only in the request body: a provider that routes by session still gets it.
#[tokio::test]
async fn a_codex_model_stands_for_yours_and_its_conversation_reaches_the_provider() {
    let server = mock().await;
    let text = format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{
              "resp": {{ "api": "responses", "baseUrl": "{}/v1", "sessionHeaders": ["x-opencode-session"] }} }},
              "models": {{ "r": {{ "provider": "resp", "id": "gpt-4o" }} }},
              "harnesses": {{ "codex": {{ "models": {{ "gpt-5.5": "r" }} }} }} }}"#,
        server.base_url()
    );
    let (router, _h) = router::spawn(Config::parse(&text).unwrap()).await.unwrap();
    let mut body = asks("gpt-5.5", false);
    body["prompt_cache_key"] = json!("conv-9");
    let (status, answer) = codex(router, body).await;
    assert_eq!(status, 200, "{answer}");
    let seen = server.requests();
    let sent = seen.iter().find(|r| r.path == "/v1/responses").unwrap();
    assert_eq!(sent.json["model"], "gpt-4o");
    assert_eq!(sent.header("x-opencode-session"), Some("conv-9"));
}

/// Native mode sends the model Codex asked for to Codex's own login (`codex/<model>`), not to the model
/// `harnesses.codex.models` maps it to; with no such login it says so instead of using yours.
#[tokio::test]
async fn a_native_codex_session_goes_to_the_codex_login_and_not_to_your_models() {
    use mmate::mode::{Mode, set};
    let server = mock().await;
    let text = format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{
              "resp": {{ "api": "responses", "baseUrl": "{0}/v1" }},
              "codex": {{ "api": "responses", "baseUrl": "{0}/v1" }} }},
              "models": {{ "r": {{ "provider": "resp", "id": "mine" }},
                           "codex/gpt-5.5": {{ "provider": "codex", "id": "gpt-5.5" }} }},
              "harnesses": {{ "codex": {{ "models": {{ "gpt-5.5": "r" }} }} }} }}"#,
        server.base_url()
    );
    let (router, _h) = router::spawn(Config::parse(&text).unwrap()).await.unwrap();
    let mut body = asks("gpt-5.5", false);
    body["prompt_cache_key"] = json!("conv-native");
    set(Some(Mode::Native), None, Some("conv-native")).unwrap();
    let (status, answer) = codex(router, body.clone()).await;
    set(None, None, Some("conv-native")).unwrap();
    assert_eq!(status, 200, "{answer}");
    let seen = server.requests();
    let sent = seen.iter().find(|r| r.path == "/v1/responses").unwrap();
    assert_eq!(
        sent.json["model"], "gpt-5.5",
        "Codex's own model, not the mapped one"
    );
    assert_eq!(seen.len(), 1);

    // The same session on `on` goes to the model it is mapped to.
    let (status, _) = codex(router, body).await;
    assert_eq!(status, 200);
    assert!(
        server
            .requests()
            .iter()
            .any(|r| r.path == "/v1/responses" && r.json["model"] == "mine")
    );
}

#[tokio::test]
async fn a_native_codex_session_without_a_codex_login_is_refused() {
    use mmate::mode::{Mode, set};
    let server = mock().await;
    let text = format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{
              "resp": {{ "api": "responses", "baseUrl": "{}/v1" }} }},
              "models": {{ "r": {{ "provider": "resp", "id": "mine" }} }},
              "harnesses": {{ "codex": {{ "models": {{ "gpt-5.5": "r" }} }} }} }}"#,
        server.base_url()
    );
    let (router, _h) = router::spawn(Config::parse(&text).unwrap()).await.unwrap();
    let mut body = asks("gpt-5.5", false);
    body["prompt_cache_key"] = json!("conv-nologin");
    set(Some(Mode::Native), None, Some("conv-nologin")).unwrap();
    let (status, answer) = codex(router, body).await;
    set(None, None, Some("conv-nologin")).unwrap();
    assert_eq!(status, 404);
    assert!(answer.contains("native mode"), "{answer}");
    assert!(server.requests().is_empty());
}

fn user_block(model: &str, blocks: Value) -> Value {
    json!({ "model": model, "max_tokens": 50, "messages": [{ "role": "user", "content": blocks }] })
}

/// What a translated request cannot carry is refused or left out, never silently: a block with no
/// translation is a 400 that names it, and tool-result images reach the model in a message after it.
#[tokio::test]
async fn a_request_that_cannot_be_translated_is_refused_and_a_tool_result_image_is_carried() {
    let server = mock().await;
    let (router, _h) = router::spawn(config(&server.base_url())).await.unwrap();
    for model in ["c", "r"] {
        let doc = user_block(
            model,
            json!([{ "type": "document", "source": { "type": "text", "media_type": "text/plain", "data": "x" } }]),
        );
        let v: Value = serde_json::from_str(&ask(router, doc).await).unwrap();
        assert_eq!(v["type"], "error", "{model}: {v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("\"document\" block"),
            "{model}: {v}"
        );
    }
    assert!(
        server.requests().is_empty(),
        "a refused request goes nowhere"
    );

    let call = |model: &str| {
        json!({ "model": model, "max_tokens": 50, "messages": [
            { "role": "user", "content": "look" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "shot", "input": {} }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": [
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AAAA" } }] }] }] })
    };
    for model in ["c", "r"] {
        ask(router, call(model)).await;
    }
    let seen = server.requests();
    let chat = seen
        .iter()
        .find(|r| r.path == "/v1/chat/completions")
        .unwrap();
    let messages = chat.json["messages"].as_array().unwrap();
    let tool = messages.iter().position(|m| m["role"] == "tool").unwrap();
    assert_eq!(messages[tool + 1]["role"], "user");
    assert_eq!(messages[tool + 1]["content"][1]["type"], "image_url");
    let responses = seen.iter().find(|r| r.path == "/v1/responses").unwrap();
    let input = responses.json["input"].as_array().unwrap();
    let out = input
        .iter()
        .position(|i| i["type"] == "function_call_output")
        .unwrap();
    assert_eq!(input[out + 1]["content"][1]["type"], "input_image");
}

/// Tools a harness surfaces or withdraws mid-conversation (issues #6 and #7): carried to a chat or Responses provider
/// by leaving the markers out, and a withdrawn tool leaves the list the provider sees.
#[tokio::test]
async fn tools_changed_mid_conversation_reach_a_chat_or_responses_provider() {
    let server = mock().await;
    let (router, _h) = router::spawn(config(&server.base_url())).await.unwrap();
    let tool =
        |n: &str| json!({ "name": n, "description": "d", "input_schema": { "type": "object" } });
    let body = |model: &str| {
        json!({ "model": model, "max_tokens": 50, "tools": [tool("keep"), tool("gone")], "messages": [
            { "role": "user", "content": "forecast" },
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "ToolSearch", "input": {} }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": [
                { "type": "text", "text": "found" }, { "type": "tool_reference", "name": "keep" }] }] },
            { "role": "system", "content": [{ "type": "tool_addition", "tool": { "type": "tool_reference", "name": "keep" } }] },
            { "role": "system", "content": [{ "type": "tool_removal", "tool": { "type": "tool_reference", "name": "gone" } }] }] })
    };
    for model in ["c", "r"] {
        let v: Value = serde_json::from_str(&ask(router, body(model)).await).unwrap();
        assert_ne!(v["type"], "error", "{model}: {v}");
    }
    let seen = server.requests();
    let names = |path: &str, key: &str| -> Vec<String> {
        let r = seen.iter().find(|r| r.path == path).unwrap();
        r.json["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                t[key]["name"]
                    .as_str()
                    .or(t["name"].as_str())
                    .unwrap()
                    .to_string()
            })
            .collect()
    };
    assert_eq!(names("/v1/chat/completions", "function"), ["keep"]);
    assert_eq!(names("/v1/responses", "function"), ["keep"]);
}
