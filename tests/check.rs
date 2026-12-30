//! `mmate check` and `doctor` against a stand-in provider: a rate limit (429) or an empty quota (402) is a throttled
//! model, not a failed one, and a `fallback` neither hides a broken model nor lends it its reason.

use axum::{Json, Router, http::StatusCode};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Requests answered 403, which only one model here asks for.
static FORBIDDEN: AtomicUsize = AtomicUsize::new(0);

/// Answers with the status the upstream id names.
async fn upstream(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let status: u16 = body["model"].as_str().unwrap().parse().unwrap();
    if status == 403 {
        FORBIDDEN.fetch_add(1, Ordering::SeqCst);
    }
    let reply = if status == 200 {
        json!({ "id": "m", "type": "message", "role": "assistant", "model": "m", "stop_reason": "end_turn",
            "content": [{ "type": "text", "text": "ok" }], "usage": { "input_tokens": 1, "output_tokens": 1 } })
    } else {
        json!({ "type": "error", "error": { "type": "x", "message": format!("stand-in says {status}") } })
    };
    (StatusCode::from_u16(status).unwrap(), Json(reply))
}

/// The built mmate with a throwaway home, config and state, and no harness on its `PATH`.
struct Env(PathBuf);

impl Env {
    /// `models` are asked of the stand-in, but for those on the provider `gone`, where nothing listens.
    async fn new(tag: &str, models: Value, harnesses: Value) -> Env {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, Router::new().fallback(upstream))
                .await
                .unwrap()
        });
        // `doctor` asks the router on `listen.port`: a free one, never yours.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let dir = std::env::temp_dir().join(format!("mmate-check-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let config = json!({ "listen": { "port": port }, "auditLog": "", "sources": { "codex": false },
            "providers": { "p": { "api": "messages", "baseUrl": base },
                // No model list to fetch, which `doctor` would report as missing.
                "gone": { "api": "messages", "baseUrl": "http://127.0.0.1:9", "discover": false } },
            "models": models, "harnesses": harnesses });
        std::fs::write(dir.join("config.jsonc"), config.to_string()).unwrap();
        Env(dir)
    }

    /// The exit code, stdout and stderr of one command.
    fn run(&self, args: &[&str]) -> (Option<i32>, String, String) {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mmate"));
        command
            .args(args)
            .env("MMATE_CONFIG", self.0.join("config.jsonc"))
            .env("MMATE_STATE", self.0.join("state"))
            .env("PATH", self.0.join("bin"))
            .env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("LOCALAPPDATA", &self.0);
        for name in [
            "APPDATA",
            "CLAUDE_CONFIG_DIR",
            "CODEX_HOME",
            "MMATE_BYPASS",
            "MMATE_MODE",
            "MMATE_REAL_CLAUDE",
            "MMATE_REAL_CODEX",
            "MMATE_REAL_COPILOT",
            "MMATE_VSIX",
            "SHELL",
        ] {
            command.env_remove(name);
        }
        let out = command.output().unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn model(id: &str, fallback: &[&str]) -> Value {
    json!({ "provider": "p", "id": id, "fallback": fallback })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_or_an_empty_quota_is_throttled_not_failed() {
    let models = json!({ "busy": model("429", &[]), "broke": model("402", &[]), "fine": model("200", &[]),
        "locked": model("401", &[]) });
    let env = Env::new(
        "plain",
        models,
        json!({ "codex": { "model": "busy" }, "copilot": { "model": "fine" } }),
    )
    .await;

    let (code, out, err) = env.run(&["check", "--json", "busy", "broke", "fine"]);
    assert_eq!(code, Some(0), "{out}{err}");
    let results: Value = serde_json::from_str(&out).unwrap();
    for (i, status) in ["429", "402", "200"].iter().enumerate() {
        assert_eq!(results[i]["status"], *status, "{out}");
        assert_eq!(results[i]["ok"], true, "{out}");
    }
    assert!(results[2]["error"].is_null(), "{out}");

    let (code, out, err) = env.run(&["check", "busy", "locked"]);
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(
        out.contains("--   busy    throttled: 429 Too Many Requests: stand-in says 429"),
        "{out}"
    );
    assert!(
        out.contains("FAIL locked  401 Unauthorized: stand-in says 401"),
        "{out}"
    );

    // Quiet still says which models are throttled, and nothing of the healthy one. `broke` is asked as the default
    // model, being the first.
    let (code, out, err) = env.run(&["doctor", "--models", "--quiet"]);
    assert_eq!(code, Some(0), "{out}{err}");
    assert_eq!(
        out.trim_end(),
        "--   broke  throttled: 402 Payment Required: stand-in says 402\n\
         --   busy   throttled: 429 Too Many Requests: stand-in says 429",
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fallback_neither_hides_a_broken_model_nor_lends_it_its_reason() {
    let models = json!({
        "crashed": model("500", &["busy"]),
        "dead": { "provider": "gone", "id": "200", "fallback": ["busy"] },
        "doubled": model("429", &["broke"]),
        "covered": model("429", &["fine"]),
        "spared": model("500", &["fine"]),
        "stranded": model("429", &["down"]),
        "refused": model("403", &["fine"]),
        "busy": model("429", &[]), "broke": model("402", &[]), "fine": model("200", &[]), "down": model("500", &[]) });
    let env = Env::new("chains", models, json!({})).await;

    let names = [
        "crashed", "dead", "doubled", "covered", "spared", "stranded", "refused",
    ];
    let (code, out, err) = env.run(&[&["check", "--json"], &names[..]].concat());
    assert_eq!(code, Some(1), "{out}{err}");
    let results: Value = serde_json::from_str(&out).unwrap();
    // The model's own status and reason, unless only its fallback is broken.
    let expected = [
        (false, "500", "500 Internal Server Error: stand-in says 500"),
        (false, "502", "502 Bad Gateway: gone unreachable"),
        (true, "429", "429 Too Many Requests: stand-in says 429"),
        (true, "200", ""),
        (true, "200", ""),
        (false, "500", "its fallback: 500 Internal Server Error"),
        (false, "403", "403 Forbidden: stand-in says 403"),
    ];
    for (i, (ok, status, error)) in expected.into_iter().enumerate() {
        let result = &results[i];
        assert_eq!(result["ok"], ok, "{result}");
        assert_eq!(result["status"], status, "{result}");
        let said = result["error"].as_str().unwrap_or_default();
        assert!(said.starts_with(error), "{result}");
        assert_eq!(said.is_empty(), error.is_empty(), "{result}");
    }
    // A chain stops at a 403, so the reply is the model's own and it is not asked twice.
    assert_eq!(FORBIDDEN.load(Ordering::SeqCst), 1);
}
