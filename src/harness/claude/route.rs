//! Which model a Claude Code request is for: a delegate id, a picker entry, or a handle.

use super::mode::{self, Mode};
use super::settings::DELEGATE_IDS;
use crate::config::Config;
use serde_json::{Value, json};

pub enum Route {
    /// Claude itself, with the model id to send (`None`: as the client asked).
    Native(Option<String>),
    /// A configured model, and the Claude model to answer from if its provider fails (opt-in).
    Tap {
        handle: String,
        fallback: Option<String>,
    },
}

pub fn route(cfg: &Config, body: &Value) -> Route {
    let model = body["model"].as_str().unwrap_or("");
    let s = &cfg.harnesses.claude;
    let session = mode::session_of(body);
    if let Some((alias, _)) = DELEGATE_IDS.iter().find(|(_, id)| *id == model) {
        let claude = s.native.get(alias).cloned().expect("known alias");
        let target = s
            .delegate
            .as_ref()
            .and_then(|d| d.get(alias))
            .filter(|_| mode::effective(session.as_deref()) != Mode::Claude);
        return match target {
            Some(handle) => Route::Tap {
                handle: handle.clone(),
                fallback: s.fallback_to_claude.then_some(claude),
            },
            None => Route::Native(Some(claude)),
        };
    }
    // A picker entry stands for a Claude id, so like the aliases it moves to Claude when the
    // session asked for that. The id the client sent is already the one Anthropic knows.
    if s.picker.contains_key(model) && mode::effective(session.as_deref()) == Mode::Claude {
        return Route::Native(None);
    }
    let handle = s.picker.get(model).map(String::as_str).unwrap_or(model);
    Route::Tap {
        handle: handle.into(),
        fallback: None,
    }
}

/// Where a session's requests for `model` end up, for `status`: modmate or Claude, and which model.
pub fn explain(cfg: &Config, model: &str, session: Option<&str>) -> Value {
    let user_id = json!({ "session_id": session }).to_string();
    // `/model sonnet` is the alias Claude Code resolves to the delegate id.
    let sent = DELEGATE_IDS
        .iter()
        .find(|(alias, _)| *alias == model)
        .map_or(model, |(_, id)| *id);
    let body = json!({ "model": sent, "metadata": { "user_id": user_id } });
    let claude = |id: &str| json!({ "model": model, "via": "claude", "claudeModel": id });
    match route(cfg, &body) {
        Route::Native(id) => claude(id.as_deref().unwrap_or(model)),
        Route::Tap { handle, .. } => match cfg.resolve(&handle) {
            Some(r) => json!({
                "model": model,
                "via": "modmate",
                "handle": r.handle,
                "upstreamModel": r.model.id,
                "name": r.model.name,
                "provider": r.provider_name,
                "reasoning": r.model.reasoning.is_some(),
                "vision": r.model.vision,
                "imageModel": r.model.image_model,
            }),
            None => claude(model),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explain_says_whether_modmate_or_claude_answers() {
        let cfg = Config::parse(
            r#"{ "providers": { "p": { "format": "openai", "baseUrl": "http://x" } },
                 "models": { "A": { "provider": "p", "id": "vendor/a", "vision": false } },
                 "harnesses": { "claude": { "delegate": { "sonnet": "A" }, "picker": { "claude-haiku-5-5": "A" } } } }"#,
        )
        .unwrap();
        let e = |m: &str| explain(&cfg, m, None);
        assert_eq!(e("modmate-sonnet")["handle"], "A");
        assert_eq!(e("claude-haiku-5-5")["upstreamModel"], "vendor/a");
        assert_eq!(e("claude-opus-5-5")["via"], "claude");
        assert_eq!(e("modmate-opus")["via"], "claude");
        assert_eq!(e("sonnet")["handle"], "A");
    }
}
