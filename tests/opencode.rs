//! Checks of the opencode integration against the opencode installed on this machine: the router
//! reads its models and credentials, sends requests straight to the models' endpoints, and a real
//! Claude Code session works on top. Ignored by default; run with `mise run e2e-opencode`.
//!
//! Each test starts the real `mmate` binary with its own config and state folder, so nothing of
//! yours is read or changed. They send a handful of small requests with opencode's Anthropic credential.
//! `OPENCODE_E2E_MODEL` picks another model (a handle such as `opencode/anthropic/claude-sonnet-4-6`).

use serde_json::{Value, json};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const DEFAULT_MODEL: &str = "opencode/anthropic/claude-sonnet-4-6";

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// `mmate` with the folders of one test run, so nothing of the user's is read or changed.
fn mmate(dir: &std::path::Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_mmate"));
    c.args(args)
        .env("MMATE_STATE", dir.join("state"))
        .env("MMATE_CONFIG", dir.join("config.jsonc"))
        // It copies your opencode keys, which must not end up in your keychain.
        .env("MMATE_KEYCHAIN", "off");
    c
}

/// A running router with the opencode models on, and the folders it uses.
struct Live {
    dir: PathBuf,
    router: Child,
    router_port: u16,
}

impl Live {
    fn command(&self, args: &[&str]) -> Command {
        mmate(&self.dir, args)
    }

    fn start() -> Live {
        Live::start_with(None, false)
    }

