//! `mmate probe` against a fake server that can be made odd in the ways real ones are: it refuses fields, runs out
//! of context, writes its tool calls as text, leaks its stop token, answers one request at a time. Each test turns
//! one oddity on and checks what the probe says and which config it finds that works.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::probe::{self, Opts, Report, Status};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
struct Quirks {
    /// Fields that get a 400, as `Unsupported parameter: 'x'`.
    refuse: Vec<&'static str>,
    /// `max_tokens` above this is refused with a vLLM style message.
    max_tokens_limit: Option<u64>,
    /// `max_tokens` is refused in favour of `max_completion_tokens`.
    completion_param: bool,
    /// A prompt over this many tokens: an error, or silently cut when `truncate`.
    context: Option<u64>,
    truncate: bool,
    /// What a request with `tools` is refused with.
    no_tools: Option<&'static str>,
    tools_as_text: bool,
    ignore_tools: bool,
    leak_stop: bool,
    system_unsupported: bool,
    think_inline: bool,
    blind: bool,
    /// Every request takes this long, one at a time.
    serial_ms: Option<u64>,
    /// The reply comes in one piece after this long.
    buffered_ms: Option<u64>,
    /// Paths that exist, without the `/v1` the API sits under.
    bare: bool,
    kind: Option<&'static str>,
    /// The `tool` role followed by a `user` message is refused, as strict templates do.
    strict_roles: bool,
    /// No `usage` in a stream.
    no_usage: bool,
    /// A prompt it has read before is read again in full.
    no_cache: bool,
    /// Every reply is empty and ends at the token limit: the budget went to reasoning the server does not show.
    hides_reasoning: bool,
    /// Every request is answered with a redirect.
    redirect: bool,
    /// The `reasoning_effort` values it takes; any other is a 400. None: it takes any, as a server that ignores it.
    levels: Option<&'static [&'static str]>,
    /// The thinking tokens of each `reasoning_effort` it honors, and of any other. Such a server only answers whole.
    thinks: Option<(&'static [(&'static str, u64)], u64)>,
    /// A level that changes nothing about how much it writes.
    flat_effort: bool,
    /// A level that gets a 503, as a server that is busy answers.
    unwell: Option<&'static str>,
}

struct State {
    q: Quirks,
    gate: Arc<tokio::sync::Mutex<()>>,
    seen: Mutex<Vec<Value>>,
    prompts: Mutex<std::collections::HashSet<String>>,
}

fn tokens_of(v: &Value) -> u64 {
    (v.to_string().len() as u64 / 4).max(1)
}

