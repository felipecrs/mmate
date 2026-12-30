//! `mmate check` against a stand-in provider: a rate limit (429) or an empty quota (402) is a throttled model, not a
//! failed one.

use axum::{Json, Router, http::StatusCode};
use serde_json::{Value, json};
use std::process::Command;

/// Answers with the status the upstream id names.
async fn upstream(Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    let status: u16 = body["model"].as_str().unwrap().parse().unwrap();
    let reply = if status == 200 {
        json!({ "id": "m", "type": "message", "role": "assistant", "model": "m", "stop_reason": "end_turn",
            "content": [{ "type": "text", "text": "ok" }], "usage": { "input_tokens": 1, "output_tokens": 1 } })
    } else {
        json!({ "type": "error", "error": { "type": "x", "message": "stand-in says no" } })
    };
    (StatusCode::from_u16(status).unwrap(), Json(reply))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_or_an_empty_quota_is_throttled_not_failed() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(upstream))
            .await
            .unwrap()
    });
    let dir = std::env::temp_dir().join(format!("mmate-check-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let model = |id: &str| json!({ "provider": "p", "id": id });
    let config = json!({ "auditLog": "", "sources": { "codex": false },
        "providers": { "p": { "api": "messages", "baseUrl": base } },
        "models": { "busy": model("429"), "broke": model("402"), "fine": model("200"), "locked": model("401") } });
    std::fs::write(dir.join("config.jsonc"), config.to_string()).unwrap();
    let check = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_mmate"))
            .arg("check")
            .args(args)
            .env("MMATE_CONFIG", dir.join("config.jsonc"))
            .env("MMATE_STATE", dir.join("state"))
            .env("HOME", &dir)
            .env("USERPROFILE", &dir)
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };

    let (code, out, err) = check(&["--json", "busy", "broke", "fine"]);
    assert_eq!(code, Some(0), "{out}{err}");
    let results: Value = serde_json::from_str(&out).unwrap();
    for (i, status) in ["429", "402", "200"].iter().enumerate() {
        assert_eq!(results[i]["status"], *status, "{out}");
        assert_eq!(results[i]["ok"], true, "{out}");
    }
    assert!(results[2]["error"].is_null(), "{out}");

    let (code, out, err) = check(&["busy", "locked"]);
    assert_eq!(code, Some(1), "{out}{err}");
    assert!(
        out.contains("--   busy    throttled: 429 Too Many Requests: stand-in says no"),
        "{out}"
    );
    assert!(
        out.contains("FAIL locked  401 Unauthorized: stand-in says no"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