    /// `command`: the opencode executable to use. `isolated`: opencode's own folders are empty ones
    /// with one config that defines a local model, so what it lists does not depend on this machine.
    fn start_with(command: Option<String>, isolated: bool) -> Live {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("opencode-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state")).unwrap();
        let router_port = free_port();
        let opencode = match &command {
            Some(c) => json!({ "command": c }),
            None => json!({}),
        };
        std::fs::write(
            dir.join("config.jsonc"),
            format!(
                r#"{{ "sources": {{ "opencode": {opencode} }}, "listen": {{ "port": {router_port} }}, "auditLog": "" }}"#
            ),
        )
        .unwrap();
        let mut router = mmate(&dir, &["serve"]);
        if isolated {
            let home = dir.join("opencode-home");
            let config = home.join("config/opencode");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(
                config.join("opencode.json"),
                r#"{ "provider": { "local": { "npm": "@ai-sdk/openai-compatible", "name": "Local",
                    "options": { "baseURL": "http://localhost:11434/v1", "apiKey": "sk-local" },
                    "models": { "llama": { "name": "Llama local", "limit": { "context": 8192, "output": 2048 } } } } } }"#,
            )
            .unwrap();
            for (var, sub) in [
                ("XDG_CONFIG_HOME", "config"),
                ("XDG_DATA_HOME", "data"),
                ("XDG_CACHE_HOME", "cache"),
                ("XDG_STATE_HOME", "state"),
            ] {
                router.env(var, home.join(sub));
            }
        }
        let router = router
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(dir.join("router.log")).unwrap())
            .spawn()
            .expect("the mmate binary starts");
        let live = Live {
            dir,
            router,
            router_port,
        };
        let until = Instant::now() + Duration::from_secs(150);
        while Instant::now() < until {
            if !live.models().is_empty() {
                return live;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        let log = std::fs::read_to_string(live.dir.join("router.log")).unwrap_or_default();
        panic!(
            "no opencode models within 150s (is opencode installed?)
router log:
{log}"
        );
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/v1/messages", self.router_port)
    }

    /// The handles `mmate models` lists.
    fn models(&self) -> Vec<String> {
        let out = self.command(&["models"]).output().expect("mmate models");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split('\t').next())
            .filter(|h| h.starts_with("opencode/"))
            .map(String::from)
            .collect()
    }

    fn model(&self) -> String {
        let all = self.models();
        let want = std::env::var("OPENCODE_E2E_MODEL").unwrap_or(DEFAULT_MODEL.into());
        assert!(
            all.contains(&want),
            "{want} is not among the opencode models: {all:?}"
        );
        want
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.router.kill();
        let _ = self.router.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn ask(url: &str, body: Value) -> (u16, String) {
    let res = reqwest::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()
        .unwrap()
        .post(url)
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        // One session for every request, as one Claude Code conversation: the key of the prompt cache.
        .header("x-claude-code-session-id", "mmate-e2e")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    (res.status().as_u16(), res.text().await.unwrap())
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"))
}

fn weather_tool() -> Value {
    json!({ "name": "weather", "description": "Weather of a city",
        "input_schema": { "type": "object", "properties": { "city": { "type": "string" } }, "required": ["city"] } })
}

#[tokio::test]
#[ignore = "needs opencode installed and the sidecar built; sends a few small requests"]
async fn opencode_models_work_through_the_router() {
    let live = Live::start();
    let model = live.model();
    let url = live.url();

    // A request as Claude Desktop sends it, with its billing header, cache breakpoints and thinking.
    // Without the provider's rewrite of `cc_entrypoint`, Anthropic answers "credit balance is too low".
    let desktop = json!({ "model": model, "max_tokens": 4000, "stream": false,
        "thinking": { "type": "enabled", "budget_tokens": 3000 },
        "system": [
            { "type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.340.2e4; cc_entrypoint=claude-desktop;" },
            { "type": "text", "text": "You are a Claude agent, built on Anthropic's Claude Agent SDK.", "cache_control": { "type": "ephemeral" } } ],
        "messages": [{ "role": "user", "content": [{ "type": "text", "text": "say hi", "cache_control": { "type": "ephemeral" } }] }] });
    let (status, body) = ask(&url, desktop).await;
    assert_eq!(status, 200, "a Claude Desktop request: {body}");
    assert!(
        json_of(&body)["content"]
            .as_array()
            .is_some_and(|c| !c.is_empty()),
        "{body}"
    );

    // Streaming with a tool call: Anthropic's events, and the stop reason that asks for the tool.
    let streamed = json!({ "model": model, "max_tokens": 600, "stream": true, "tools": [weather_tool()],
        "messages": [{ "role": "user", "content": "What is the weather in Paris? Use the tool." }] });
    let (status, sse) = ask(&url, streamed).await;
    assert_eq!(status, 200, "{sse}");
    for needle in [
        "event: message_start",
        "\"type\":\"tool_use\"",
        "input_json_delta",
        "\"stop_reason\":\"tool_use\"",
        "event: message_stop",
    ] {
        assert!(sse.contains(needle), "the stream lacks {needle}: {sse}");
    }

    // Thinking with a tool: the thinking block comes back signed, and goes back to the provider
    // untouched with the tool's result, which Anthropic only accepts when the signature survives.
    let first = json!({ "model": model, "max_tokens": 4000, "stream": false, "tools": [weather_tool()],
        "output_config": { "effort": "high" }, "thinking": { "type": "adaptive" },
        "messages": [{ "role": "user", "content": "What is the weather in Paris? Use the tool." }] });
    let (status, body) = ask(&url, first.clone()).await;
    assert_eq!(status, 200, "{body}");
    let reply = json_of(&body);
    let content = reply["content"].as_array().expect("content").clone();
    let call = content
        .iter()
        .find(|b| b["type"] == "tool_use")
        .unwrap_or_else(|| panic!("no tool call: {body}"));
    let signed = content
        .iter()
        .any(|b| b["type"] == "thinking" && b["signature"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(signed, "no signed thinking block: {body}");
    let second = json!({ "model": model, "max_tokens": 4000, "stream": false, "tools": [weather_tool()],
        "output_config": { "effort": "high" }, "thinking": { "type": "adaptive" },
        "messages": [
            { "role": "user", "content": "What is the weather in Paris? Use the tool." },
            { "role": "assistant", "content": content },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": call["id"], "content": "18C and sunny" }] } ] });
    let (status, body) = ask(&url, second).await;
    assert_eq!(
        status, 200,
        "the signed thinking block did not round-trip: {body}"
    );
    assert!(
        body.contains("18"),
        "the answer ignores the tool result: {body}"
    );

    // Prompt caching: a long shared prefix with a breakpoint is read back on the second request.
    let prefix = "The quick brown fox jumps over the lazy dog. ".repeat(900);
    let cached = |n: u32| {
        json!({ "model": model, "max_tokens": 20, "stream": false,
        "system": [{ "type": "text", "text": prefix, "cache_control": { "type": "ephemeral" } }],
        "messages": [{ "role": "user", "content": format!("Reply with the number {n}.") }] })
    };
    let (_, first) = ask(&url, cached(1)).await;
    let (status, second) = ask(&url, cached(2)).await;
    assert_eq!(status, 200, "{second}");
    let written = json_of(&first)["usage"]["cache_creation_input_tokens"]
        .as_u64()
        .unwrap_or(0);
    let read = json_of(&second)["usage"]["cache_read_input_tokens"]
        .as_u64()
        .unwrap_or(0);
    assert!(
        written + read > 0 && read > 0,
        "no cache hit on the second request (first: {first}, second: {second})"
    );

    // Refresh on demand: reads opencode again and answers.
    let refreshed = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{}/__refresh", live.router_port))
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .unwrap();
    assert_eq!(
        refreshed.status(),
        200,
        "{}",
        refreshed.text().await.unwrap()
    );
}

async fn refresh_answers(live: &Live) {
    let refreshed = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{}/__refresh", live.router_port))
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .unwrap();
    assert_eq!(
        refreshed.status(),
        200,
        "{}",
        refreshed.text().await.unwrap()
    );
}

/// A model defined in opencode's own config (a local server, say) is listed like any other.
#[tokio::test]
#[ignore = "needs opencode installed"]
async fn local_models_from_opencode_config_are_listed() {
    let live = Live::start_with(None, true);
    assert!(
        live.models().contains(&"opencode/local/llama".to_string()),
        "{:?}",
        live.models()
    );
    refresh_answers(&live).await;
}

/// The same with opencode 1.x: `OPENCODE_V1_COMMAND` names an executable of it (for example the
/// `opencode-ai@1` package in a scratch folder: `npm i opencode-ai@1`).
#[tokio::test]
#[ignore = "needs OPENCODE_V1_COMMAND, an opencode 1.x executable"]
async fn opencode_v1_lists_its_models_and_local_ones() {
    let v1 = std::env::var("OPENCODE_V1_COMMAND").expect("OPENCODE_V1_COMMAND");
    let live = Live::start_with(Some(v1), true);
    let models = live.models();
    assert!(
        models.contains(&"opencode/local/llama".to_string()),
        "{models:?}"
    );
    assert!(
        models.len() > 1,
        "opencode's own models are listed too: {models:?}"
    );
    refresh_answers(&live).await;
}

/// A Claude Code session on an opencode model: the tools run, the answer comes back, the files exist.
#[tokio::test]
#[ignore = "needs opencode, the sidecar built and the `claude` CLI; sends a few small requests"]
async fn a_claude_code_session_works_on_an_opencode_model() {
    let live = Live::start();
    let work = live.dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let out = Command::new("claude")
        .current_dir(&work)
        .env("ANTHROPIC_BASE_URL", format!("http://127.0.0.1:{}", live.router_port))
        .env("ANTHROPIC_API_KEY", "not-used")
        .args(["-p", "Use the Write tool to create hello.txt containing exactly: mmate via opencode. Then read it back with the Read tool and tell me what it contains, in one sentence.",
            "--bare", "--effort", "high", "--max-turns", "10", "--permission-mode", "acceptEdits", "--allowedTools", "Write,Read", "--model"])
        .arg(live.model())
        .output()
        .expect("the claude CLI is on PATH");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "claude failed: {text}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let written = std::fs::read_to_string(work.join("hello.txt")).unwrap_or_else(|e| {
        panic!(
            "the session wrote no hello.txt in {} ({e}); it said: {text}",
            work.display()
        )
    });
    assert_eq!(written.trim(), "mmate via opencode");
    assert!(text.contains("mmate via opencode"), "the answer: {text}");
}

/// A model on the OpenAI Responses API, which mmate translates: tool calls, streamed and not, the
/// encrypted reasoning item riding in the thinking block's signature, and the prompt cache.
#[tokio::test]
#[ignore = "needs opencode installed; sends a few small requests"]
async fn a_responses_model_works_through_the_router() {
    let live = Live::start();
    let model = std::env::var("OPENCODE_E2E_RESPONSES_MODEL")
        .unwrap_or("opencode/opencode/muse-ember-1.1-free".into());
    assert!(
        live.models().contains(&model),
        "{model} is not among the opencode models"
    );
    let url = live.url();

    let streamed = json!({ "model": model, "max_tokens": 600, "stream": true, "tools": [weather_tool()],
        "messages": [{ "role": "user", "content": "What is the weather in Paris? Use the tool." }] });
    let (status, sse) = ask(&url, streamed).await;
    assert_eq!(status, 200, "{sse}");
    for needle in [
        "event: message_start",
        "\"type\":\"tool_use\"",
        "input_json_delta",
        "\"stop_reason\":\"tool_use\"",
        "event: message_stop",
    ] {
        assert!(sse.contains(needle), "the stream lacks {needle}: {sse}");
    }

    let ask_weather = json!({ "model": model, "max_tokens": 4000, "stream": false, "tools": [weather_tool()],
        "output_config": { "effort": "high" }, "thinking": { "type": "adaptive" },
        "messages": [{ "role": "user", "content": "What is the weather in Paris? Use the tool." }] });
    let (status, body) = ask(&url, ask_weather).await;
    assert_eq!(status, 200, "{body}");
    let content = json_of(&body)["content"]
        .as_array()
        .expect("content")
        .clone();
    let call = content
        .iter()
        .find(|b| b["type"] == "tool_use")
        .unwrap_or_else(|| panic!("no tool call: {body}"));
    // The reasoning item comes back in the signature and goes out again with the tool's result.
    let second = json!({ "model": model, "max_tokens": 4000, "stream": false, "tools": [weather_tool()],
        "output_config": { "effort": "high" }, "thinking": { "type": "adaptive" },
        "messages": [
            { "role": "user", "content": "What is the weather in Paris? Use the tool." },
            { "role": "assistant", "content": content },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": call["id"], "content": "18C and sunny" }] } ] });
    let (status, body) = ask(&url, second).await;
    assert_eq!(status, 200, "the reasoning did not round-trip: {body}");
    assert!(
        body.contains("18"),
        "the answer ignores the tool result: {body}"
    );

    // The prompt cache: a long shared prefix is read back by the second request of one session.
    let prefix = "The quick brown fox jumps over the lazy dog. ".repeat(900);
    let cached = |n: u32| {
        json!({ "model": model, "max_tokens": 20, "stream": false,
        "system": [{ "type": "text", "text": prefix }],
        "messages": [{ "role": "user", "content": format!("Reply with the number {n}.") }] })
    };
    let (_, first) = ask(&url, cached(1)).await;
    let (status, second) = ask(&url, cached(2)).await;
    assert_eq!(status, 200, "{second}");
    let read = json_of(&second)["usage"]["cache_read_input_tokens"]
        .as_u64()
        .unwrap_or(0);
    eprintln!(
        "cache: first {:?}, second {:?}",
        json_of(&first)["usage"],
        json_of(&second)["usage"]
    );
    assert!(
        read > 0,
        "the second request read nothing from the cache: {first} then {second}"
    );
}