fn text_of(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(p) => p
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

enum Said {
    Text(String),
    Calls(Vec<(String, Value)>),
}

fn between(text: &str, start: &str, end: &str) -> Option<String> {
    let a = text.find(start)? + start.len();
    let b = text[a..].find(end)? + a;
    Some(text[a..b].to_string())
}

/// What the pretend model says to what it was sent.
fn brain(req: &Value, q: &Quirks, dropped_start: bool) -> Said {
    let messages = req["messages"].as_array().cloned().unwrap_or_default();
    let last = messages.last().cloned().unwrap_or_default();
    let results: Vec<String> = messages
        .iter()
        .rev()
        .take_while(|m| m["role"] != "assistant")
        .filter(|m| m["role"] == "tool")
        .map(|m| text_of(&m["content"]))
        .collect();
    if !results.is_empty() {
        return Said::Text(format!("The tool says: {}", results.join(" and ")));
    }
    let user = text_of(&last["content"]);
    let system = messages
        .iter()
        .filter(|m| m["role"] == "system")
        .map(|m| text_of(&m["content"]))
        .collect::<String>();
    let tools: Vec<String> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
        .collect();
    let has = |n: &str| tools.iter().any(|t| t == n);
    let forced = req["tool_choice"]["function"]["name"]
        .as_str()
        .map(str::to_string);
    if !tools.is_empty() && !q.ignore_tools {
        let call = |n: &str, a: Value| Said::Calls(vec![(n.to_string(), a)]);
        if user.contains("Paris and in Tokyo") && has("get_weather") {
            return Said::Calls(vec![
                ("get_weather".into(), json!({ "city": "Paris" })),
                ("get_weather".into(), json!({ "city": "Tokyo" })),
            ]);
        }
        if (user.contains("weather")
            || forced.as_deref() == Some("get_weather")
            || req["tool_choice"] == "required")
            && has("get_weather")
        {
            return call("get_weather", json!({ "city": "Paris" }));
        }
        if user.contains("What time") && has("get_time") {
            return call("get_time", json!({}));
        }
        if user.contains("Read the file") && has("Read") {
            return call("Read", json!({ "file_path": "/work/package.json" }));
        }
        if user.contains("tool_63") && has("tool_63") {
            return call("tool_63", json!({ "input": "x" }));
        }
    }
    let image = last["content"]
        .as_array()
        .is_some_and(|p| p.iter().any(|p| p["type"] == "image_url"));
    if image {
        return Said::Text(if q.blind {
            "A picture.".into()
        } else {
            "Red".into()
        });
    }
    if user.contains("code word") && user.contains("first and the last") {
        let first = between(&user, "The code word of this message is ", ".");
        let last =
            between(&user, "The last code word of this message is ", ".").unwrap_or_default();
        return Said::Text(match first {
            Some(f) if !dropped_start => format!("{f} {last}"),
            _ => last,
        });
    }
    if user.contains("secret word") && system.contains("PINEAPPLE") {
        return Said::Text("PINEAPPLE".into());
    }
    if let Some(n) = between(&user, "Count from 1 to ", ",").and_then(|n| n.parse::<u32>().ok()) {
        return Said::Text((1..=n).map(|i| i.to_string()).collect::<Vec<_>>().join(" "));
    }
    if user.contains("exactly: ok") {
        return Said::Text("ok".into());
    }
    Said::Text("I am a pretend model.".into())
}

fn error(status: u16, message: &str, extra: Value) -> Response<Body> {
    let mut e = json!({ "message": message, "type": "invalid_request_error" });
    for (k, v) in extra.as_object().into_iter().flatten() {
        e[k] = v.clone();
    }
    Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(Body::from(json!({ "error": e }).to_string()))
        .unwrap()
}

async fn handle(state: Arc<State>, req: Request<Body>) -> Response<Body> {
    let q = state.q.clone();
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    let body: Bytes = axum::body::to_bytes(req.into_body(), 64 << 20)
        .await
        .unwrap();
    let json_ok = |v: Value| {
        Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(v.to_string()))
            .unwrap()
    };
    let api = if q.bare { "" } else { "/v1" };
    match (method.as_str(), path.as_str(), q.kind) {
        ("GET", "/props", Some("llamacpp")) => {
            return json_ok(
                json!({ "default_generation_settings": { "n_ctx": q.context.unwrap_or(4096) }, "total_slots": 2, "modalities": { "vision": !q.blind }, "build_info": "b1234" }),
            );
        }
        ("GET", "/api/version", Some("ollama")) => return json_ok(json!({ "version": "0.9.0" })),
        ("POST", "/api/show", Some("ollama")) => {
            return json_ok(
                json!({ "capabilities": if q.no_tools.is_some() || q.ignore_tools { json!(["completion"]) } else { json!(["completion", "tools"]) } }),
            );
        }
        ("GET", "/api/ps", Some("ollama")) => {
            return json_ok(
                json!({ "models": [{ "name": "mock", "context_length": q.context.unwrap_or(4096) }] }),
            );
        }
        _ => {}
    }
    if method == "GET" && path == format!("{api}/models") {
        return json_ok(
            json!({ "data": [{ "id": "mock", "owned_by": if q.kind == Some("vllm") { "vllm" } else { "x" }, "max_model_len": q.context }] }),
        );
    }
    if method != "POST" || path != format!("{api}/chat/completions") {
        return Response::builder()
            .status(404)
            .body(Body::from("not found"))
            .unwrap();
    }
    let req: Value = serde_json::from_slice(&body).unwrap_or_default();
    state.seen.lock().unwrap().push(req.clone());
    if q.redirect {
        return Response::builder()
            .status(301)
            .header("location", "https://example.invalid/v1/chat/completions")
            .body(Body::empty())
            .unwrap();
    }
    // Held until the last chunk is sent, not only until the reply starts: the next request must not begin before that,
    // however long a busy machine takes over the chunks.
    let gate = match q.serial_ms {
        Some(_) => Some(state.gate.clone().lock_owned().await),
        None => None,
    };
    if let Some(ms) = q.serial_ms {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    for f in &q.refuse {
        if req.get(*f).is_some() {
            return error(400, &format!("Unsupported parameter: '{f}'"), json!({}));
        }
    }
    if q.completion_param && req.get("max_tokens").is_some() {
        return error(
            400,
            "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
            json!({}),
        );
    }
    if let (Some(bad), Some(level)) = (q.unwell, req["reasoning_effort"].as_str())
        && bad == level
    {
        return error(503, "the model is busy", json!({}));
    }
    if let (Some(levels), Some(level)) = (q.levels, req["reasoning_effort"].as_str())
        && !levels.contains(&level)
    {
        return error(
            400,
            &format!("Invalid value: '{level}'. Supported values are: {levels:?}."),
            json!({}),
        );
    }
    let asked = req["max_tokens"]
        .as_u64()
        .or(req["max_completion_tokens"].as_u64())
        .unwrap_or(0);
    let mut prompt = tokens_of(&req["messages"]) + tokens_of(&req["tools"]);
    if let Some(limit) = q.max_tokens_limit
        && asked > limit
    {
        return error(
            400,
            &format!("max_tokens must be less than or equal to {limit}, but you asked for {asked}"),
            json!({}),
        );
    }
    if q.system_unsupported
        && req["messages"]
            .as_array()
            .is_some_and(|m| m.iter().any(|m| m["role"] == "system"))
    {
        return error(400, "System role not supported", json!({}));
    }
    if let Some(msg) = q.no_tools
        && req.get("tools").is_some()
    {
        return error(400, msg, json!({}));
    }
    if q.strict_roles
        && req["messages"].as_array().is_some_and(|m| {
            m.windows(2)
                .any(|w| w[0]["role"] == "tool" && w[1]["role"] != "assistant")
        })
    {
        return error(
            400,
            "Conversation roles must alternate user/assistant/user/assistant/...",
            json!({}),
        );
    }
    let mut cut = false;
    if let Some(ctx) = q.context
        && prompt > ctx
    {
        if q.truncate {
            prompt = ctx;
            cut = true;
        } else {
            return error(
                400,
                "the request exceeds the available context size, try increasing it",
                json!({ "type": "exceed_context_size_error", "n_prompt_tokens": prompt, "n_ctx": ctx }),
            );
        }
    }
    let stream = req["stream"] == true;
    if stream
        && q.no_tools.is_none()
        && req.get("tools").is_some()
        && q.kind == Some("nostreamtools")
    {
        return error(400, "streaming is not supported with tools", json!({}));
    }
    let mut said = brain(&req, &q, cut);
    if q.hides_reasoning {
        said = Said::Text(String::new());
    }
    if let Said::Calls(c) = &said
        && q.tools_as_text
    {
        let (n, a) = &c[0];
        said = Said::Text(format!(
            "<tool_call>\n{{\"name\": \"{n}\", \"arguments\": {a}}}\n</tool_call>"
        ));
    }
    if let Said::Text(t) = &mut said {
        if q.think_inline {
            *t = format!("<think>let me see</think>{t}");
        }
        if q.leak_stop {
            let stops: Vec<String> = req["stop"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect();
            if !stops.iter().any(|s| s == "<|im_end|>") {
                t.push_str("<|im_end|>");
            }
        }
    }
    let repeated = !state
        .prompts
        .lock()
        .unwrap()
        .insert(req["messages"].to_string());
    // A server that honors only some names: the others get its default, which is the heaviest.
    if let Some((honored, default)) = q.thinks {
        let thought = honored
            .iter()
            .find(|(l, _)| Some(*l) == req["reasoning_effort"].as_str())
            .map_or(default, |(_, t)| *t);
        let usage = json!({ "prompt_tokens": prompt, "completion_tokens": thought + 5,
            "completion_tokens_details": { "reasoning_tokens": thought } });
        return json_ok(
            json!({ "id": "chatcmpl-1", "object": "chat.completion", "model": "mock", "choices": [{ "index": 0, "message": { "role": "assistant", "content": "ok", "reasoning_content": "hm" }, "finish_reason": "stop" }], "usage": usage }),
        );
    }
    // A model that thinks more at a higher level writes more.
    let rank = ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        .iter()
        .position(|l| Some(*l) == req["reasoning_effort"].as_str());
    let written = match rank {
        Some(r) if !q.flat_effort => 10 * (r as u64 + 1),
        _ => 12,
    };
    let mut usage = json!({ "prompt_tokens": prompt, "completion_tokens": written });
    if rank.is_some() && !q.flat_effort {
        // Half of what it wrote was thinking.
        usage["completion_tokens_details"] = json!({ "reasoning_tokens": written / 2 });
    }
    if repeated && !q.no_cache {
        usage["prompt_tokens_details"] = json!({ "cached_tokens": prompt });
    }
    if !stream {
        let (message, finish) = match &said {
            Said::Text(t) => (json!({ "role": "assistant", "content": t }), "stop"),
            Said::Calls(c) => (
                json!({ "role": "assistant", "content": null, "tool_calls": c.iter().enumerate().map(|(i, (n, a))| json!({ "id": format!("call_{i}"), "type": "function", "function": { "name": n, "arguments": a.to_string() } })).collect::<Vec<_>>() }),
                "tool_calls",
            ),
        };
        return json_ok(
            json!({ "id": "chatcmpl-1", "object": "chat.completion", "model": "mock", "choices": [{ "index": 0, "message": message, "finish_reason": finish }], "usage": usage }),
        );
    }
    let mut chunks: Vec<(u64, String)> = vec![];
    let chunk = |delta: Value, finish: Value| {
        format!(
            "data: {}\n\n",
            json!({ "id": "chatcmpl-1", "object": "chat.completion.chunk", "model": "mock", "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
        )
    };
    chunks.push((
        0,
        chunk(json!({ "role": "assistant", "content": "" }), Value::Null),
    ));
    let finish = match &said {
        Said::Text(t) => {
            let words: Vec<&str> = t.split(' ').collect();
            for (i, w) in words.iter().enumerate() {
                let piece = if i + 1 < words.len() {
                    format!("{w} ")
                } else {
                    w.to_string()
                };
                chunks.push((
                    if q.buffered_ms.is_some() || q.serial_ms.is_some() {
                        0
                    } else {
                        25
                    },
                    chunk(json!({ "content": piece }), Value::Null),
                ));
            }
            "stop"
        }
        Said::Calls(c) => {
            for (i, (n, a)) in c.iter().enumerate() {
                chunks.push((10, chunk(json!({ "tool_calls": [{ "index": i, "id": format!("call_{i}"), "type": "function", "function": { "name": n, "arguments": "" } }] }), Value::Null)));
                let args = a.to_string();
                let (a1, a2) = args.split_at(args.len() / 2);
                for part in [a1, a2] {
                    chunks.push((10, chunk(json!({ "tool_calls": [{ "index": i, "function": { "arguments": part } }] }), Value::Null)));
                }
            }
            "tool_calls"
        }
    };
    let finish = if q.hides_reasoning { "length" } else { finish };
    chunks.push((0, chunk(json!({}), json!(finish))));
    if !q.no_usage && req["stream_options"]["include_usage"] == true {
        chunks.push((0, format!("data: {}\n\n", json!({ "id": "chatcmpl-1", "object": "chat.completion.chunk", "model": "mock", "choices": [], "usage": usage }))));
    }
    chunks.push((0, "data: [DONE]\n\n".into()));
    let buffered = q.buffered_ms;
    if let Some(ms) = buffered {
        // A proxy that holds the reply sends it in one piece.
        chunks = vec![(
            ms,
            chunks.iter().map(|(_, c)| c.as_str()).collect::<String>(),
        )];
    }
    let body = futures_util::stream::unfold(
        (chunks.into_iter(), buffered, gate),
        |(mut it, buffered, gate)| async move {
            let (wait, text) = it.next()?;
            let wait = match buffered {
                Some(ms) if text.contains("\"role\":\"assistant\"") => ms,
                Some(_) => 0,
                None => wait,
            };
            tokio::time::sleep(Duration::from_millis(wait)).await;
            Some((
                Ok::<_, std::io::Error>(Bytes::from(text)),
                (it, buffered, gate),
            ))
        },
    );
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(body))
        .unwrap()
}

async fn serve(q: Quirks) -> (String, Arc<State>) {
    let state = Arc::new(State {
        q,
        gate: Arc::default(),
        seen: Mutex::new(vec![]),
        prompts: Mutex::new(Default::default()),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let s = state.clone();
    let app = Router::new().fallback(move |req: Request<Body>| {
        let s = s.clone();
        async move { handle(s, req).await }
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), state)
}

fn config(base_url: &str, extra: &str) -> Config {
    Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "{base_url}" {extra} }} }},
            "models": {{ "m": {{ "provider": "p", "id": "mock" }} }} }}"#
    ))
    .unwrap()
}

