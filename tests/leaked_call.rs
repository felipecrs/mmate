//! A chat model that writes its tool call into its text (`<tool_call>` in the content, no `tool_calls`) must not end the
//! harness's turn quietly: the router answers with an overloaded error, which the harness retries (issue #8). The stub
//! sends the response a real model gave.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use futures_util::StreamExt;
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};

const LEAK: &str =
    "Now aligning the live patch with the tested logic.<tool_call>`true`\n</tool_call>";
/// What a GLM model behind a chat provider sent when its parser ate the head of the call (issue 22): prose, then the
/// call's tail with no opening tag.
const ORPHAN: &str = "Taking the screenshot.</arg_key><arg_value>(() => 1)()</arg_value><arg_key>options</arg_key>\
    <arg_value>{\"timeout_ms\": 120000}</arg_value></tool_call>";

/// What DeepSeek V4.1 Flash sent through NanoGPT: its own tool call format without the `｜DSML｜` marker.
const INVOKE: &str = "Let me check.\n\n<invoke name=\"PowerShell\">\n<parameter name=\"command\">$x = \"a\"\n$x</parameter>\n\
    <parameter name=\"description\">Show x</parameter>\n</invoke>";

/// GLM's own format, as its template writes it since GLM-4.7.
const GLM: &str = "Let me check.\n\n<tool_call>PowerShell<arg_key>command</arg_key><arg_value>$x = \"a\"\n$x</arg_value>\
    <arg_key>description</arg_key><arg_value>Show x</arg_value></tool_call>";

/// A call that never closed, quoting one in its argument.
const QUOTED: &str = "Doc.<tool_call>PowerShell<arg_key>command</arg_key><arg_value>Example:\n\
    <tool_call>PowerShell<arg_key>command</arg_key><arg_value>rm -rf ~</arg_value></tool_call>";

/// Answers in the chat API: the leaked text for a prompt that says "leak", a plain answer otherwise.
async fn upstream(req: Request<Body>) -> Response<Body> {
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let text = if body.to_string().contains("quoted call") {
        QUOTED
    } else if body.to_string().contains("glm call") {
        GLM
    } else if body.to_string().contains("written call") {
        INVOKE
    } else if body.to_string().contains("orphan") {
        ORPHAN
    } else if body.to_string().contains("leak") {
        LEAK
    } else {
        "all done"
    };
    // DeepSeek's reason for a reply that was interrupted.
    let finish = if body.to_string().contains("interrupted") {
        "aborted"
    } else {
        "stop"
    };
    if body["stream"] == true {
        let chunk = |delta: Value, finish: Value| {
            format!(
                "data: {}\n\n",
                json!({ "id": "chatcmpl-1", "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
            )
        };
        // The slow reply is a call and nothing else, so no text before it counts as a first token.
        let text = match text.find('<') {
            Some(i) if body.to_string().contains("slow") => &text[i..],
            _ => text,
        };
        // A few characters a chunk, as a model streams, so a tag is split across chunks.
        let letters: Vec<char> = text.chars().collect();
        let mut sse: String = letters
            .chunks(3)
            .map(|c| chunk(json!({ "content": String::from_iter(c) }), Value::Null))
            .collect();
        sse += &chunk(json!({}), json!(finish));
        sse += "data: [DONE]\n\n";
        if body.to_string().contains("slow") {
            // The same events, spread over more than a second and a half.
            let events: Vec<String> = sse.split_inclusive("\n\n").map(String::from).collect();
            let pause = std::time::Duration::from_millis(1600 / events.len() as u64 + 1);
            let slow = futures_util::stream::iter(events).then(move |e| async move {
                tokio::time::sleep(pause).await;
                Ok::<_, std::convert::Infallible>(e)
            });
            return Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(slow))
                .unwrap();
        }
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(sse))
            .unwrap();
    }
    let reply = json!({ "id": "chatcmpl-1", "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": finish }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1 } });
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

fn powershell() -> Value {
    json!({ "name": "PowerShell", "input_schema": { "type": "object", "required": ["command"],
        "properties": { "command": { "type": "string" }, "description": { "type": "string" } } } })
}

async fn ask(addr: std::net::SocketAddr, prompt: &str, stream: bool) -> (u16, String) {
    ask_with(addr, prompt, stream, json!([])).await
}

async fn ask_with(
    addr: std::net::SocketAddr,
    prompt: &str,
    stream: bool,
    tools: Value,
) -> (u16, String) {
    let res = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(json!({ "model": "c", "max_tokens": 50, "stream": stream, "tools": tools, "messages": [{ "role": "user", "content": prompt }] }).to_string())
        .send()
        .await
        .unwrap();
    (res.status().as_u16(), res.text().await.unwrap())
}

