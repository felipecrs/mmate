//! `native` mode and `fallbackToNative` read Codex's `auth.json`. A ChatGPT sign-in keeps an API key beside its
//! tokens, and neither spends that key. A test binary of its own: `CODEX_HOME` is set for the whole process.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use mmate::config::Config;
use mmate::router;
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_chatgpt_sign_in_is_followed_and_its_api_key_never_spent() {
    let home = std::env::temp_dir().join(format!("mmate-codex-login-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: the only test of this binary, before anything reads the environment.
    unsafe {
        std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
        std::env::remove_var("MMATE_URL");
        std::env::set_var("CODEX_HOME", &home);
        std::env::set_var("MMATE_STATE", &home);
        std::env::set_var("MMATE_CONFIG", home.join("no-config.jsonc"));
    }
    let asked: Arc<Mutex<Vec<String>>> = Default::default();
    let log = asked.clone();
    let key: Arc<Mutex<Option<String>>> = Default::default();
    let got = key.clone();
    // `/own` is your model, down. `/key` is the OpenAI API.
    let upstream = Router::new().fallback(move |req: Request<Body>| {
        let path = req.uri().path_and_query().unwrap().to_string();
        let sent = req.headers().get("authorization");
        *got.lock().unwrap() = sent.map(|v| v.to_str().unwrap().into());
        let status = match path.starts_with("/own") {
            true => StatusCode::INTERNAL_SERVER_ERROR,
            false => StatusCode::OK,
        };
        log.lock().unwrap().push(path);
        async move { (status, "{}") }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, upstream).await });
    let auth = |file: serde_json::Value| {
        std::fs::write(home.join("auth.json"), file.to_string()).unwrap();
    };
    // What `codex login` saves. No `models_cache.json`: the plan has no model list to take the name.
    auth(
        json!({ "auth_mode": "chatgpt", "OPENAI_API_KEY": "sk-test", "tokens": { "access_token": "x.e30.y" } }),
    );
    let provider = |path: &str, credential: &str| {
        json!({ "api": "responses", "baseUrl": format!("http://{at}/{path}"), "discover": false,
            "auth": { "credential": credential } })
    };
    let mut mine = provider("own", "");
    mine.as_object_mut().unwrap().remove("auth");
    let mut plan = mine.clone();
    plan["baseUrl"] = json!(format!("http://{at}/plan"));
    plan["auth"] = json!({ "credential": "codex" });
    // `codex/gpt-moved` is the plan's handle, moved to your provider.
    let cfg = json!({
        "listen": { "port": 0 }, "auditLog": "",
        "providers": { "mine": mine, "codex": plan, "codex-api": provider("key", "codex-api-key") },
        "models": { "m": { "provider": "mine", "id": "m" }, "codex/gpt-moved": { "provider": "mine", "id": "m" } },
        "harnesses": { "codex": { "models": { "gpt-5.5": "m", "gpt-moved": "codex/gpt-moved" },
            "fallbackToNative": true } },
    });
    let (router, _handle) = router::spawn(Config::parse(&cfg.to_string()).unwrap())
        .await
        .unwrap();
    let ask = async |model: &str| {
        let res = reqwest::Client::new()
            .post(format!("http://{router}/v1/responses"))
            .body(json!({ "model": model, "input": "hi" }).to_string())
            .send()
            .await
            .unwrap();
        let status = res.status().as_u16();
        res.text().await.unwrap();
        let paths: Vec<String> = asked.lock().unwrap().drain(..).collect();
        (status, paths)
    };
    let at = |paths: &[&str]| paths.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    assert_eq!(ask("gpt-5.5").await, (500, at(&["/own/responses"])));
    // `doctor` says so, since the router answers with your model's error and nothing more.
    let gaps = || mmate::chatgpt::fallback_gaps(&Config::parse(&cfg.to_string()).unwrap());
    assert_eq!(gaps().len(), 1);
    assert!(
        gaps()[0].contains("lists no \"codex/gpt-5.5\""),
        "{:?}",
        gaps()
    );
    // A name whose handle you moved still falls back to the plan: one handle, two models.
    assert_eq!(
        ask("gpt-moved").await,
        (200, at(&["/own/responses", "/plan/responses"]))
    );
    // Nor does `native` mode: a name the plan has no model for is refused, and a moved one goes to the plan.
    mmate::mode::set(Some(mmate::mode::Mode::Native), None, None).unwrap();
    assert_eq!(ask("gpt-5.5").await, (404, at(&[])));
    assert_eq!(ask("gpt-moved").await, (200, at(&["/plan/responses"])));
    mmate::mode::set(None, None, None).unwrap();
    // Codex's own model list is its plan's to give, not Anthropic's, and with the login's token, not the client's.
    let listed = reqwest::Client::new()
        .get(format!("http://{router}/v1/models?client_version=0.180.0"))
        .header("authorization", "Bearer the-clients-own")
        .send()
        .await
        .unwrap();
    assert_eq!(listed.status().as_u16(), 200);
    let paths: Vec<String> = asked.lock().unwrap().drain(..).collect();
    assert_eq!(paths, at(&["/plan/models?client_version=0.180.0"]));
    assert_eq!(key.lock().unwrap().as_deref(), Some("Bearer x.e30.y"));
    // Codex has cached no list yet, and its backend is there all the same, to ask for one.
    assert!(Config::parse("{}").unwrap().providers.contains_key("codex"));
    // Signed in with an API key, that key is Codex's own login, and it answers.
    auth(json!({ "auth_mode": "apikey", "OPENAI_API_KEY": "sk-test" }));
    let both = at(&["/own/responses", "/key/responses"]);
    assert_eq!(ask("gpt-5.5").await, (200, both));
    // An API key has no model list, so nothing is missing.
    assert!(gaps().is_empty());
    // Nor for a plan that lists the name.
    auth(json!({ "auth_mode": "chatgpt", "tokens": { "access_token": "x.e30.y" } }));
    let list = json!({ "models": [{ "slug": "gpt-5.5", "visibility": "list" }] });
    std::fs::write(home.join("models_cache.json"), list.to_string()).unwrap();
    assert!(gaps().is_empty());

    // A running router notices a sign-in and a new model list by itself.
    std::fs::remove_file(home.join("auth.json")).unwrap();
    std::fs::remove_file(home.join("models_cache.json")).unwrap();
    let path = home.join("config.jsonc");
    std::fs::write(&path, r#"{ "listen": { "port": 0 }, "auditLog": "" }"#).unwrap();
    let (_, state) = router::app(Config::load(&path).unwrap());
    let every = Duration::from_millis(20);
    tokio::spawn(router::watch_config(state.clone(), path.clone(), every));
    // Its first look at the files comes when it first runs: what changes before that is not news to it.
    tokio::time::sleep(every * 10).await;
    let until = async |wanted: &dyn Fn(&Config) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !wanted(&state.cfg()) {
            assert!(Instant::now() < deadline, "not picked up");
            tokio::time::sleep(every).await;
        }
    };
    let cache = |fetched: &str, slug: &str| {
        let list =
            json!({ "fetched_at": fetched, "models": [{ "slug": slug, "visibility": "list" }] });
        std::fs::write(home.join("models_cache.json"), list.to_string()).unwrap();
    };
    auth(json!({ "auth_mode": "apikey", "OPENAI_API_KEY": "sk-x" }));
    until(&|c| c.providers.contains_key("codex-api")).await;
    std::fs::remove_file(home.join("auth.json")).unwrap();
    until(&|c| !c.providers.contains_key("codex-api")).await;
    auth(json!({ "auth_mode": "chatgpt", "tokens": { "access_token": "x.e30.y" } }));
    until(&|c| c.providers.contains_key("codex")).await;
    cache("monday", "gpt-6");
    until(&|c| c.models.contains_key("codex/gpt-6")).await;
    // Only the date of the fetch is new, and then a file is half written: nothing to reload.
    let before = state.cfg();
    cache("tuesday", "gpt-6");
    auth(json!({ "auth_mode": "chatgpt", "tokens": { "access_token": "x.e30.renewed" } }));
    tokio::time::sleep(every * 10).await;
    std::fs::write(home.join("models_cache.json"), r#"{ "models": ["#).unwrap();
    tokio::time::sleep(every * 10).await;
    assert!(Arc::ptr_eq(&before, &state.cfg()));
    cache("tuesday", "gpt-7");
    until(&|c| c.models.contains_key("codex/gpt-7")).await;
    // An edit saved while the list is half written is applied once the list is whole again.
    std::fs::write(home.join("models_cache.json"), r#"{ "models": ["#).unwrap();
    std::fs::write(
        &path,
        r#"{ "listen": { "port": 0 }, "auditLog": "", "harnesses": { "codex": { "model": "codex/gpt-7" } } }"#,
    )
    .unwrap();
    tokio::time::sleep(every * 10).await;
    assert_eq!(state.cfg().harnesses.codex.model, None);
    cache("wednesday", "gpt-7");
    until(&|c| c.harnesses.codex.model.as_deref() == Some("codex/gpt-7")).await;
    // Signed out, a list left half written holds nothing back.
    std::fs::write(&path, r#"{ "listen": { "port": 0 }, "auditLog": "" }"#).unwrap();
    until(&|c| c.harnesses.codex.model.is_none()).await;
    std::fs::write(home.join("models_cache.json"), r#"{ "models": ["#).unwrap();
    std::fs::remove_file(home.join("auth.json")).unwrap();
    until(&|c| !c.providers.contains_key("codex")).await;
    std::fs::remove_dir_all(&home).unwrap();
}