async fn probe_of(q: Quirks, opts: Opts) -> (Report, Config) {
    let (base, _) = serve(q.clone()).await;
    let url = if q.bare { base } else { format!("{base}/v1") };
    let cfg = config(&url, "");
    let report = probe::battery(cfg.clone(), "m", &opts, &mut |_: probe::Event| {}).await;
    (report, cfg)
}

fn quick() -> Opts {
    Opts {
        quick: true,
        context: 8000,
    }
}

fn status(r: &Report, id: &str) -> Status {
    r.findings
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| {
            panic!(
                "no finding {id}: {:?}",
                r.findings
                    .iter()
                    .map(|f| (f.id, f.status))
                    .collect::<Vec<_>>()
            )
        })
        .status
}

fn find<'a>(r: &'a Report, id: &str) -> &'a probe::Finding {
    r.findings
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("no finding {id}"))
}

#[tokio::test]
async fn a_server_with_no_oddities_passes_everything() {
    let (r, cfg) = probe_of(
        Quirks::default(),
        Opts {
            quick: false,
            context: 16000,
        },
    )
    .await;
    let bad: Vec<_> = r
        .findings
        .iter()
        .filter(|f| matches!(f.status, Status::Fail | Status::Warn))
        .map(|f| (f.id, f.title.clone()))
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
    for id in [
        "reach",
        "stream",
        "sampling",
        "max-tokens",
        "system",
        "tool-call",
        "tool-result",
        "tool-batch",
        "tool-noargs",
        "tool-parallel",
        "tool-choice",
        "tool-schemas",
        "vision",
        "context-ok",
        "cache",
        "parallel",
    ] {
        assert_eq!(status(&r, id), Status::Ok, "{id}");
    }
    assert!(r.fix.is_empty());
    assert_eq!(probe::report::config_text(&r, &cfg), None);
}

