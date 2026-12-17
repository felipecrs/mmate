//! A chat model that writes its tool call into its text (`<tool_call>` in the content, no `tool_calls`) must not end the
//! harness's turn quietly: the router answers with an overloaded error, which the harness retries (issue #8). The stub
//! sends the response a real model gave.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};

const LEAK: &str =
    "Now aligning the live patch with the tested logic.<tool_call>`true`\n</tool_call>";
/// What a GLM model behind a chat provider sent when its parser ate the head of the call (issue 22): prose, then the
/// call's tail with no opening tag.
const ORPHAN: &str = "Taking the screenshot.</arg_key><arg_value>(() => 1)()</arg_value><arg_key>options</arg_key>\
    <arg_value>{\"timeout_ms\": 120000}</arg_value></tool_call>";

/// Answers in the chat API: the leaked text for a prompt that says "leak", a plain answer otherwise.
async fn upstream(req: Request<Body>) -> Response<Body> {
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let text = if body.to_string().contains("orphan") {
        ORPHAN
    } else if body.to_string().contains("leak") {
        LEAK
    } else {
        "all done"
    };
    if body["stream"] == true {
        let chunk = |delta: Value, finish: Value| {
            format!(
                "data: {}\n\n",
                json!({ "id": "chatcmpl-1", "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
            )
        };
        let sse = [
            chunk(json!({ "role": "assistant", "content": text }), Value::Null),
            chunk(json!({}), json!("stop")),
            "data: [DONE]\n\n".into(),
        ]
        .concat();
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(sse))
            .unwrap();
    }
    let reply = json!({ "id": "chatcmpl-1", "choices": [{ "index": 0, "message": { "role": "assistant", "content": text }, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1 } });
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

async fn ask(addr: std::net::SocketAddr, prompt: &str, stream: bool) -> (u16, String) {
    let res = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{addr}/v1/messages"))
        .header("content-type", "application/json")
        .body(json!({ "model": "c", "max_tokens": 50, "stream": stream, "messages": [{ "role": "user", "content": prompt }] }).to_string())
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
            "models": {{ "c": {{ "provider": "chat", "id": "qwen" }} }} }}"#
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

    // An ordinary answer is left alone, streamed or not.
    let (status, body) = ask(router, "hello", true).await;
    assert!(
        status == 200 && body.contains("message_stop") && !body.contains("event: error"),
        "{body}"
    );
    let (status, body) = ask(router, "hello", false).await;
    assert!(status == 200 && body.contains("end_turn"), "{body}");
}
