//! Renewing a login runs the CLI, which asks its model something: once for a burst of requests, off the router's
//! workers, and not again at once when it renews nothing. A test binary of its own: the logins' folders and the
//! stand-in programs are set for the whole process.

use axum::Router;
use axum::extract::Request;
use mmate::config::Config;
use mmate::router;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A `name` program that notes each start and takes three seconds. Then it copies `renews.0` over the login
/// `renews.1`, or with none renews nothing, as when signed out or offline.
fn stand_in(dir: &Path, name: &str, renews: Option<(&Path, &Path)>) -> PathBuf {
    let starts = dir.join(format!("{name}-starts"));
    let starts = starts.display();
    #[cfg(windows)]
    let (file, script) = {
        let then = renews.map_or("@exit /b 1".into(), |(from, to)| {
            format!("@copy /y \"{}\" \"{}\" >nul", from.display(), to.display())
        });
        (
            dir.join(format!("{name}.cmd")),
            format!(
                "@echo start>>\"{starts}\"\r\n@%SystemRoot%\\System32\\ping.exe -n 4 127.0.0.1 >nul\r\n{then}\r\n"
            ),
        )
    };
    #[cfg(unix)]
    let (file, script) = {
        let then = renews.map_or("exit 1".into(), |(from, to)| {
            format!("cp '{}' '{}'", from.display(), to.display())
        });
        (
            dir.join(name),
            format!("#!/bin/sh\necho start >> '{starts}'\nsleep 3\n{then}\n"),
        )
    };
    std::fs::write(&file, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    file
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_burst_on_an_ended_login_renews_it_once() {
    let home = std::env::temp_dir().join(format!("mmate-renewal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    // Codex renews, to a token that ends in 2100; Claude Code does not.
    let new_token = "x.eyJleHAiOjQxMDI0NDQ4MDB9.y";
    let (renewed, auth) = (home.join("renewed.json"), home.join("auth.json"));
    let codex = stand_in(&home, "codex", Some((&renewed, &auth)));
    let claude = stand_in(&home, "claude", None);
    // SAFETY: the only test of this binary, before anything reads the environment.
    unsafe {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::remove_var("MMATE_URL");
        std::env::set_var("CODEX_HOME", &home);
        std::env::set_var("CLAUDE_CONFIG_DIR", &home);
        std::env::set_var("MMATE_REAL_CODEX", &codex);
        std::env::set_var("MMATE_REAL_CLAUDE", &claude);
        std::env::set_var("MMATE_STATE", &home);
        std::env::set_var("MMATE_CONFIG", home.join("no-config.jsonc"));
    }
    // Both logins ended in 1970; the token is a JWT whose claims are `{"exp":1}`.
    let write = |file: &str, content: serde_json::Value| {
        std::fs::write(home.join(file), content.to_string()).unwrap();
    };
    write(
        "auth.json",
        json!({ "tokens": { "access_token": "x.eyJleHAiOjF9.y" } }),
    );
    write(
        "renewed.json",
        json!({ "tokens": { "access_token": new_token } }),
    );
    write(
        ".credentials.json",
        json!({ "claudeAiOauth": { "accessToken": "old", "expiresAt": 1 } }),
    );

    // What reached the Codex login's provider as `authorization`.
    let sent = Arc::new(Mutex::new(Vec::new()));
    let seen = sent.clone();
    let upstream = Router::new().fallback(move |request: Request| async move {
        if request.uri().path() == "/v1/responses" {
            let token = request.headers()["authorization"].to_str().unwrap();
            seen.lock().unwrap().push(token.to_owned());
        }
        "{}"
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, upstream).await });
    let provider = |api: &str, credential: &str| {
        json!({ "api": api, "baseUrl": format!("http://{at}/v1"), "discover": false,
            "auth": { "credential": credential } })
    };
    let cfg = json!({
        "listen": { "port": 0 }, "auditLog": "", "sources": { "codex": false },
        "providers": { "o": provider("responses", "codex"), "a": provider("messages", "claude-code") },
        "models": { "o": { "provider": "o", "id": "m" }, "a": { "provider": "a", "id": "m" } },
    });
    let (router, _handle) = router::spawn(Config::parse(&cfg.to_string()).unwrap())
        .await
        .unwrap();
    let ask = move |model: &'static str| async move {
        reqwest::Client::new()
            .post(format!("http://{router}/v1/messages"))
            .header("content-type", "application/json")
            .body(
                json!({ "model": model, "max_tokens": 1, "messages": [{ "role": "user", "content": "hi" }] })
                    .to_string(),
            )
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    };

    let burst: Vec<_> = (0..16)
        .map(|i| tokio::spawn(ask(if i % 2 == 0 { "o" } else { "a" })))
        .collect();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let asked = Instant::now();
    reqwest::get(format!("http://{router}/__healthz"))
        .await
        .unwrap();
    let waited = asked.elapsed();
    assert!(
        waited < Duration::from_millis(1500),
        "the router did not answer while a login was renewed: {waited:?}"
    );
    for request in burst {
        request.await.unwrap();
    }
    // Codex's login is renewed. Claude Code's renewal failed, so the next request does not try for a minute.
    ask("o").await;
    ask("a").await;

    for name in ["codex", "claude"] {
        let starts = std::fs::read_to_string(home.join(format!("{name}-starts"))).unwrap();
        assert_eq!(starts.lines().count(), 1, "{name} started: {starts:?}");
    }
    assert_eq!(
        *sent.lock().unwrap(),
        vec![format!("Bearer {new_token}"); 9]
    );
    let _ = std::fs::remove_dir_all(&home);
}
