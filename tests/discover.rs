//! Model discovery: a provider's `GET /models` list becomes `provider/<provider>/<id>` models, what the
//! provider's `models` and your own `models` set wins over it, and a provider that stops answering keeps
//! the models of its last list.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use mmate::config::Config;
use mmate::discover;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

struct Upstream {
    hits: AtomicUsize,
    broken: AtomicBool,
}

async fn models(State(u): State<Arc<Upstream>>) -> impl IntoResponse {
    u.hits.fetch_add(1, Ordering::SeqCst);
    if u.broken.load(Ordering::SeqCst) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": "down" })),
        );
    }
    (
        StatusCode::OK,
        Json(json!({ "data": [
            { "id": "z-ai/glm", "name": "Z.ai: GLM", "context_length": 1000,
              "architecture": { "input_modalities": ["text", "image"] },
              "top_provider": { "max_completion_tokens": 100 } },
            { "id": "plain" } ] })),
    )
}

fn config(base: &str) -> Config {
    Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{
              "or": {{ "api": "chat", "baseUrl": "{base}/v1" }},
              "fixed": {{ "api": "chat", "baseUrl": "http://127.0.0.1:1/v1", "discover": false,
                          "models": {{ "only": {{ "context": 7 }} }} }} }},
            "models": {{ "provider/or/plain": {{ "context": 55, "name": "Plain" }},
                         "mine": {{ "provider": "or", "id": "z-ai/glm", "fallback": ["provider/or/plain"] }} }} }}"#
    ))
    .unwrap_or_else(|e| panic!("{e}"))
}

// One test, because it points the process at a state folder of its own.
#[tokio::test]
async fn a_providers_list_is_read_kept_and_overridden() {
    let state = std::env::temp_dir().join(format!(
        "mmate José & Ana ñ -discover-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&state);
    // SAFETY: this is the only test of this file, so nothing else reads the environment meanwhile.
    unsafe { std::env::set_var("MMATE_STATE", &state) };

    let up = Arc::new(Upstream {
        hits: AtomicUsize::new(0),
        broken: AtomicBool::new(false),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/v1/models", get(models))
        .with_state(up.clone());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // Before the first refresh the provider has no models of its own, only the ones you wrote.
    let cfg = Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{ "or": {{ "api": "chat", "baseUrl": "{base}/v1" }} }} }}"#
    ))
    .unwrap();
    assert!(cfg.models.is_empty());
    let p = &cfg.providers["or"];
    assert!(
        discover::problem("or", p, false)
            .unwrap()
            .contains("mmate refresh")
    );

    // Naming a discovered model before its list exists is refused, and says what to run.
    let e = Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{ "or": {{ "api": "chat", "baseUrl": "{base}/v1" }} }},
            "defaultModel": "provider/or/plain" }}"#
    ))
    .unwrap_err();
    assert!(e.contains("mmate refresh"), "{e}");

    let first = Config::parse(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{
            "or": {{ "api": "chat", "baseUrl": "{base}/v1" }},
            "fixed": {{ "api": "chat", "baseUrl": "http://127.0.0.1:1/v1", "discover": false,
                        "models": {{ "only": {{ "context": 7 }} }} }} }} }}"#
    ))
    .unwrap();
    let outcomes = discover::refresh(&first, true).await;
    assert_eq!(
        outcomes.len(),
        1,
        "a provider with discover: false is not asked"
    );
    assert_eq!(
        (outcomes[0].models, outcomes[0].error.as_deref()),
        (2, None)
    );

    let cfg = config(&base);
    let glm = &cfg.models["provider/or/z-ai/glm"];
    assert_eq!(
        (glm.context, glm.max_output, glm.vision),
        (Some(1000), Some(100), true)
    );
    assert_eq!(glm.name.as_deref(), Some("Z.ai: GLM"));
    // Your `models` key changes a discovered model; the provider's own list says `only` is there.
    let plain = &cfg.models["provider/or/plain"];
    assert_eq!(
        (plain.context, plain.name.as_deref()),
        (Some(55), Some("Plain"))
    );
    assert_eq!(cfg.models["provider/fixed/only"].context, Some(7));
    assert_eq!(cfg.models["mine"].fallback, ["provider/or/plain"]);

    // A list that is fresh is not asked for again; a forced refresh is.
    let hits = up.hits.load(Ordering::SeqCst);
    assert!(discover::refresh(&cfg, false).await.is_empty());
    assert_eq!(up.hits.load(Ordering::SeqCst), hits);

    // When the provider stops answering, its last list stays and the error is shown.
    up.broken.store(true, Ordering::SeqCst);
    let outcomes = discover::refresh(&cfg, true).await;
    assert!(outcomes[0].error.as_deref().unwrap().contains("500"));
    assert_eq!(outcomes[0].models, 2);
    let cfg = config(&base);
    assert!(cfg.models.contains_key("provider/or/z-ai/glm"));
    let why = discover::problem("or", &cfg.providers["or"], true).unwrap();
    assert!(why.contains("could not be read"), "{why}");

    // A provider that moves to another address starts over: the old list is not its list.
    let moved = Config::parse(
        r#"{ "sources": { "codex": false }, "providers": { "or": { "api": "chat", "baseUrl": "http://127.0.0.1:1/v1" } } }"#,
    )
    .unwrap();
    assert!(moved.models.is_empty());
    let _ = std::fs::remove_dir_all(&state);
}