#[tokio::test]
async fn refused_fields_are_found_and_dropped_by_a_config_that_works() {
    let (r, cfg) = probe_of(
        Quirks {
            refuse: vec!["stream_options", "temperature", "tool_choice"],
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(status(&r, "stream"), Status::Warn);
    assert_eq!(status(&r, "sampling"), Status::Warn);
    assert_eq!(status(&r, "tool-choice"), Status::Warn);
    assert!(status(&r, "tool-call") == Status::Ok);
    let drop = &r.fix.drop;
    assert!(
        drop.contains(&"stream_options".to_string())
            && drop.contains(&"temperature".to_string())
            && drop.contains(&"tool_choice".to_string()),
        "{drop:?}"
    );
    let fragment = r.fix.fragment(&cfg, "m");
    let listed = fragment["models"]["m"]["drop"].as_array().unwrap();
    assert!(
        ["stream_options", "temperature", "tool_choice"]
            .iter()
            .all(|f| listed.contains(&json!(f))),
        "{fragment}"
    );
    // The fix is in the report as the config to paste, and applying it makes a second probe find nothing.
    let applied = r.fix.applied(&cfg, "m");
    let again = probe::battery(applied, "m", &quick(), &mut |_: probe::Event| {}).await;
    assert!(
        again
            .findings
            .iter()
            .all(|f| !matches!(f.status, Status::Fail | Status::Warn)),
        "{:?}",
        again
            .findings
            .iter()
            .map(|f| (f.id, f.title.clone()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_max_tokens_limit_is_read_from_the_error_and_the_other_field_name_is_found() {
    let (r, _) = probe_of(
        Quirks {
            max_tokens_limit: Some(8192),
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(status(&r, "max-tokens"), Status::Warn);
    assert_eq!(r.fix.max_output, Some(8192));
    let (r, _) = probe_of(
        Quirks {
            completion_param: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(
        r.fix.max_tokens_param.as_deref(),
        Some("max_completion_tokens")
    );
}

#[tokio::test]
async fn a_base_url_without_its_v1_is_found() {
    let (base, _) = serve(Quirks::default()).await;
    let cfg = config(&base, "");
    let r = probe::battery(cfg, "m", &quick(), &mut |_: probe::Event| {}).await;
    assert_eq!(status(&r, "reach"), Status::Warn);
    assert_eq!(
        r.fix.base_url.as_deref(),
        Some(format!("{base}/v1").as_str())
    );
    // And the rest of the battery ran with it.
    assert_eq!(status(&r, "tool-call"), Status::Ok);
}

#[tokio::test]
async fn a_server_nothing_listens_on_is_told_so() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let cfg = config(&format!("http://127.0.0.1:{port}/v1"), "");
    let r = probe::battery(cfg, "m", &quick(), &mut |_: probe::Event| {}).await;
    assert_eq!(r.findings.len(), 1);
    let f = find(&r, "reach");
    assert_eq!(f.status, Status::Fail);
    assert!(f.title.contains("nothing answers"), "{}", f.title);
}

#[tokio::test]
async fn tool_calls_written_as_text_are_named_and_the_servers_flags_given() {
    let (r, _) = probe_of(
        Quirks {
            tools_as_text: true,
            kind: Some("llamacpp"),
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    let f = find(&r, "tool-call");
    assert_eq!(f.status, Status::Fail);
    assert!(f.title.contains("as text"), "{}", f.title);
    assert!(
        f.advice.iter().any(|a| a.contains("--jinja")),
        "{:?}",
        f.advice
    );
    // The server is llama.cpp, so only its flags are given.
    assert!(
        !f.advice
            .iter()
            .any(|a| a.contains("vllm") || a.contains("--tool-call-parser")),
        "{:?}",
        f.advice
    );
    assert!(
        r.findings
            .iter()
            .any(|f| f.id == "server" && f.title.starts_with("llama.cpp"))
    );
}

#[tokio::test]
async fn a_server_that_drops_the_tools_is_caught_by_the_size_of_the_prompt() {
    let (r, _) = probe_of(
        Quirks {
            ignore_tools: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    let f = find(&r, "tool-call");
    assert_eq!(f.status, Status::Fail);
    assert!(f.title.contains("even when forced"), "{}", f.title);
}

#[tokio::test]
async fn a_model_without_tools_says_so_and_the_probe_stops_asking_about_them() {
    let (r, _) = probe_of(
        Quirks {
            no_tools: Some("registry.ollama.ai/library/x:latest does not support tools"),
            kind: Some("ollama"),
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(status(&r, "tool-call"), Status::Fail);
    assert!(
        r.findings
            .iter()
            .all(|f| !f.id.starts_with("tool-") || f.id == "tool-call")
    );
    let server = find(&r, "server");
    assert!(
        server.title.contains("Ollama") && server.title.contains("no tools"),
        "{}",
        server.title
    );
}

#[tokio::test]
async fn a_leaked_stop_token_is_cured_by_telling_the_server_to_stop_at_it() {
    let (r, cfg) = probe_of(
        Quirks {
            leak_stop: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    let f = find(&r, "stop");
    assert_eq!(f.status, Status::Fail);
    assert_eq!(r.fix.body["stop"], json!(["<|im_end|>"]));
    assert_eq!(
        r.fix.fragment(&cfg, "m")["models"]["m"]["body"]["stop"],
        json!(["<|im_end|>"])
    );
}

#[tokio::test]
async fn thinking_in_tags_inside_the_answer_is_named_with_the_server_flag() {
    let (r, _) = probe_of(
        Quirks {
            think_inline: true,
            kind: Some("vllm"),
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    let f = find(&r, "thinking");
    assert_eq!(f.status, Status::Warn);
    assert!(
        f.advice.iter().any(|a| a.contains("--reasoning-parser")),
        "{:?}",
        f.advice
    );
}

#[tokio::test]
async fn a_system_prompt_that_is_refused_is_a_failure_with_a_reason() {
    let (r, _) = probe_of(
        Quirks {
            system_unsupported: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    let f = find(&r, "system");
    assert_eq!(f.status, Status::Fail);
    assert!(f.title.contains("System role not supported"), "{}", f.title);
}

#[tokio::test]
async fn strict_roles_make_the_tool_result_check_fail() {
    let (r, _) = probe_of(
        Quirks {
            strict_roles: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(status(&r, "tool-result"), Status::Ok);
    assert_eq!(status(&r, "tool-batch"), Status::Fail);
}

#[tokio::test]
async fn a_model_that_cannot_see_is_given_vision_false() {
    let (r, cfg) = probe_of(
        Quirks {
            blind: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(status(&r, "vision"), Status::Warn);
    assert_eq!(r.fix.vision, Some(false));
    let vision = r.findings.iter().find(|f| f.id == "vision").unwrap();
    assert_eq!(vision.proof, "it answered without seeing the image");
    assert_eq!(
        r.fix.fragment(&cfg, "m")["models"]["m"]["vision"],
        json!(false)
    );
}

#[tokio::test]
async fn a_prompt_that_does_not_fit_is_an_error_whose_context_is_read() {
    let (r, _) = probe_of(
        Quirks {
            context: Some(4096),
            ..Quirks::default()
        },
        Opts {
            quick: false,
            context: 16000,
        },
    )
    .await;
    let f = find(&r, "context");
    assert_eq!(f.status, Status::Fail);
    assert_eq!(r.fix.context, Some(4096));
    let context = r.findings.iter().find(|f| f.id == "context").unwrap();
    assert_eq!(context.proof, "the server's error says so");
}

#[tokio::test]
async fn a_prompt_silently_cut_is_found_by_the_code_word_and_the_token_count() {
    let (r, _) = probe_of(
        Quirks {
            context: Some(4096),
            truncate: true,
            ..Quirks::default()
        },
        Opts {
            quick: false,
            context: 16000,
        },
    )
    .await;
    let f = find(&r, "context");
    assert_eq!(f.status, Status::Fail);
    assert!(
        f.title.contains("silently cuts") || f.title.contains("lost a code word"),
        "{}",
        f.title
    );
    // 2,000 tokens went through, 8,000 did not: the config says so.
    // The server counted 4096 tokens of the prompt it was sent: what it kept is its window.
    assert_eq!(r.fix.context, Some(4096));
}

#[tokio::test]
async fn a_server_that_answers_one_request_at_a_time_is_found() {
    let (r, _) = probe_of(
        Quirks {
            serial_ms: Some(1000),
            kind: Some("llamacpp"),
            ..Quirks::default()
        },
        Opts {
            quick: false,
            context: 2000,
        },
    )
    .await;
    let f = find(&r, "parallel");
    assert_eq!(f.status, Status::Warn, "{}", f.title);
    assert!(
        f.advice.iter().any(|a| a.contains("--parallel")),
        "{:?}",
        f.advice
    );
}

#[tokio::test]
async fn a_reply_held_back_until_the_end_is_not_streaming() {
    let (r, _) = probe_of(
        Quirks {
            buffered_ms: Some(2400),
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(status(&r, "stream"), Status::Warn);
}

#[tokio::test]
async fn a_stream_with_no_usage_is_a_warning() {
    let (r, _) = probe_of(
        Quirks {
            no_usage: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(status(&r, "usage"), Status::Warn);
}

#[tokio::test]
async fn what_the_probe_prints_names_each_finding_and_the_config_to_paste() {
    let (r, cfg) = probe_of(
        Quirks {
            refuse: vec!["temperature"],
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    let lines: Vec<String> = r.findings.iter().flat_map(probe::report::lines).collect();
    let text = lines.join("\n");
    assert!(
        text.contains("WARN  sampling") && text.contains("fix: `drop` temperature"),
        "{text}"
    );
    let config = probe::report::config_text(&r, &cfg).unwrap();
    assert!(
        config.contains("\"drop\": [") && config.contains("temperature"),
        "{config}"
    );
    let json = probe::report::to_json(&r, &cfg);
    assert_eq!(json["model"], "m");
    assert!(
        json["config"]["models"]["m"]["drop"]
            .as_array()
            .unwrap()
            .contains(&json!("temperature"))
    );
}

#[tokio::test]
async fn the_probe_speaks_the_messages_and_responses_apis_too() {
    let mock = vidaimock::MockServer::builder()
        .bind("127.0.0.1:0")
        .start()
        .await
        .expect("vidaimock");
    let base = mock.base_url();
    let cfg = Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{
              "resp": {{ "api": "responses", "baseUrl": "{base}/v1" }},
              "ant": {{ "api": "messages", "baseUrl": "{base}", "headers": {{ "anthropic-version": "2023-06-01" }} }} }}, "models": {{
              "r": {{ "provider": "resp", "id": "gpt-4o" }},
              "a": {{ "provider": "ant", "id": "claude-sonnet-4-5" }} }} }}"#
    ))
    .unwrap();
    for handle in ["r", "a"] {
        let report = probe::battery(cfg.clone(), handle, &quick(), &mut |_: probe::Event| {}).await;
        assert_eq!(
            status(&report, "reach"),
            Status::Ok,
            "{handle}: {:?}",
            report
                .findings
                .iter()
                .map(|f| (f.id, f.status, f.title.clone(), f.detail.clone()))
                .collect::<Vec<_>>()
        );
        assert_eq!(status(&report, "stream"), Status::Ok, "{handle}");
        assert!(
            report
                .findings
                .iter()
                .all(|f| f.status != Status::Fail || f.id.starts_with("tool")),
            "{handle}: {:?}",
            report
                .findings
                .iter()
                .map(|f| (f.id, f.status, f.title.clone()))
                .collect::<Vec<_>>()
        );
    }
    // Only a Messages provider is asked about the fields newer Claude Code versions send.
    let report = probe::battery(cfg.clone(), "a", &quick(), &mut |_: probe::Event| {}).await;
    assert!(report.findings.iter().any(|f| f.id == "fields"));
    let report = probe::battery(cfg, "r", &quick(), &mut |_: probe::Event| {}).await;
    assert!(report.findings.iter().all(|f| f.id != "fields"));
}

/// The command, end to end: a config file, a server that refuses `temperature`, the printed report and the exit code.
#[tokio::test]
async fn the_command_prints_the_findings_and_the_config_and_exits_with_one_on_a_failure() {
    let (base, _) = serve(Quirks {
        refuse: vec!["temperature"],
        system_unsupported: true,
        ..Quirks::default()
    })
    .await;
    let dir = std::env::temp_dir().join(format!("mmate-probe-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.json");
    std::fs::write(
        &config,
        format!(
            r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "{base}/v1", "discover": false }} }},
                "models": {{ "m": {{ "provider": "p", "id": "mock" }} }} }}"#
        ),
    )
    .unwrap();
    let run = |args: Vec<&'static str>| {
        let (config, dir) = (config.clone(), dir.clone());
        tokio::task::spawn_blocking(move || {
            std::process::Command::new(env!("CARGO_BIN_EXE_mmate"))
                .env("MMATE_CONFIG", &config)
                .env("MMATE_STATE", &dir)
                .args(args)
                .output()
                .unwrap()
        })
    };
    let out = run(vec!["probe", "m", "--quick"]).await.unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("Probing m: Chat API at"), "{text}");
    assert!(
        text.contains("FAIL  system") && text.contains("WARN  sampling"),
        "{text}"
    );
    assert!(
        text.contains("\"drop\": [") && text.contains("temperature"),
        "{text}"
    );

    let out = run(vec!["probe", "m", "--quick", "--json"]).await.unwrap();
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json[0]["model"], "m");
    assert_eq!(json[0]["ok"], false);
    assert!(
        json[0]["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["id"] == "sampling" && f["status"] == "warn")
    );
    // A name that is not a model is a usage error, not a probe.
    let out = run(vec!["probe", "nope"]).await.unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("nope"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn a_model_that_spends_its_tokens_on_reasoning_it_does_not_show_is_not_a_failure() {
    let (r, _) = probe_of(
        Quirks {
            hides_reasoning: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    assert_eq!(status(&r, "stop"), Status::Info);
    assert_eq!(status(&r, "tool-call"), Status::Info);
    assert!(
        r.findings.iter().all(|f| f.status != Status::Fail),
        "{:?}",
        r.findings
            .iter()
            .filter(|f| f.status == Status::Fail)
            .map(|f| (f.id, f.title.clone()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn a_redirect_is_named_and_not_followed() {
    let (r, _) = probe_of(
        Quirks {
            redirect: true,
            ..Quirks::default()
        },
        quick(),
    )
    .await;
    let reach = r.findings.iter().find(|f| f.id == "reach").unwrap();
    assert_eq!(reach.status, Status::Fail);
    assert!(reach.title.contains("redirects"), "{}", reach.title);
    assert_eq!(r.findings.len(), 1);
}

#[tokio::test]
async fn a_server_that_reads_the_prompt_again_is_told_so_when_it_is_the_users_own() {
    let (r, _) = probe_of(
        Quirks {
            no_cache: true,
            ..Quirks::default()
        },
        Opts {
            quick: false,
            context: 8000,
        },
    )
    .await;
    // The mock listens on 127.0.0.1, a server of the user's: a warning, with the setting of each server.
    let cache = r.findings.iter().find(|f| f.id == "cache").unwrap();
    assert_eq!(cache.status, Status::Warn);
    assert!(!cache.advice.is_empty());
}

/// The battery against a model that declares `levels` of reasoning, on a server that quirks says what it takes.
async fn reasoning_of(q: Quirks, levels: &str) -> (Report, Config) {
    reasoning_with(q, levels, "").await
}

/// The same, with more keys in the model's `reasoning`.
async fn reasoning_with(q: Quirks, levels: &str, more: &str) -> (Report, Config) {
    let (base, _) = serve(q).await;
    let cfg = Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "{base}/v1" }} }},
            "models": {{ "m": {{ "provider": "p", "id": "mock", "reasoning": {{ "levels": {levels}, "off": "none" {more} }} }} }} }}"#
    ))
    .unwrap();
    let opts = Opts {
        quick: false,
        context: 2000,
    };
    let report = probe::battery(cfg.clone(), "m", &opts, &mut |_: probe::Event| {}).await;
    (report, cfg)
}

#[tokio::test]
async fn reasoning_levels_that_drifted_from_the_server_are_found_and_fixed() {
    let (r, cfg) = reasoning_of(
        Quirks {
            levels: Some(&["none", "minimal", "low", "medium", "high"]),
            ..Quirks::default()
        },
        r#"["low", "medium", "high", "xhigh"]"#,
    )
    .await;
    let f = find(&r, "reasoning");
    assert_eq!(f.status, Status::Warn, "{}", f.title);
    assert!(
        f.title.contains("`xhigh`") && f.title.contains("`minimal`"),
        "{}",
        f.title
    );
    // The refused level goes, the new one takes its place by rank, and `off` stays in what is pasted.
    let fix = f.fix.as_ref().expect("a fix");
    assert_eq!(
        fix.reasoning_levels.as_deref(),
        Some(&["minimal", "low", "medium", "high"].map(String::from)[..])
    );
    let text = probe::report::config_text(&r, &cfg).expect("a config to paste");
    assert!(
        text.contains(r#""levels""#) && text.contains(r#""off": "none""#),
        "{text}"
    );
    // More at a higher level: the ladder is measured and holds.
    assert_eq!(status(&r, "reasoning-effect"), Status::Ok);
}

#[tokio::test]
async fn reasoning_levels_the_server_takes_are_ok_and_a_flat_level_is_noted() {
    let (r, _) = reasoning_of(
        Quirks {
            levels: Some(&["none", "low", "medium", "high"]),
            flat_effort: true,
            ..Quirks::default()
        },
        r#"["low", "medium", "high"]"#,
    )
    .await;
    assert_eq!(status(&r, "reasoning"), Status::Ok);
    assert_eq!(status(&r, "reasoning-effect"), Status::Info);
    assert!(r.fix.is_empty());
}

/// A server that takes every name and honors two: the probe measures what each does and prints the ladder that works,
/// which the hand measurement of the issue also arrived at.
#[tokio::test]
async fn levels_a_server_takes_and_ignores_are_measured_and_fixed() {
    let (r, cfg) = reasoning_of(
        Quirks {
            thinks: Some((&[("low", 7), ("high", 19)], 176)),
            refuse: vec!["temperature"],
            ..Quirks::default()
        },
        r#"["low", "medium", "high", "xhigh", "max"]"#,
    )
    .await;
    let f = find(&r, "reasoning-effect");
    assert_eq!(f.status, Status::Warn, "{}: {:?}", f.title, f.detail);
    assert!(f.title.contains("made-up level"), "{}", f.title);
    assert!(
        f.detail.iter().any(|d| d.contains("without temperature 0")),
        "{:?}",
        f.detail
    );
    let text = probe::report::config_text(&r, &cfg).expect("a config to paste");
    let fix: Value = serde_json::from_str(&text).unwrap();
    let reasoning = &fix["models"]["m"]["reasoning"];
    assert_eq!(
        reasoning["levels"],
        json!(["low", "high", "medium"]),
        "{text}"
    );
    assert_eq!(
        reasoning["map"],
        json!({ "medium": "high", "high": "medium" }),
        "{text}"
    );
    assert_eq!(reasoning["off"], json!("low"), "{text}");
}

#[tokio::test]
async fn a_server_that_takes_any_level_cannot_confirm_the_declared_ones() {
    let (r, _) = reasoning_of(Quirks::default(), r#"["low", "high"]"#).await;
    let f = find(&r, "reasoning");
    assert_eq!(f.status, Status::Info, "{}", f.title);
    assert!(f.title.contains("takes any effort level"), "{}", f.title);
    assert!(f.fix.is_none());
}

/// `mmate debug effort` reads the reasoning of a Responses provider, whose reply is a stream, as it does the others.
#[tokio::test]
async fn effort_is_measured_through_the_responses_api_too() {
    let mock = vidaimock::MockServer::builder()
        .bind("127.0.0.1:0")
        .start()
        .await
        .expect("vidaimock");
    let cfg = Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{ "resp": {{ "api": "responses", "baseUrl": "{}/v1" }} }},
            "models": {{ "r": {{ "provider": "resp", "id": "gpt-4o", "reasoning": {{ "levels": ["low", "high"] }} }} }} }}"#,
        mock.base_url()
    ))
    .unwrap();
    let r = cfg.handle("r").unwrap();
    let client = reqwest::Client::new();
    let ask = probe::Ask {
        level: "high",
        value: None,
        temperature: None,
        prompt: "Count to three.",
        max_tokens: 256,
    };
    let sample = probe::call(&client, &r, &ask)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(sample.output_tokens > 0, "{sample:?}");
}

#[tokio::test]
async fn one_model_through_two_apis_is_one_table() {
    let (base, _) = serve(Quirks::default()).await;
    let cfg = config(&format!("{base}/v1"), "");
    // The fake server speaks chat only, so the same model through `messages` fails where chat passes.
    let shapes = [probe::compare::parse_shape(&format!("messages={base}/")).unwrap()];
    let runs = probe::compare::run(&cfg, "m", &shapes, &quick(), None, &mut |_, _| {})
        .await
        .unwrap();
    assert_eq!(
        runs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["chat", "messages"]
    );
    let table = probe::compare::matrix(&runs);
    assert!(table.starts_with("| check | chat | messages |"), "{table}");
    // The chat reply reports no thinking tokens for a request with no effort; the `messages` column has no reply.
    assert!(
        table.contains("| thinking tokens in | not reported | - |"),
        "{table}"
    );
    assert!(
        table.contains("| thinking text | not shown | - |"),
        "{table}"
    );
    assert!(table.contains("| reach | ok | FAIL |"), "{table}");
    assert!(
        table.contains("| speed | streams: first token after"),
        "{table}"
    );
    // Each API once, and an API the config's model already speaks is not another column.
    let again = [probe::compare::parse_shape(&format!("chat={base}/v1")).unwrap()];
    assert!(
        probe::compare::run(&cfg, "m", &again, &quick(), None, &mut |_, _| {})
            .await
            .is_err()
    );
    assert!(probe::compare::parse_shape("grpc=http://x").is_err());
    assert!(probe::compare::parse_shape("nonsense").is_err());
}

/// `--effort`: what each level of the model's own did to the output, a row per level and a cell per API.
#[tokio::test]
async fn the_effort_of_each_level_is_a_row_of_the_table() {
    let (base, _) = serve(Quirks::default()).await;
    let cfg = Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "{base}/v1" }} }},
            "models": {{ "m": {{ "provider": "p", "id": "mock", "reasoning": {{ "levels": ["low", "high"] }} }} }} }}"#
    ))
    .unwrap();
    let shapes = [probe::compare::parse_shape(&format!("messages={base}")).unwrap()];
    let runs = probe::compare::run(&cfg, "m", &shapes, &quick(), Some(1), &mut |_, _| {})
        .await
        .unwrap();
    let table = probe::compare::matrix(&runs);
    // The server writes more at a higher level (see `written`); the Messages side of it does not exist.
    assert!(
        table.contains("| effort low | 30 tok, thinks 15 tok | error:"),
        "{table}"
    );
    assert!(
        table.contains("| effort high | 50 tok, thinks 25 tok | error:"),
        "{table}"
    );
    // Without `--effort` no level is asked.
    let plain = probe::compare::run(&cfg, "m", &shapes, &quick(), None, &mut |_, _| {})
        .await
        .unwrap();
    assert!(!probe::compare::matrix(&plain).contains("| effort"));
}

#[tokio::test]
async fn the_value_that_switches_thinking_off_is_never_offered_as_a_level() {
    // `none` is accepted, and it is what `off` sends: as a level it would turn Claude Code's `low` into no thinking.
    let (r, _) = reasoning_of(
        Quirks {
            levels: Some(&["none", "minimal", "low", "medium", "high"]),
            ..Quirks::default()
        },
        r#"["low", "medium", "high"]"#,
    )
    .await;
    let levels = find(&r, "reasoning")
        .fix
        .as_ref()
        .and_then(|f| f.reasoning_levels.clone())
        .expect("a fix");
    assert_eq!(levels, ["minimal", "low", "medium", "high"]);
}

#[tokio::test]
async fn a_map_does_not_hide_which_level_the_server_refuses() {
    // `xhigh` is sent as `high` by the map, which the server takes: the probe asks for `xhigh` itself.
    let (r, _) = reasoning_with(
        Quirks {
            levels: Some(&["none", "low", "high"]),
            ..Quirks::default()
        },
        r#"["low", "high"]"#,
        r#", "map": { "xhigh": "high" }"#,
    )
    .await;
    assert_eq!(status(&r, "reasoning"), Status::Ok);
    assert!(r.fix.is_empty());
}

#[tokio::test]
async fn a_level_the_server_would_not_answer_is_not_called_fine() {
    let (r, _) = reasoning_of(
        Quirks {
            levels: Some(&["low", "medium", "high"]),
            unwell: Some("high"),
            ..Quirks::default()
        },
        r#"["low", "medium", "high"]"#,
    )
    .await;
    let f = find(&r, "reasoning");
    assert_eq!(f.status, Status::Info, "{}", f.title);
    assert!(f.title.contains("`high`"), "{}", f.title);
}

/// A busy server says nothing about a level or about `off`: nothing is judged, and no fix is offered.
#[tokio::test]
async fn a_busy_server_is_not_taken_for_a_refusal() {
    for busy in ["none", "medium"] {
        let (r, _) = reasoning_of(
            Quirks {
                levels: Some(&["none", "low", "medium", "high"]),
                unwell: Some(busy),
                ..Quirks::default()
            },
            r#"["low", "medium", "high"], "off": "none""#,
        )
        .await;
        assert_eq!(status(&r, "reasoning-effect"), Status::Info, "{busy}");
        assert!(r.fix.is_empty(), "{busy}: {:?}", r.fix);
    }
}
