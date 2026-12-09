//! Which model a Claude Code request is for: a delegate id, a picker entry, or a handle.

use super::mode::{self, Mode};
use super::settings::DELEGATE_IDS;
use crate::config::{CLAUDE_LEVELS, Config};
use serde_json::{Value, json};
use std::collections::BTreeMap;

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
    let session = mode::session_of(body);
    route_in(cfg, body, mode::effective(session.as_deref()))
}

fn route_in(cfg: &Config, body: &Value, mode: Mode) -> Route {
    let model = body["model"].as_str().unwrap_or("");
    let s = &cfg.harnesses.claude;
    if let Some((alias, _)) = DELEGATE_IDS.iter().find(|(_, id)| *id == model) {
        let claude = s.native.get(alias).cloned().expect("known alias");
        let target = s
            .delegate
            .as_ref()
            .and_then(|d| d.get(alias))
            .filter(|_| mode != Mode::Claude);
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
    if s.picker.contains_key(model) && mode == Mode::Claude {
        return Route::Native(None);
    }
    let handle = s.picker.get(model).map(String::as_str).unwrap_or(model);
    Route::Tap {
        handle: handle.into(),
        fallback: None,
    }
}

/// Where a session's requests for `model` end up, for `status`: mmate or Claude, and which model.
pub fn explain(cfg: &Config, model: &str, session: Option<&str>) -> Value {
    explain_in(cfg, model, session, mode::effective(session))
}

fn explain_in(cfg: &Config, model: &str, session: Option<&str>, mode: Mode) -> Value {
    let user_id = json!({ "session_id": session }).to_string();
    // `/model sonnet` is the alias Claude Code resolves to the delegate id.
    let sent = DELEGATE_IDS
        .iter()
        .find(|(alias, _)| *alias == model)
        .map_or(model, |(_, id)| *id);
    let body = json!({ "model": sent, "metadata": { "user_id": user_id } });
    let claude = |id: &str| json!({ "model": model, "via": "claude", "claudeModel": id, "effort": null, "context": null, "maxOutput": null });
    match route_in(cfg, &body, mode) {
        Route::Native(id) => claude(id.as_deref().unwrap_or(model)),
        Route::Tap { handle, .. } => match cfg.resolve(&handle) {
            Some(r) => {
                let effort = r.model.reasoning.as_ref().map(|re| {
                    json!(
                        CLAUDE_LEVELS
                            .iter()
                            .map(|l| (*l, re.level_for(l)))
                            .collect::<BTreeMap<_, _>>()
                    )
                });
                json!({
                    "model": model,
                    "via": "mmate",
                    "handle": r.handle,
                    "upstreamModel": r.model.id,
                    "name": r.model.name,
                    "provider": r.provider_name,
                    "reasoning": r.model.reasoning.is_some(),
                    "vision": r.model.vision,
                    "imageModel": r.model.image_model,
                    "effort": effort,
                    "context": r.model.context,
                    "maxOutput": r.model.max_output,
                })
            }
            None => claude(model),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explain_says_whether_mmate_or_claude_answers() {
        let cfg = Config::parse(
            r#"{ "custom": { "providers": { "p": { "format": "openai", "baseUrl": "http://x" } }, "models": { "A": { "provider": "p", "id": "vendor/a", "vision": false, "context": 200000, "maxOutput": 64000,
                                    "reasoning": { "levels": ["low", "high", "medium", "max"], "map": { "xhigh": "max" } } } } },
                 
                 "harnesses": { "claude": { "delegate": { "sonnet": "A" }, "picker": { "claude-haiku-5-5": "A" } } } }"#,
        )
        .unwrap();
        let e = |m: &str| explain_in(&cfg, m, None, Mode::Models);
        assert_eq!(e("mmate-sonnet")["handle"], "custom/A");
        assert_eq!(e("claude-haiku-5-5")["upstreamModel"], "vendor/a");
        assert_eq!(e("claude-opus-5-5")["via"], "claude");
        assert_eq!(e("mmate-opus")["via"], "claude");
        assert_eq!(e("sonnet")["handle"], "custom/A");
        let tap = e("sonnet");
        assert_eq!(tap["context"], 200000);
        assert_eq!(tap["maxOutput"], 64000);
        let effort: Vec<(&str, &str)> = CLAUDE_LEVELS
            .iter()
            .map(|l| (*l, tap["effort"][l].as_str().unwrap()))
            .collect();
        assert_eq!(
            effort,
            [
                ("low", "low"),
                ("medium", "high"),
                ("high", "medium"),
                ("xhigh", "max"),
                ("max", "max")
            ]
        );
        let native = e("claude-opus-5-5");
        assert_eq!(native["effort"], serde_json::Value::Null);
        assert_eq!(native["context"], serde_json::Value::Null);
        assert_eq!(native["maxOutput"], serde_json::Value::Null);
    }
}
