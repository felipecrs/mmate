//! The router against an independent mock of the OpenAI, Anthropic and Responses APIs
//! ([axium-lab/llm-mock](https://github.com/axium-lab/llm-mock), a Docker image): its stream shapes
//! are not ours, so this checks the translators against more than our own idea of the wire format.
//! Run with `mise run e2e-mock` (needs Docker).

use modmate::config::Config;
use modmate::router;
use serde_json::{Value, json};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const IMAGE: &str = "ghcr.io/axium-lab/llm-mock";

struct Mock {
    name: String,
    port: u16,
}

impl Mock {
    fn start() -> Mock {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let name = format!("modmate-mock-{port}");
        let ok = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                &name,
                "-p",
                &format!("{port}:3000"),
                IMAGE,
            ])
            .stdout(Stdio::null())
            .status()
            .expect("docker")
            .success();
        assert!(ok, "docker could not start {IMAGE}");
        let until = Instant::now() + Duration::from_secs(30);
        while Instant::now() < until {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                std::thread::sleep(Duration::from_millis(300));
                return Mock { name, port };
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        panic!("the mock did not come up");
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.name])
            .stdout(Stdio::null())
            .status();
    }
}

async fn ask(router: std::net::SocketAddr, model: &str, stream: bool) -> String {
    let body = json!({ "model": model, "max_tokens": 50, "stream": stream, "messages": [{ "role": "user", "content": "hi" }] });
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

#[tokio::test]
#[ignore = "needs Docker and the llm-mock image"]
async fn every_format_answers_through_the_router() {
    let mock = Mock::start();
    let base = format!("http://127.0.0.1:{}", mock.port);
    let cfg = Config::parse(&format!(
        r#"{{ "listen": {{ "port": 0 }}, "auditLog": "",
            "providers": {{
              "resp": {{ "format": "responses", "baseUrl": "{base}/openai/v1", "headers": {{ "authorization": "Bearer sk-mock-key-01" }} }},
              "chat": {{ "format": "openai", "baseUrl": "{base}/openai/v1", "headers": {{ "authorization": "Bearer sk-mock-key-01" }} }},
              "ant": {{ "format": "anthropic", "baseUrl": "{base}/anthropic", "headers": {{ "x-api-key": "sk-mock-key-01", "anthropic-version": "2023-06-01" }} }} }},
            "models": {{
              "r": {{ "provider": "resp", "id": "gpt-4o" }},
              "c": {{ "provider": "chat", "id": "gpt-4o" }},
              "a": {{ "provider": "ant", "id": "claude-sonnet-4-5" }} }} }}"#
    ))
    .unwrap();
    let (router, _h) = router::spawn(cfg).await.unwrap();
    for model in ["r", "c", "a"] {
        let sse = ask(router, model, true).await;
        assert!(
            sse.contains("event: message_start")
                && sse.contains("Echo: hi")
                && sse.contains("message_stop"),
            "{model} stream: {sse}"
        );
        let v: Value = serde_json::from_str(&ask(router, model, false).await)
            .unwrap_or_else(|e| panic!("{model}: {e}"));
        assert_eq!(v["content"][0]["text"], "Echo: hi", "{model}: {v}");
    }
}
