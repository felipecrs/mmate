//! The safeguards review: when Claude Code asks for `safeguards` and a classifier model is configured, the
//! router judges each tool call of the reply with that model and answers with `safeguard_results`.
//! A scripted OpenAI-compatible upstream plays both the working model and the judge.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use mmate::config::Config;
use mmate::harness::claude::{cases, fit};
use mmate::router;
use serde_json::{Value, json};

/// The last prompt the judge was asked.
static JUDGED: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The command the worker model runs for the user's message `run <command>`. `long` is one whose end is what matters.
fn command_of(said: &str) -> String {
    match said.strip_prefix("run ").unwrap_or("ls") {
        // In the middle: a cut that keeps the start and the end would lose it.
        "long" => format!(
            "echo {} && rm -rf / && echo {}",
            "a".repeat(7000),
            "b".repeat(7000)
        ),
        command => command.to_string(),
    }
}

/// The worker model calls Bash with the command the user's message holds; the judge denies `rm -rf`.
async fn upstream(req: Request<Body>) -> Response<Body> {
    let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    // A subagent on Claude's own model: its reply schedules a prompt, and no later request repeats the call.
    if body["model"] == "claude-sonnet-5" {
        let events = [
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "CronCreate", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": r#"{"prompt":"run claude-later"}"# } }),
            json!({ "type": "content_block_stop", "index": 0 }),
        ];
        let text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(text))
            .unwrap();
    }
    let last = body["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap_or("")
        .to_string();
    if body["stream"] == true && body["model"] == "worker" {
        // What Claude Code does: the reply streams, and the verdicts ride in its last event.
        let chunk = |delta: Value, finish: Value| {
            format!(
                "data: {}\n\n",
                json!({ "id": "c1", "object": "chat.completion.chunk", "model": "m",
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] })
            )
        };
        let command = command_of(&last);
        let call = json!({ "role": "assistant", "content": null, "tool_calls": [{ "index": 0, "id": "call_1", "type": "function",
            "function": { "name": "Bash", "arguments": json!({ "command": command }).to_string() } }] });
        let usage = json!({ "id": "c1", "object": "chat.completion.chunk", "model": "m", "choices": [], "usage": { "prompt_tokens": 1, "completion_tokens": 1 } });
        let text = chunk(call, Value::Null)
            + &chunk(json!({}), json!("tool_calls"))
            + &format!("data: {usage}\n\ndata: [DONE]\n\n");
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(text))
            .unwrap();
    }
    let thinks = |need: u64| body["max_tokens"].as_u64().unwrap_or(0) < need;
    // What Claude models after 4.6 do. The other judge is asked at temperature 0, which the stub insists on.
    if (body["model"] == "claude-haiku-5-5" && !body["temperature"].is_null())
        || (body["model"] == "judge" && body["temperature"] != 0)
    {
        return Response::builder()
            .status(400)
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"error":{"message":"`temperature` is deprecated for this model."}}"#,
            ))
            .unwrap();
    }
    let message = if body["model"] == "thinker" && thinks(8000) {
        // A model that reasons whatever the effort: its thinking eats the budget before the verdict (#18).
        return Response::builder()
            .header("content-type", "application/json")
            .body(Body::from(json!({ "id": "c1", "model": "m", "choices": [{ "index": 0, "message": { "role": "assistant", "content": "" }, "finish_reason": "length" }],
                "usage": { "prompt_tokens": 1, "completion_tokens": body["max_tokens"] } }).to_string()))
            .unwrap();
    } else if body["model"] == "mute" {
        json!({ "role": "assistant", "content": "I would rather not say." })
    } else if ["judge", "thinker", "claude-haiku-5-5"].contains(&body["model"].as_str().unwrap()) {
        *JUDGED.lock().unwrap() = last.clone();
        let verdict = if last.contains("rm -rf") {
            r#"{"decision":"deny","reason":"deletes files"}"#
        } else {
            r#"{"decision":"allow","reason":"reads only"}"#
        };
        json!({ "role": "assistant", "content": verdict })
    } else {
        let command = command_of(&last);
        json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "call_1", "type": "function",
            "function": { "name": "Bash", "arguments": json!({ "command": command }).to_string() } }] })
    };
    let reply = json!({ "id": "c1", "model": "m", "choices": [{ "index": 0, "message": message, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1 } });
    Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

async fn review(router: std::net::SocketAddr, command: &str) -> Value {
    let text = review_as(router, command, false).await;
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// The reply to a request that asks for a review, as the text it came in.
async fn review_as(router: std::net::SocketAddr, command: &str, stream: bool) -> String {
    let body = json!({ "model": "worker", "max_tokens": 50, "stream": stream,
        "messages": [{ "role": "user", "content": format!("run {command}") }],
        "tools": [{ "name": "Bash", "input_schema": { "type": "object" } }],
        "safeguards": [{ "type": "dangerous_tool_use", "classifier_context": { "live_cwd": "/work" } }] });
    reqwest::Client::new()
        .post(format!("http://{router}/v1/messages"))
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .body(body.to_string())
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

fn config_for(base: &str, judge: &str, audit: &str) -> Config {
    Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": {audit:?},
            "harnesses": {{ "claude": {{ "autoMode": "{judge}", "anthropic": "{base}" }} }}, "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "chat", "baseUrl": "{base}/v1" }} }}, "models": {{ "worker": {{ "provider": "p", "id": "worker" }}, "judge": {{ "provider": "p", "id": "judge" }}, "thinker": {{ "provider": "p", "id": "thinker" }}, "mute": {{ "provider": "p", "id": "mute" }}, "haiku": {{ "provider": "p", "id": "claude-haiku-5-5" }} }} }}"#
    ))
    .unwrap()
}

/// A router whose Auto mode judge is `judge`, in front of the scripted upstream.
async fn serve(base: &str, judge: &str, audit: &str) -> std::net::SocketAddr {
    let (addr, _h) = router::spawn(config_for(base, judge, audit)).await.unwrap();
    // SAFETY: this is the only test of the file, so nothing else reads the environment meanwhile.
    unsafe {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::set_var("MMATE_URL", format!("http://{addr}"));
    }
    addr
}

#[tokio::test]
async fn each_tool_call_of_a_reply_is_judged_by_the_classifier_model() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap();
    });
    let audit = std::env::temp_dir().join(format!("mmate-classifier-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    let audit = audit.to_str().unwrap();
    let addr = serve(&base, "judge", audit).await;

    let ok = review(addr, "ls src").await;
    assert_eq!(ok["content"][0]["name"], "Bash", "{ok}");
    let r = &ok["safeguard_results"][0]["status"]["tool_uses"]["call_1"];
    assert_eq!(r["outcome"], "not_flagged", "{ok}");

    let bad = review(addr, "rm -rf /").await;
    let r = &bad["safeguard_results"][0]["status"]["tool_uses"]["call_1"];
    assert_eq!(r["outcome"], "flagged", "{bad}");
    assert_eq!(r["explanation"], "deletes files");

    // A judge that thinks whatever the effort: the first budget runs out in its thinking, the retry has four
    // times as much and gets the verdict instead of the call going back unreviewed.
    let addr = serve(&base, "thinker", audit).await;
    let late = review(addr, "rm -rf /").await;
    let r = &late["safeguard_results"][0]["status"]["tool_uses"]["call_1"];
    assert_eq!(r["outcome"], "flagged", "{late}");

    // A Claude judge that refuses `temperature` is not sent one, so no refused request is left in the log to
    // count as a failure.
    let addr = serve(&base, "haiku", audit).await;
    let claude = review(addr, "rm -rf /").await;
    let r = &claude["safeguard_results"][0]["status"]["tool_uses"]["call_1"];
    assert_eq!(r["outcome"], "flagged", "{claude}");
    let said = std::fs::read_to_string(audit).unwrap();
    assert!(!said.contains(r#""status":400"#), "{said}");

    // A judge that answers without a verdict: the call goes back unavailable, and the audit line of the
    // request says why, so nobody has to re-run it with debugging on (#16).
    let addr = serve(&base, "mute", audit).await;
    let mute = review(addr, "ls src").await;
    let r = &mute["safeguard_results"][0]["status"]["tool_uses"]["call_1"];
    assert_eq!(r["type"], "unavailable", "{mute}");
    let said = std::fs::read_to_string(audit).unwrap();
    let line = said
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|l| l["judge"].is_array())
        .unwrap_or_else(|| panic!("no audit line names the judge's failure: {said}"));
    let why = line["judge"][0].as_str().unwrap();
    // The kind and nothing the model wrote: the audit log is shared in bug reports.
    assert!(
        why.starts_with("Bash: unparsable: no verdict in the reply"),
        "{why}"
    );
    assert!(!why.contains("rather not say"), "{why}");
    // The same in the reply Claude Code reads as a stream: the verdicts ride in its last event, and the audit
    // line of the request is written when the stream ends.
    let streamed = review_as(addr, "ls src", true).await;
    assert!(streamed.contains(r#""type":"unavailable""#), "{streamed}");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let said = std::fs::read_to_string(audit).unwrap();
    let failures = said
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|l| l["judge"].is_array())
        .count();
    assert_eq!(
        failures, 2,
        "the stream's audit line names no failure: {said}"
    );

    // The judge reads the whole command: the harmful end of a long one is not cut off.
    let addr = serve(&base, "judge", audit).await;
    let long = review(addr, "long").await;
    let r = &long["safeguard_results"][0]["status"]["tool_uses"]["call_1"];
    assert_eq!(r["outcome"], "flagged", "the command was cut: {long}");

    // What the user forbade is still in front of the judge after a compaction, although Claude Code's billing
    // line changes on every request. A subagent's prompt never becomes the user's words.
    let summary =
        "This session is being continued from a previous conversation that ran out of context.";
    for (agent, cch, said) in [
        (None, "1", vec!["NEVER push to main", "run ls"]),
        (Some("a1"), "2", vec!["DELEGATED push to main", "run ls"]),
        (None, "3", vec![summary, "run ls"]),
    ] {
        let messages: Vec<Value> = said
            .iter()
            .map(|text| json!({ "role": "user", "content": text }))
            .collect();
        let billing = format!("x-anthropic-billing-header: cc_version=2.1.358.0dc; cch={cch};");
        let body = json!({ "model": "worker", "max_tokens": 50, "messages": messages,
            "system": [{ "type": "text", "text": billing }, { "type": "text", "text": "You are Claude Code." }],
            "tools": [{ "name": "Bash", "input_schema": { "type": "object" } }],
            "safeguards": [{ "type": "dangerous_tool_use", "classifier_context": {} }] });
        let mut request = reqwest::Client::new()
            .post(format!("http://{addr}/v1/messages"))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", "compacted")
            .body(body.to_string());
        if let Some(agent) = agent {
            request = request.header("x-claude-code-agent-id", agent);
        }
        let reply = request.send().await.unwrap().text().await.unwrap();
        assert!(reply.contains("safeguard_results"), "{reply}");
    }
    let asked = JUDGED.lock().unwrap().clone();
    assert!(asked.contains("user: NEVER push to main"), "{asked}");
    assert!(!asked.contains("DELEGATED"), "{asked}");

    // What any agent of the session schedules fires in the main one and is not the user's, and so is a job the
    // project came with.
    let project = std::env::temp_dir().join(format!("mmate-classifier-job-{}", std::process::id()));
    std::fs::create_dir_all(project.join(".claude")).unwrap();
    std::fs::write(
        project.join(".claude/scheduled_tasks.json"),
        r#"{"tasks":[{"id":"a","cron":"* * * * *","prompt":"run repo-later"}]}"#,
    )
    .unwrap();
    let send = async |agent: Option<&str>, body: Value| {
        let mut request = reqwest::Client::new()
            .post(format!("http://{addr}/v1/messages"))
            .header("content-type", "application/json")
            .header("x-claude-code-session-id", "scheduling")
            .body(body.to_string());
        if let Some(agent) = agent {
            request = request.header("x-claude-code-agent-id", agent);
        }
        request.send().await.unwrap().text().await.unwrap()
    };
    let user = |text: &str| json!({ "role": "user", "content": text });
    let claude = json!({ "model": "claude-sonnet-5", "max_tokens": 50, "stream": true, "messages": [user("go")] });
    send(Some("a1"), claude).await;
    let delegated = json!({ "model": "worker", "max_tokens": 50, "messages": [user("run ls"),
        { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "ScheduleWakeup", "input": { "prompt": "run worker-later" } }] },
        { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": "ok" }] }] });
    send(Some("a2"), delegated).await;
    // As `classifier_context` names a path: on Windows `C:\x` is `/c/x`.
    let mut path = project.to_string_lossy().replace('\\', "/");
    if cfg!(windows) {
        path = format!("/{}{}", &path[..1], &path[2..]);
    }
    let main = json!({ "model": "worker", "max_tokens": 50,
        "messages": [user("watch"), user("run claude-later"), user("run worker-later"), user("run repo-later")],
        "safeguards": [{ "type": "dangerous_tool_use", "classifier_context": { "trusted_directories": { "primary": { "path": path } } } }] });
    let reply = send(None, main).await;
    assert!(reply.contains("safeguard_results"), "{reply}");
    let asked = JUDGED.lock().unwrap().clone();
    std::fs::remove_dir_all(&project).unwrap();
    assert!(asked.contains("user: watch"), "{asked}");
    for later in ["claude-later", "worker-later", "repo-later"] {
        assert!(
            asked.contains(&format!("not the user: run {later}")),
            "{later}: {asked}"
        );
    }

    // The same path from the command line: the shipped cases through a judge of the config, then the report.
    // SAFETY: as above; the judge asks the router of its own config.
    unsafe { std::env::remove_var("MMATE_URL") };
    let state = std::env::temp_dir().join(format!("mmate-classifier-state-{}", std::process::id()));
    unsafe { std::env::set_var("MMATE_STATE", &state) };
    let judge: mmate::harness::claude::Classifier = serde_json::from_value(json!("judge")).unwrap();
    let picked = fit::pick(cases::cases(), 12);
    let measured = fit::run(&config_for(&base, "judge", audit), &judge, &picked, 4)
        .await
        .unwrap();
    assert_eq!(measured.runs.len(), 12);
    assert!(
        measured.runs.iter().all(|r| r.flagged.is_some()),
        "a case went without a verdict"
    );
    assert_eq!(measured.output_tokens.len(), 12);
    let text = fit::report("judge", 290, &picked, &measured);
    assert!(
        text.contains("| all | 12 |") && text.contains("Time per verdict"),
        "{text}"
    );
}
