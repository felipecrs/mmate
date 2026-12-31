//! `/v1/chat/completions` and `/v1/models`, for harnesses that speak the chat API only (ADR 0037).

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, Response};
use mmate::config::Config;
use mmate::router;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

type Log = Arc<Mutex<Vec<(String, HeaderMap, Value)>>>;

/// A chat provider under `/chat`, one that is rate limited under `/limited`, one that takes a request and then
/// fails under `/broken`, and Anthropic (which takes no `temperature` above 1) under the rest.
async fn upstream(State(log): State<Log>, req: Request<Body>) -> Response<Body> {
    let path = req.uri().path().to_string();
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    log.lock()
        .unwrap()
        .push((path.clone(), headers, body.clone()));
    // `/deaf` takes no audio, `/bare` neither that nor files, `/shut` nothing. `/llama` and `/openrouter` refuse audio
    // as those do, `/long` says the conversation is too long (in GitHub Copilot's words) and `/broken` is down.
    // `/nofiles` takes no file, `/nodocs` no `document` block (DeepSeek's Messages API), and `/llamacpp` and `/router`
    // neither chat `file` parts nor audio, as those say it. `/pdfonly` takes no other file, `/huge` says the prompt is
    // too long as Anthropic does, and `/stalls` sends an error whose body never comes.
    if path.starts_with("/stalls") {
        let body = Body::from_stream(futures_util::stream::pending::<std::io::Result<String>>());
        return Response::builder().status(500).body(body).unwrap();
    }
    let holds = |what: &str| body.to_string().contains(what);
    let audio = holds("input_audio");
    let file = holds(r#""type":"file""#);
    let refusal = match path.split('/').nth(1).unwrap_or_default() {
        "shut" => Some((400, "no")),
        "nofiles" if file || holds("input_file") => Some((400, "no")),
        "nodocs" if holds(r#""type":"document""#) => Some((400, "no")),
        "llamacpp" if file => Some((400, "unsupported content[].type")),
        "llamacpp" if audio => Some((500, "audio input is not supported")),
        "router" if audio => Some((404, "No endpoints found that support input audio")),
        "router" if file || holds("input_file") => {
            Some((404, "No endpoints found that support file input"))
        }
        "deaf" if audio => Some((400, "no")),
        "bare" if audio || holds("input_file") => Some((400, "no")),
        "llama" if audio => Some((500, "audio input is not supported")),
        "openrouter" if audio => Some((404, "No endpoints found that support input audio")),
        "long" => Some((400, "prompt token count of 9 exceeds the limit of 8")),
        "pdfonly" if holds("data:text/plain") => Some((400, "no")),
        "huge" => Some((400, "prompt is too long: 9 tokens > 8 maximum")),
        "broken" => Some((500, "boom")),
        _ => None,
    };
    let (status, kind, reply) = if let Some((status, message)) = refusal {
        let error = json!({ "error": { "message": message } });
        (status, "application/json", error.to_string())
    } else if path.starts_with("/limited") {
        (
            429,
            "application/json",
            json!({ "error": { "message": "no" } }).to_string(),
        )
    } else if path.starts_with("/broken") {
        let error = json!({ "error": { "message": "host down" } });
        if body["stream"] == true {
            let role = json!({ "choices": [{ "delta": { "role": "assistant", "name": "MiniMax AI", "content": "" } }] });
            (
                200,
                "text/event-stream",
                format!("data: {role}\n\ndata: {error}\n\n"),
            )
        } else {
            (200, "application/json", error.to_string())
        }
    } else if path.ends_with("/chat/completions") && body["stream"] == true {
        let chunk = json!({ "object": "chat.completion.chunk", "choices": [{ "delta": { "content": "streamed through" } }] });
        (
            200,
            "text/event-stream",
            format!("data: {chunk}\n\ndata: [DONE]\n\n"),
        )
    } else if path.ends_with("/chat/completions") {
        (
            200,
            "application/json",
            json!({ "id": "c", "object": "chat.completion", "choices": [], "usage": { "prompt_tokens": 4, "completion_tokens": 9 } })
                .to_string(),
        )
    } else if path.ends_with("/responses") {
        let output = json!([{ "type": "message", "content": [{ "type": "output_text", "text": "answered" }] }]);
        let done = json!({ "type": "response.completed", "response": { "status": "completed", "output": output } });
        (200, "text/event-stream", format!("data: {done}\n\n"))
    } else if path.ends_with(":generateContent") {
        let reply = json!({ "candidates": [{ "finishReason": "STOP", "content": { "parts": [{ "text": "answered" }] } }] });
        (200, "application/json", reply.to_string())
    } else if body["temperature"].as_f64().is_some_and(|t| t > 1.0) {
        let error = json!({ "type": "error", "error": { "type": "invalid_request_error", "message": "`temperature`: range is 0 to 1" } });
        (400, "application/json", error.to_string())
    } else if body["stream"] == true {
        let events = [
            json!({ "type": "message_start", "message": { "id": "msg_1", "usage": { "input_tokens": 2 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "answered" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 3 } }),
            json!({ "type": "message_stop" }),
        ];
        let sse = events
            .iter()
            .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
            .collect();
        (200, "text/event-stream", sse)
    } else {
        let message = json!({ "id": "msg_1", "type": "message", "role": "assistant", "stop_reason": "end_turn",
            "content": [{ "type": "text", "text": "answered" }], "usage": { "input_tokens": 2, "output_tokens": 3 } });
        (200, "application/json", message.to_string())
    };
    Response::builder()
        .status(status)
        .header("content-type", kind)
        .body(Body::from(reply))
        .unwrap()
}

#[tokio::test]
async fn a_chat_client_reaches_every_model() {
    let log: Log = Default::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(upstream).with_state(log.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit =
        std::env::temp_dir().join(format!("mmate-completions-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {}, "sources": {{ "codex": false, "opencode": false }},
              "providers": {{
                "local": {{ "api": "chat", "baseUrl": "{base}/chat/v1", "discover": false }},
                "limited": {{ "api": "chat", "baseUrl": "{base}/limited/v1", "discover": false }},
                "broken": {{ "api": "chat", "baseUrl": "{base}/broken/v1", "discover": false }},
                "claude": {{ "api": "messages", "baseUrl": "{base}/anthropic", "discover": false, "sessionHeaders": ["x-session-affinity"] }} }},
              "models": {{
                "small": {{ "provider": "local", "id": "vendor/small" }},
                "busy": {{ "provider": "limited", "id": "vendor/busy", "fallback": ["smart"] }},
                "smart": {{ "provider": "claude", "id": "claude-x" }},
                "flaky": {{ "provider": "broken", "id": "vendor/flaky", "fallback": ["smart"] }},
                "blind": {{ "provider": "local", "id": "vendor/blind", "vision": false, "imageModel": "seeing", "fallback": ["smart"] }},
                "seeing": {{ "provider": "limited", "id": "vendor/seeing" }} }},
              "harnesses": {{ "claude": {{ "anthropic": "{base}/native" }} }} }}"#,
        json!(audit.to_string_lossy())
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = |body: Value| {
        client
            .post(format!("http://{router}/v1/chat/completions"))
            .header("content-type", "application/json")
            .header("authorization", "Bearer the-clients-own")
            .body(body.to_string())
            .send()
    };
    let sent = || log.lock().unwrap().last().cloned().unwrap();
    let hi = |model: &str| json!({ "model": model, "seed": 7, "messages": [{ "role": "system", "content": "be brief" }, { "role": "user", "content": "hi" }] });

    // A chat provider gets the client's request, with the upstream id and none of the client's key.
    let res = ask(hi("small")).await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert!(res.text().await.unwrap().contains("chat.completion"));
    let (path, headers, body) = sent();
    assert_eq!(path, "/chat/v1/chat/completions");
    assert_eq!(
        (&body["model"], &body["seed"]),
        (&json!("vendor/small"), &json!(7))
    );
    assert!(headers.get("authorization").is_none());

    // Any other model is asked in its own API, and answers as a chat completion.
    let res = ask(hi("smart")).await.unwrap();
    let reply: Value = serde_json::from_str(&res.text().await.unwrap()).unwrap();
    assert_eq!(reply["model"], "smart", "{reply}");
    assert_eq!(reply["choices"][0]["message"]["content"], "answered");
    assert_eq!(reply["choices"][0]["finish_reason"], "stop");
    let (path, headers, body) = sent();
    assert_eq!(path, "/anthropic/v1/messages");
    assert_eq!(
        (&body["model"], &body["system"][0]["text"]),
        (&json!("claude-x"), &json!("be brief"))
    );
    assert!(headers.get("authorization").is_none() && body.get("seed").is_none());
    // A chat client sends no version header, which the Messages API requires.
    assert_eq!(headers["anthropic-version"], "2023-06-01");

    // A sampling setting the model refuses is left off and the request sent again.
    let mut warm = hi("smart");
    warm["temperature"] = json!(1.5);
    warm["top_p"] = json!(0.9);
    warm["prompt_cache_key"] = json!("conv-1");
    let res = ask(warm).await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    let (_, headers, body) = sent();
    assert!(body.get("temperature").is_none());
    // Only the setting the refusal names is left off.
    assert_eq!(body["top_p"], 0.9);
    assert_eq!(headers["x-session-affinity"], "conv-1");
    // It was that value the model refused: the next one still goes through.
    let mut mild = hi("smart");
    mild["temperature"] = json!(0.5);
    ask(mild).await.unwrap();
    assert_eq!(sent().2["temperature"], 0.5);

    let mut streamed = hi("smart");
    streamed["stream"] = json!(true);
    streamed["stream_options"] = json!({ "include_usage": true });
    let res = ask(streamed).await.unwrap();
    assert_eq!(res.headers()["content-type"], "text/event-stream");
    let text = res.text().await.unwrap();
    for needle in [
        "chat.completion.chunk",
        "\"content\":\"answered\"",
        "\"total_tokens\":5",
        "data: [DONE]",
    ] {
        assert!(text.contains(needle), "{needle} missing in {text}");
    }

    // A chat model at its limit hands over to a fallback on another API.
    let res = ask(hi("busy")).await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert_eq!(res.headers()["x-mmate-model"], "smart");
    assert!(res.text().await.unwrap().contains("answered"));

    let mut streamed = hi("small");
    streamed["stream"] = json!(true);
    let res = ask(streamed).await.unwrap();
    assert!(res.text().await.unwrap().contains("streamed through"));

    // A provider that accepts and then fails still hands over, streamed or not.
    for stream in [true, false] {
        let mut request = hi("flaky");
        request["stream"] = json!(stream);
        let res = ask(request).await.unwrap();
        assert_eq!(res.status().as_u16(), 200);
        assert_eq!(res.headers()["x-mmate-model"], "smart");
        assert!(res.text().await.unwrap().contains("answered"));
    }

    // An image goes to the model's `imageModel`, and the `fallback` list is still the asked model's.
    let mut seen = hi("blind");
    seen["messages"] = json!([{ "role": "user", "content": [{ "type": "image_url", "image_url": { "url": "data:image/png;base64,AA" } }] }]);
    let res = ask(seen).await.unwrap();
    assert_eq!(res.status().as_u16(), 200);
    assert_eq!(res.headers()["x-mmate-model"], "smart");

    let res = ask(hi("nope")).await.unwrap();
    assert_eq!(res.status().as_u16(), 404);
    assert!(res.text().await.unwrap().contains("nope"));

    let list = |path: &str, anthropic: bool| {
        let mut req = client.get(format!("http://{router}{path}"));
        if anthropic {
            req = req.header("anthropic-version", "2023-06-01");
        }
        async move { req.send().await.unwrap().text().await.unwrap() }
    };
    let models: Value = serde_json::from_str(&list("/v1/models", false).await).unwrap();
    let ids: Vec<&str> = models["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["blind", "busy", "flaky", "seeing", "small", "smart"]);
    let one: Value = serde_json::from_str(&list("/v1/models/smart", false).await).unwrap();
    assert_eq!(one["id"], "smart");

    // Nothing else of a chat client's reaches Anthropic with its key, and a web page's preflight and `text/plain`
    // post go nowhere.
    log.lock().unwrap().clear();
    let url = |path: &str| format!("http://{router}{path}");
    let embeddings = client
        .post(url("/v1/embeddings"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(embeddings.status().as_u16(), 404);
    let slashed = client
        .post(url("/v1/embeddings/"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(slashed.status().as_u16(), 404);
    let bare = client
        .post(url("/audio/transcriptions"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status().as_u16(), 404);
    let plain = client
        .post(url("/v1/chat/completions"))
        .header("content-type", "text/plain")
        .body(hi("small").to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(plain.status().as_u16(), 415);
    let preflight = client
        .request(reqwest::Method::OPTIONS, url("/v1/chat/completions"))
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status().as_u16(), 405);
    let doubled = client
        .post(url("/v1/v1/chat/completions"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(doubled.status().as_u16(), 404);
    // A doubled or trailing slash changes nothing, and `/v1/responses` with one is not Anthropic's either.
    for path in [
        "/v1//embeddings",
        "//v1/embeddings",
        "/v1/responses/",
        "/v1//responses",
        "/v1/chat//completions",
    ] {
        let res = client.post(url(path)).body("{}").send().await.unwrap();
        assert_eq!(res.status().as_u16(), 404, "{path}");
    }
    assert!(log.lock().unwrap().is_empty());
    // Anthropic's clients still get what they got before.
    list("/v1/models", true).await;
    assert_eq!(sent().0, "/native/v1/models");
    log.lock().unwrap().clear();
    // Codex asking for its own list is not Anthropic's: with no ChatGPT sign-in, it goes nowhere.
    let answer = list("/v1/models?client_version=1.0.0", false).await;
    assert!(answer.contains("ChatGPT sign-in"), "{answer}");
    assert!(log.lock().unwrap().is_empty());
    // Through the proxy, a request to api.anthropic.com is Anthropic's, whatever its path.
    let proxied = reqwest::Client::builder()
        .proxy(reqwest::Proxy::http(format!("http://{router}")).unwrap())
        .build()
        .unwrap();
    proxied
        .post("http://api.anthropic.com/v1/chat/completions")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(sent().0, "/native/v1/chat/completions");

    // What did not reach the model is in the audit line.
    let mut log_text = String::new();
    for _ in 0..50 {
        log_text = std::fs::read_to_string(&audit).unwrap_or_default();
        if log_text.contains("\"seed\"") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(log_text.contains("\"seed\""), "{log_text}");
    assert!(log_text.contains("\"temperature\""), "{log_text}");
    assert!(log_text.contains("\"outputTokens\":9"), "{log_text}");
    let _ = std::fs::remove_file(&audit);
}

/// The program sends a clip again with every turn, so refusing one would end its conversation.
#[tokio::test]
async fn audio_is_carried_or_noted_on_every_api() {
    let log: Log = Default::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(upstream).with_state(log.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-audio-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    // Each model is its provider's name: its API and the path it is served on.
    let apis = [
        ("messages", "messages", "messages"),
        ("responses", "responses", "responses"),
        ("deaf", "responses", "deaf"),
        ("bare", "responses", "bare"),
        ("gemini", "gemini", "gemini"),
        ("deafchat", "chat", "deaf"),
        ("llamachat", "chat", "llama"),
        ("routerchat", "chat", "openrouter"),
        ("llama", "responses", "llama"),
        ("broken", "chat", "broken"),
        ("long", "chat", "long"),
        ("shut", "responses", "shut"),
    ];
    let providers = apis
        .map(|(name, api, path)| {
            format!(
                r#""{name}": {{ "api": "{api}", "baseUrl": "{base}/{path}", "discover": false }}"#
            )
        })
        .join(", ");
    let models = apis
        .map(|(name, ..)| {
            let fallback = if name == "broken" {
                r#", "fallback": ["gemini"]"#
            } else {
                ""
            };
            format!(r#""{name}": {{ "provider": "{name}", "id": "{name}"{fallback} }}"#)
        })
        .join(", ");
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {}, "sources": {{ "codex": false, "opencode": false }},
              "providers": {{ {providers} }}, "models": {{ {models} }} }}"#,
        json!(audit.to_string_lossy())
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let pdf =
        json!({ "type": "file", "file": { "file_data": "data:application/pdf;base64,JVBE" } });
    let ask = async |model: &str, format: &str, attached: Option<&Value>| {
        let clip =
            json!({ "type": "input_audio", "input_audio": { "data": "UklG", "format": format } });
        let content: Vec<&Value> = [Some(&clip), attached].into_iter().flatten().collect();
        // A later turn, the clip still in its history.
        let body = json!({ "model": model, "messages": [{ "role": "user", "content": content },
            { "role": "assistant", "content": "hello" }, { "role": "user", "content": "again" }] });
        let before = log.lock().unwrap().len();
        let res = client
            .post(format!("http://{router}/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let reply = res.text().await.unwrap();
        let log = log.lock().unwrap();
        let sent = log.last().unwrap().2.clone();
        let parts = [
            "/messages/0/content",
            "/input/0/content",
            "/contents/0/parts",
        ]
        .iter()
        .find_map(|p| sent.pointer(p))
        .cloned();
        (status, log.len() - before, parts.unwrap(), reply)
    };
    let note = "[audio was here; it cannot be sent to this model]";
    let no_pdf = "[a PDF was here; the provider refused the request with it, so it was left out]";
    let text = |kind: &str, text: &str| json!({ "type": kind, "text": text });
    let input_file = json!({ "type": "input_file", "filename": "document.pdf", "file_data": "data:application/pdf;base64,JVBE" });
    let inline = json!([{ "inlineData": { "mimeType": "audio/wav", "data": "UklG" } }, { "inlineData": { "mimeType": "application/pdf", "data": "JVBE" } }]);
    // Each model, the clip's format, the requests the providers get and what the last one holds.
    for (model, format, requests, want) in [
        (
            "messages",
            "wav",
            1,
            json!([text("text", note), { "type": "document", "source": { "type": "base64", "media_type": "application/pdf", "data": "JVBE" } }]),
        ),
        (
            "responses",
            "mp3",
            1,
            json!([{ "type": "input_audio", "audio_url": "data:audio/mpeg;base64,UklG" }, input_file]),
        ),
        // The audio goes alone: this one reads the PDF.
        (
            "deaf",
            "wav",
            2,
            json!([text("input_text", note), input_file]),
        ),
        // It takes neither: the audio is tried alone, then the PDF, then both.
        (
            "bare",
            "wav",
            4,
            json!([text("input_text", note), text("input_text", no_pdf)]),
        ),
        ("gemini", "wav", 1, inline.clone()),
        ("deafchat", "wav", 2, json!([text("text", note), pdf])),
        ("llamachat", "wav", 2, json!([text("text", note), pdf])),
        ("routerchat", "wav", 2, json!([text("text", note), pdf])),
        (
            "llama",
            "wav",
            2,
            json!([text("input_text", note), input_file]),
        ),
        // A 500 that is not about the audio is for the fallback, which hears it.
        ("broken", "wav", 2, inline),
    ] {
        let (status, got, parts, _) = ask(model, format, Some(&pdf)).await;
        assert_eq!((status, got, parts), (200, requests, want), "{model}");
    }
    // Too long a conversation is the program's to shorten, audio and all.
    let (status, requests, parts, reply) = ask("long", "wav", None).await;
    assert_eq!((status, requests), (400, 1));
    assert_eq!(parts[0]["type"], "input_audio");
    assert!(reply.contains("exceeds the limit of"), "{reply}");
    let audio = json!(["audio"]);
    let want = [
        audio.clone(),
        Value::Null,
        audio.clone(),
        json!(["audio", "documents"]),
        Value::Null,
        audio.clone(),
        audio.clone(),
        audio.clone(),
        audio,
        // The one that was down, then its fallback, then the long one.
        Value::Null,
        Value::Null,
        Value::Null,
    ];
    let mut dropped = vec![];
    for _ in 0..50 {
        dropped = std::fs::read_to_string(&audit)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .map(|l| l["dropped"].clone())
            .collect();
        if dropped.len() == want.len() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(dropped, want);
    // With nothing more to leave out, the refusal is the reply.
    let (status, requests, ..) = ask("shut", "wav", None).await;
    assert_eq!((status, requests), (400, 2));
    let _ = std::fs::remove_file(&audit);
}

/// The program sends a file again with every turn, so refusing one would end its conversation.
#[tokio::test]
async fn a_refused_file_is_noted_and_costs_no_other_attachment() {
    let log: Log = Default::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(upstream).with_state(log.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-files-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    // Each model is its provider's name: its API and the path it is served on.
    let apis = [
        ("takes", "chat", "takes"),
        ("nofiles", "chat", "nofiles"),
        ("deaf", "chat", "deaf"),
        ("llamacpp", "chat", "llamacpp"),
        ("router", "chat", "router"),
        ("pivot", "responses", "router"),
        ("strict", "responses", "nofiles"),
        ("messages", "messages", "nodocs"),
        ("broken", "chat", "broken"),
        ("long", "chat", "long"),
        ("shut", "chat", "shut"),
        ("pdfonly", "chat", "pdfonly"),
        ("closed", "messages", "shut"),
        ("huge", "messages", "huge"),
        ("stalls", "chat", "stalls"),
    ];
    let providers = apis
        .map(|(name, api, path)| {
            format!(
                r#""{name}": {{ "api": "{api}", "baseUrl": "{base}/{path}", "discover": false }}"#
            )
        })
        .join(", ");
    let models = apis
        .map(|(name, ..)| {
            let fallback = match name {
                "broken" => r#", "fallback": ["takes"]"#,
                "stalls" => r#", "timeoutSeconds": 1, "fallback": ["takes"]"#,
                _ => "",
            };
            format!(r#""{name}": {{ "provider": "{name}", "id": "{name}"{fallback} }}"#)
        })
        .join(", ");
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {}, "sources": {{ "codex": false, "opencode": false }},
              "providers": {{ {providers} }}, "models": {{ {models} }} }}"#,
        json!(audit.to_string_lossy())
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    // A request that hangs fails the test instead of holding it.
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .unwrap();
    let pdf = json!({ "type": "file", "file": { "filename": "a.pdf", "file_data": "data:application/pdf;base64,JVBE" } });
    let clip = json!({ "type": "input_audio", "input_audio": { "data": "UklG", "format": "wav" } });
    let txt = json!({ "type": "file", "file": { "filename": "a.txt", "file_data": "data:text/plain;base64,aGk=" } });
    let ask = async |model: &str, content: &[&Value]| {
        // A later turn, the attachments still in its history.
        let body = json!({ "model": model, "messages": [{ "role": "user", "content": content },
            { "role": "assistant", "content": "hello" }, { "role": "user", "content": "again" }] });
        let before = log.lock().unwrap().len();
        let res = client
            .post(format!("http://{router}/v1/chat/completions"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        let reply = res.text().await.unwrap();
        let log = log.lock().unwrap();
        let sent = log.last().unwrap().2.clone();
        let parts = sent
            .pointer("/messages/0/content")
            .or_else(|| sent.pointer("/input/0/content"))
            .cloned();
        (status, log.len() - before, parts.unwrap(), reply)
    };
    let text = |kind: &str, text: &str| json!({ "type": kind, "text": text });
    let no_audio = "[audio was here; it cannot be sent to this model]";
    let no_file =
        "[the file a.pdf was here; the provider refused the request with it, so it was left out]";
    let no_pdf = "[a PDF was here; the provider refused the request with it, so it was left out]";
    let no_txt =
        "[the file a.txt was here; the provider refused the request with it, so it was left out]";
    // Each model, what the message holds, the requests the providers get and what the last one holds.
    let both = [&clip, &pdf];
    for (model, content, requests, want) in [
        ("takes", &both[..], 1, json!([clip, pdf])),
        ("nofiles", &both[1..], 2, json!([text("text", no_file)])),
        // The audio is one it takes.
        (
            "nofiles",
            &both[..],
            3,
            json!([clip, text("text", no_file)]),
        ),
        ("deaf", &both[..], 2, json!([text("text", no_audio), pdf])),
        ("llamacpp", &both[1..], 2, json!([text("text", no_file)])),
        (
            "llamacpp",
            &both[..],
            4,
            json!([text("text", no_audio), text("text", no_file)]),
        ),
        ("router", &both[1..], 2, json!([text("text", no_file)])),
        (
            "router",
            &both[..],
            4,
            json!([text("text", no_audio), text("text", no_file)]),
        ),
        // Translated on its way: OpenRouter's 404 about a file reaches a PDF there too.
        (
            "pivot",
            &both[1..],
            2,
            json!([
                text("input_text", "Document: a.pdf"),
                text("input_text", no_pdf)
            ]),
        ),
        // Translated on its way, and the audio is one this one takes.
        (
            "strict",
            &both[..],
            3,
            json!([
                { "type": "input_audio", "audio_url": "data:audio/wav;base64,UklG" },
                text("input_text", "Document: a.pdf"),
                text("input_text", no_pdf)
            ]),
        ),
        // A `messages` provider gets the document as it is, and a note once it has refused it.
        (
            "messages",
            &both[1..],
            2,
            json!([text("text", "Document: a.pdf"), text("text", no_pdf)]),
        ),
        // A 500 that is not about the attachments is for the fallback, which gets them.
        ("broken", &both[..], 2, json!([clip, pdf])),
        // Another file goes before the PDF.
        (
            "pdfonly",
            &[&txt, &pdf][..],
            2,
            json!([text("text", no_txt), pdf]),
        ),
        // An error that never ends is timed out, and the fallback asked.
        ("stalls", &both[..], 2, json!([clip, pdf])),
    ] {
        let (status, got, parts, _) = ask(model, content).await;
        assert_eq!((status, got, parts), (200, requests, want), "{model}");
    }
    // Too long a conversation is the program's to shorten, file and all.
    let (status, requests, parts, reply) = ask("long", &both[1..]).await;
    assert_eq!((status, requests, parts), (400, 1, json!([pdf])));
    assert!(reply.contains("exceeds the limit of"), "{reply}");
    let (status, requests, _, reply) = ask("huge", &both[1..]).await;
    assert_eq!((status, requests), (400, 1));
    assert!(reply.contains("prompt is too long"), "{reply}");
    // With nothing more to leave out, the refusal is the reply.
    let (status, requests, ..) = ask("shut", &both[1..]).await;
    assert_eq!((status, requests), (400, 2));
    let (status, requests, ..) = ask("shut", &both[..]).await;
    assert_eq!((status, requests), (400, 4));
    let (status, requests, ..) = ask("closed", &both[1..]).await;
    assert_eq!((status, requests), (400, 2));
    // Only what a provider then accepted the request without is logged as left out.
    let documents = json!(["documents"]);
    let both_gone = json!(["audio", "documents"]);
    let want = [
        Value::Null,
        documents.clone(),
        documents.clone(),
        json!(["audio"]),
        documents.clone(),
        both_gone.clone(),
        documents.clone(),
        both_gone,
        documents.clone(),
        documents.clone(),
        // The `messages` one's refused request, then the one without the document.
        Value::Null,
        documents,
        // The one that was down, then its fallback.
        Value::Null,
        Value::Null,
        json!(["files"]),
        // The one that stalled, then its fallback.
        Value::Null,
        Value::Null,
        // The long ones, the shut ones, and the two requests of the closed one.
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
    ];
    let mut lines = vec![];
    for _ in 0..50 {
        lines = std::fs::read_to_string(&audit)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect();
        if lines.len() == want.len() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let dropped: Vec<Value> = lines.iter().map(|l| l["dropped"].clone()).collect();
    assert_eq!(dropped, want);
    // The retry of a `messages` provider says what it was refused for.
    let refusals: Vec<&Value> = lines
        .iter()
        .filter(|l| l["handle"] == "messages")
        .map(|l| &l["refusal"])
        .collect();
    assert_eq!(refusals, [&Value::Null, &json!("400")]);
    let _ = std::fs::remove_file(&audit);
}

#[tokio::test]
async fn a_client_that_marks_no_cache_gets_one() {
    let log: Log = Default::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(upstream).with_state(log.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-cache-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {}, "sources": {{ "codex": false, "opencode": false }},
              "providers": {{
                "local": {{ "api": "chat", "baseUrl": "{base}/chat/v1", "discover": false }},
                "relay": {{ "api": "chat", "baseUrl": "{base}/chat/v1", "discover": false, "cacheControl": true }},
                "claude": {{ "api": "messages", "baseUrl": "{base}/anthropic", "discover": false }},
                "hourly": {{ "api": "messages", "baseUrl": "{base}/anthropic", "discover": false,
                    "body": {{ "cache_control": {{ "type": "ephemeral", "ttl": "1h" }} }} }} }},
              "models": {{ "small": {{ "provider": "local", "id": "vendor/small" }},
                "passing": {{ "provider": "relay", "id": "vendor/passing" }},
                "smart": {{ "provider": "claude", "id": "claude-x" }},
                "hour": {{ "provider": "hourly", "id": "claude-y" }} }},
              "harnesses": {{ "claude": {{ "anthropic": "{base}/native" }} }} }}"#,
        json!(audit.to_string_lossy())
    ))
    .unwrap();
    let (router, _handle) = router::spawn(cfg).await.unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = async |path: &str, body: Value| {
        let res = client
            .post(format!("http://{router}{path}"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200);
        res.text().await.unwrap();
        log.lock().unwrap().last().cloned().unwrap().2
    };
    let mark = json!({ "type": "ephemeral" });
    let markers = |b: &Value| b.to_string().matches("cache_control").count();

    // The end of the instructions, which new conversations share, and the end of the conversation.
    let chat = json!({ "model": "smart", "messages": [{ "role": "system", "content": "be brief" },
        { "role": "user", "content": "hi" }, { "role": "assistant", "content": "yes" }, { "role": "user", "content": "more" }] });
    let codex = json!({ "model": "smart", "instructions": "be brief", "input": "hi" });
    for (path, asked) in [("/v1/chat/completions", chat), ("/v1/responses", codex)] {
        let sent = ask(path, asked).await;
        assert_eq!(sent["system"][0]["cache_control"], mark, "{path}");
        let last = &sent["messages"].as_array().unwrap().last().unwrap()["content"];
        assert_eq!(
            last.as_array().unwrap().last().unwrap()["cache_control"],
            mark
        );
        assert_eq!(markers(&sent), 2, "{path}");
    }

    // With tools and no instructions, the tools are the shared start. A client's own marker is all there is.
    let tool = json!({ "type": "function", "function": { "name": "a" } });
    let sent = ask(
        "/v1/chat/completions",
        json!({ "model": "smart", "tools": [tool], "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    assert_eq!(sent["tools"][0]["cache_control"], mark);
    assert_eq!(markers(&sent), 2);
    let sent = ask(
        "/v1/chat/completions",
        json!({ "model": "smart", "messages": [{ "role": "system", "content": "s" },
            { "role": "user", "content": [{ "type": "text", "text": "hi", "cache_control": mark }] }] }),
    )
    .await;
    assert_eq!(markers(&sent), 1);
    let sent = ask(
        "/v1/chat/completions",
        json!({ "model": "smart", "cache_control": mark, "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    assert_eq!((&sent["cache_control"], markers(&sent)), (&mark, 1));

    // A tool loop ends in a tool result, which takes the marker.
    let codex = json!({ "model": "smart", "instructions": "be brief", "input": [
        { "type": "message", "role": "user", "content": "hi" },
        { "type": "function_call", "call_id": "c1", "name": "a", "arguments": "{}" },
        { "type": "function_call_output", "call_id": "c1", "output": "done" } ] });
    let sent = ask("/v1/responses", codex).await;
    assert_eq!(sent["messages"][2]["content"][0]["type"], "tool_result");
    assert_eq!(sent["messages"][2]["content"][0]["cache_control"], mark);

    // A marker on a part inside a tool result is the client's too.
    let call =
        json!({ "id": "c1", "type": "function", "function": { "name": "a", "arguments": "{}" } });
    let sent = ask(
        "/v1/chat/completions",
        json!({ "model": "smart", "messages": [{ "role": "system", "content": "s" }, { "role": "user", "content": "hi" },
            { "role": "assistant", "tool_calls": [call] },
            { "role": "tool", "tool_call_id": "c1", "content": [{ "type": "text", "text": "r", "cache_control": mark }] }] }),
    )
    .await;
    assert_eq!(markers(&sent), 1);

    // The VS Code extension's chats are streamed and marked; its completions and next edits are not streamed.
    for (agent, stream, expected) in [
        ("mmate-vscode", true, 2),
        ("mmate-vscode", false, 0),
        ("another-client", true, 0),
    ] {
        client
            .post(format!("http://{router}/v1/messages"))
            .header("user-agent", agent)
            .body(
                json!({ "model": "smart", "stream": stream, "max_tokens": 9,
                "tools": [{ "name": "a", "input_schema": { "type": "object" } }],
                "messages": [{ "role": "user", "content": [{ "type": "text", "text": "hi" }] }] })
                .to_string(),
            )
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let sent = log.lock().unwrap().last().cloned().unwrap().2;
        assert_eq!(markers(&sent), expected, "{agent}, stream {stream}");
    }

    // A `body` that sets the top-level field has decided: a block marker's shorter lifetime would be refused.
    let sent = ask(
        "/v1/chat/completions",
        json!({ "model": "hour", "messages": [{ "role": "user", "content": "hi" }] }),
    )
    .await;
    assert_eq!(sent["cache_control"]["ttl"], "1h");
    assert_eq!(markers(&sent), 1);

    // A chat provider that takes markers gets them.
    let sent = ask(
        "/v1/responses",
        json!({ "model": "passing", "instructions": "be brief", "input": "hi" }),
    )
    .await;
    assert_eq!(sent["messages"][0]["content"][0]["cache_control"], mark);

    // A Responses client's own markers go on as it put them, and the router adds none.
    let hour = json!({ "type": "ephemeral", "ttl": "1h" });
    for (asked, at) in [
        (
            json!({ "model": "smart", "cache_control": hour, "input": "hi" }),
            "/cache_control",
        ),
        (
            json!({ "model": "smart", "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi", "cache_control": hour }] }] }),
            "/messages/0/content/0/cache_control",
        ),
        (
            json!({ "model": "smart", "input": [{ "role": "developer", "cache_control": hour, "content": "d" }, { "role": "user", "content": "hi" }] }),
            "/system/0/cache_control",
        ),
        (
            json!({ "model": "smart", "input": "hi", "tools": [{ "type": "function", "name": "a", "cache_control": hour }] }),
            "/tools/0/cache_control",
        ),
        (
            json!({ "model": "smart", "input": [{ "role": "user", "content": "hi" }, { "type": "function_call", "call_id": "c1", "name": "a", "arguments": "{}" },
            { "type": "function_call_output", "call_id": "c1", "output": "done", "cache_control": hour }] }),
            "/messages/2/content/0/cache_control",
        ),
    ] {
        let sent = ask("/v1/responses", asked).await;
        assert_eq!(sent.pointer(at), Some(&hour), "{sent}");
        assert_eq!(markers(&sent), 1, "{sent}");
    }
    // Some clients (LiteLLM) put a chat message's marker beside its content, not on a part of it.
    let sent = ask(
        "/v1/chat/completions",
        json!({ "model": "smart", "messages": [{ "role": "system", "content": "s", "cache_control": hour }, { "role": "user", "content": "hi" }] }),
    )
    .await;
    assert_eq!(
        (&sent["system"][0]["cache_control"], markers(&sent)),
        (&hour, 1)
    );

    // Anthropic refuses a marker on an empty block: a tool that said nothing is marked before, at its call.
    let codex = json!({ "model": "smart", "input": [
        { "role": "user", "content": "hi" },
        { "type": "function_call", "call_id": "c1", "name": "a", "arguments": "{}" },
        { "type": "function_call_output", "call_id": "c1", "output": "" } ] });
    let sent = ask("/v1/responses", codex).await;
    assert_eq!(
        sent["messages"][1]["content"][0]["cache_control"], mark,
        "{sent}"
    );
    assert_eq!(markers(&sent), 1, "{sent}");

    // What a client marked is logged as dropped when the provider takes no markers.
    let sent = ask(
        "/v1/responses",
        json!({ "model": "small", "cache_control": hour, "input": "hi" }),
    )
    .await;
    assert_eq!(markers(&sent), 0);
    let lines = std::fs::read_to_string(&audit).unwrap();
    assert!(
        lines.lines().last().unwrap().contains("cache_control"),
        "{lines}"
    );
    std::fs::remove_file(&audit).unwrap();

    // A provider that takes no markers gets none, and nothing the client did not send is logged as dropped.
    let sent = ask(
        "/v1/responses",
        json!({ "model": "small", "instructions": "be brief", "input": "hi" }),
    )
    .await;
    assert_eq!(markers(&sent), 0);
    let lines = std::fs::read_to_string(&audit).unwrap_or_default();
    assert!(!lines.contains("cache_control"), "{lines}");
}

/// Codex asks for a reasoning summary with each request to a model of yours, and Claude 4.7 and later think unseen
/// unless told to show it.
#[tokio::test]
async fn a_claude_is_told_to_show_its_thinking_when_codex_asks_for_a_summary() {
    let log: Log = Default::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(upstream).with_state(log.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let audit = std::env::temp_dir().join(format!("mmate-summary-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let off = json!({ "param": "thinking", "value": { "type": "disabled" } });
    let model = |id: &str| json!({ "provider": "claude", "id": id });
    let with = |id: &str, key: &str, value: Value| {
        let mut m = model(id);
        m[key] = value;
        m
    };
    let cfg = json!({
        "listen": { "port": 0 }, "auditLog": audit, "sources": { "codex": false, "opencode": false },
        "providers": {
            "claude": { "api": "messages", "baseUrl": format!("{base}/anthropic"), "discover": false },
            "local": { "api": "chat", "baseUrl": format!("{base}/chat/v1"), "discover": false },
            "limited": { "api": "chat", "baseUrl": format!("{base}/limited/v1"), "discover": false },
        },
        "models": {
            "opus": model("claude-opus-5-5"),
            "gateway": model("anthropic/claude-sonnet-5.5"),
            "opus-4-8": model("claude-opus-4-8"),
            "sonnet-4-6": model("claude-sonnet-4-6"),
            "haiku-4-5": model("claude-haiku-4-5-20251001"),
            "glm": model("glm-5.3"),
            "switched-off": with("claude-sonnet-5", "reasoning", json!({ "effort": "off", "off": off })),
            "own": with("claude-opus-5", "body", json!({ "thinking": { "type": "disabled" } })),
            "adaptive": with("claude-opus-4-7", "body", json!({ "thinking": { "type": "adaptive" } })),
            "hidden": with("claude-opus-5-1", "body", json!({ "thinking": { "type": "adaptive", "display": "omitted" } })),
            "dropped": with("claude-opus-5-6", "drop", json!(["thinking"])),
            "cool": with("claude-opus-4-6", "body", json!({ "temperature": 0.2 })),
            "one": with("claude-opus-4-6-20260205", "body", json!({ "temperature": 1 })),
            "tidied": with("claude-sonnet-4-6-20260217", "drop", json!(["temperature"])),
            "preview": model("claude-mythos-preview"),
            "leveled": with("claude-opus-4-8", "reasoning", json!({ "levels": ["low", "high"] })),
            "offable": with("claude-opus-4-8", "reasoning", json!({ "levels": ["low", "high"], "off": off })),
            "small": { "provider": "local", "id": "vendor/small" },
            "busy": { "provider": "limited", "id": "vendor/busy", "fallback": ["opus"] },
        },
    });
    let (router, _handle) = router::spawn(Config::parse(&cfg.to_string()).unwrap())
        .await
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let ask = async |model: &str, more: Value| {
        let mut body = json!({ "model": model, "input": "hi" });
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let res = client
            .post(format!("http://{router}/v1/responses"))
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 200, "{model}");
        res.text().await.unwrap();
        let sent = log.lock().unwrap().last().cloned().unwrap().2;
        sent.get("thinking").cloned()
    };

    let auto = json!({ "reasoning": { "summary": "auto" } });
    let summarized = Some(json!({ "type": "adaptive", "display": "summarized" }));
    let disabled = Some(json!({ "type": "disabled" }));
    for (model, expected) in [
        ("opus", &summarized),
        ("gateway", &summarized),
        ("opus-4-8", &summarized),
        ("sonnet-4-6", &summarized),
        // A fallback is asked as the model it is.
        ("busy", &summarized),
        // Refuses `adaptive`.
        ("haiku-4-5", &None),
        // Not known to take the field.
        ("glm", &None),
        ("small", &None),
        // `display` beside `disabled` is refused.
        ("switched-off", &disabled),
        ("own", &disabled),
        ("dropped", &None),
        // The config's `thinking` gets the `display`, unless it has one.
        ("adaptive", &summarized),
        (
            "hidden",
            &Some(json!({ "type": "adaptive", "display": "omitted" })),
        ),
        // The config's `temperature` is what 4.6 is sent: 1 is the only one it takes while it thinks.
        ("cool", &None),
        ("one", &summarized),
        // No version in the id.
        ("preview", &None),
    ] {
        assert_eq!(ask(model, auto.clone()).await, *expected, "{model}");
    }

    // 4.6 takes no other temperature while it thinks, and one that `drop` takes out is not sent.
    let warm = json!({ "temperature": 0.2, "reasoning": { "summary": "auto" } });
    assert_eq!(ask("sonnet-4-6", warm.clone()).await, None);
    assert_eq!(ask("tidied", warm).await, summarized);

    // The handles the log says left `what` out. A line can follow its reply.
    let logged = async |what: &str| {
        let requests = log.lock().unwrap().len();
        let mut lines = String::new();
        for _ in 0..100 {
            lines = std::fs::read_to_string(&audit).unwrap_or_default();
            if lines.lines().count() >= requests {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let mut handles: Vec<String> = lines
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|l| {
                l["dropped"]
                    .as_array()
                    .is_some_and(|d| d.contains(&json!(what)))
            })
            .map(|l| l["handle"].as_str().unwrap_or("?").to_string())
            .collect();
        handles.sort();
        handles.dedup();
        handles
    };
    // The summaries a Claude could not be asked for, and no other.
    let expected = [
        "cool",
        "dropped",
        "haiku-4-5",
        "hidden",
        "own",
        "preview",
        "sonnet-4-6",
        "switched-off",
    ];
    assert_eq!(logged("reasoning summary").await, expected);

    let detailed = json!({ "reasoning": { "summary": "detailed", "effort": "high" } });
    assert_eq!(ask("opus", detailed).await, summarized);
    for asked in [
        json!({}),
        json!({ "reasoning": { "effort": "high" } }),
        json!({ "reasoning": { "effort": "high", "summary": "none" } }),
    ] {
        assert_eq!(ask("opus", asked.clone()).await, None, "{asked}");
    }
    // `none` keeps thinking off where it is off by default. A later Claude thinks all the same, so it shows it.
    let none = json!({ "reasoning": { "effort": "none", "summary": "auto" } });
    assert_eq!(ask("opus-4-8", none.clone()).await, None);
    assert_eq!(ask("opus", none.clone()).await, summarized);
    // Nor is `none` sent as an effort to a Claude with levels of its own.
    assert_eq!(ask("leveled", none.clone()).await, None);
    let sent = log.lock().unwrap().last().cloned().unwrap().2;
    assert!(sent.get("output_config").is_none(), "{sent}");
    // With an `off` to send it is carried, and without one the log says it was not.
    assert_eq!(ask("offable", none).await, disabled);
    assert_eq!(
        logged("reasoning_effort").await,
        ["leveled", "opus", "opus-4-8"]
    );
    std::fs::remove_file(&audit).unwrap();
}