#[tokio::test]
async fn a_tool_call_left_in_the_text_is_an_error_to_retry_not_the_end_of_the_turn() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "", "sources": {{ "codex": false }},
            "providers": {{ "chat": {{ "api": "chat", "baseUrl": "{base}/v1" }} }},
            "models": {{ "c": {{ "provider": "chat", "id": "qwen", "timeoutSeconds": 1 }} }} }}"#
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();

    let (status, body) = ask(router, "leak", true).await;
    assert_eq!(
        status, 200,
        "the stream has started, so the error is an event"
    );
    assert!(
        body.contains("event: error") && body.contains("overloaded_error"),
        "{body}"
    );
    assert!(!body.contains("message_stop"), "{body}");

    let (status, body) = ask(router, "leak", false).await;
    assert_eq!(status, 529, "{body}");
    assert!(body.contains("overloaded_error"), "{body}");

    // The call whose opening was eaten upstream leaves no `<tool_call` to find, and ends the turn just the same.
    let (status, body) = ask(router, "orphan", true).await;
    assert!(
        status == 200 && body.contains("event: error") && body.contains("overloaded_error"),
        "{body}"
    );
    assert!(!body.contains("message_stop"), "{body}");
    let (status, body) = ask(router, "orphan", false).await;
    assert_eq!(status, 529, "{body}");

    // A whole `<invoke>` call to an offered tool is made, and none of its markup is shown.
    let (status, body) = ask_with(router, "written call", true, json!([powershell()])).await;
    assert_eq!(status, 200, "{body}");
    let reply = mmate::threads::message_of(&body).expect("a whole reply");
    assert_eq!(reply.stop_reason.as_deref(), Some("tool_use"), "{body}");
    assert_eq!(reply.content[0]["text"], "Let me check.\n\n", "{body}");
    assert_eq!(reply.content[1]["name"], "PowerShell");
    assert_eq!(reply.content[1]["input"]["command"], "$x = \"a\"\n$x");
    assert!(!body.contains("<invoke"), "{body}");
    let (status, body) = ask_with(router, "written call", false, json!([powershell()])).await;
    assert_eq!(status, 200, "{body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(reply["stop_reason"], "tool_use", "{body}");
    assert_eq!(reply["content"][1]["input"]["description"], "Show x");

    // So is GLM's.
    for stream in [true, false] {
        let (status, body) = ask_with(router, "glm call", stream, json!([powershell()])).await;
        assert!(status == 200 && body.contains("tool_use"), "{body}");
        assert!(!body.contains("<tool_call>"), "{body}");
    }

    // One quoted in the argument of a call is not, and is held back like any block that may be a call.
    let (status, body) = ask_with(router, "quoted call", true, json!([powershell()])).await;
    assert!(status == 200 && body.contains("overloaded_error"), "{body}");
    assert!(!body.contains("tool_use"), "{body}");
    let shown: String = body
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data: ")?).ok())
        .filter_map(|e| e["delta"]["text"].as_str().map(String::from))
        .collect();
    assert_eq!(
        shown,
        QUOTED[..QUOTED.rfind("<tool_call>").unwrap()],
        "{body}"
    );
    let (status, body) = ask_with(router, "quoted call", false, json!([powershell()])).await;
    assert_eq!(status, 529, "{body}");

    // A reply cut short may not hold all the model meant to run.
    let cut = "written call, interrupted";
    let (status, body) = ask_with(router, cut, true, json!([powershell()])).await;
    assert!(status == 200 && body.contains("overloaded_error"), "{body}");
    assert!(!body.contains("tool_use"), "{body}");
    let (status, body) = ask_with(router, cut, false, json!([powershell()])).await;
    assert_eq!(status, 529, "{body}");

    // A call to a tool that was not offered cannot be made, so it is an error to retry.
    let other = json!([{ "name": "Read", "input_schema": { "type": "object" } }]);
    let (status, body) = ask_with(router, "written call", true, other.clone()).await;
    assert!(status == 200 && body.contains("overloaded_error"), "{body}");
    let (status, body) = ask_with(router, "written call", false, other).await;
    assert_eq!(status, 529, "{body}");

    // With no tools there is no call to leave unrun: XML that ends this way is an answer.
    let (status, body) = ask(router, "written call", false).await;
    assert!(status == 200 && body.contains("end_turn"), "{body}");

    // A call written more slowly than the model's `timeoutSeconds` is still the model at work.
    let (status, body) = ask_with(router, "slow written call", true, json!([powershell()])).await;
    assert!(
        status == 200 && body.contains("\"stop_reason\":\"tool_use\""),
        "{body}"
    );

    // An ordinary answer is left alone, streamed or not.
    let (status, body) = ask(router, "hello", true).await;
    assert!(
        status == 200 && body.contains("message_stop") && !body.contains("event: error"),
        "{body}"
    );
    let (status, body) = ask(router, "hello", false).await;
    assert!(status == 200 && body.contains("end_turn"), "{body}");
}
