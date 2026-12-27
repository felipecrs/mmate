//! Which model a Claude Code request is for: an alias id, a mapped Claude id, or a model.

use super::settings::DELEGATE_IDS;
use crate::config::{CLAUDE_LEVELS, Config, Profile};
use crate::mode::{self, Mode};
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

/// The mode a session's requests are routed in. A profile session asked for your models when it started, so the
/// saved modes are for other sessions: only `mmate mode --session` changes its route.
pub fn mode_of(session: Option<&str>, profile: Option<&Profile>) -> Mode {
    match profile {
        Some(_) => mode::of_session(session).unwrap_or(Mode::On),
        None => mode::effective("claude", session),
    }
}

/// The model `profile` answers a request for `model` with: any Claude model id or alias, its `models` entry (by id,
/// else by family) or else its `model`. `None` for a model of your own, which stays as asked.
pub fn profile_model<'a>(cfg: &Config, profile: &'a Profile, model: &str) -> Option<&'a str> {
    if model == profile.model {
        return Some(&profile.model);
    }
    // Your own names stay. A `claude-` id is not one, even as a key of `models`: Claude Code sends those on its own.
    let own = !model.starts_with("claude-")
        && !profile.models.contains_key(model)
        && cfg.handle(model).is_some();
    if own || profile.keep.as_deref() == Some(model) {
        return None;
    }
    let alias = DELEGATE_IDS.iter().find(|(alias, id)| {
        *id == model || *alias == model || (model.starts_with("claude-") && model.contains(alias))
    });
    let claude = alias.is_some()
        || model.starts_with("claude-")
        || cfg.harnesses.claude.models.contains_key(model);
    claude.then(|| {
        profile
            .models
            .get(model)
            .or_else(|| alias.and_then(|(alias, _)| profile.models.get(*alias)))
            .unwrap_or(&profile.model)
            .as_str()
    })
}

pub fn route(cfg: &Config, body: &Value, profile: Option<&Profile>) -> Route {
    let session = mode::session_of(body);
    route_in(cfg, body, mode_of(session.as_deref(), profile), profile)
}

fn route_in(cfg: &Config, body: &Value, mode: Mode, profile: Option<&Profile>) -> Route {
    let model = body["model"].as_str().unwrap_or("");
    let s = &cfg.harnesses.claude;
    // A profile answers for Claude, so never from Claude, `fallbackToNative` or not. A session switched to
    // `native` asks for Claude again.
    if let Some(handle) = profile
        .filter(|_| mode != Mode::Native)
        .and_then(|p| profile_model(cfg, p, model))
    {
        return Route::Tap {
            handle: handle.into(),
            fallback: None,
        };
    }
    if let Some((alias, _)) = DELEGATE_IDS.iter().find(|(_, id)| *id == model) {
        let claude = s.native.get(alias).cloned().expect("known alias");
        let target = s.delegate(alias).filter(|_| mode != Mode::Native);
        return match target {
            Some(handle) => Route::Tap {
                handle: handle.clone(),
                fallback: s.fallback_to_native.then_some(claude),
            },
            None => Route::Native(Some(claude)),
        };
    }
    // A mapped Claude id stands for Claude, so like the aliases it moves to Claude when the
    // session asked for that. The id the client sent is already the one Anthropic knows.
    if s.models.contains_key(model) && mode == Mode::Native {
        return Route::Native(None);
    }
    // A Claude model that is not listed by id (a newer Sonnet than the one you mapped) follows its
    // family: the `haiku`, `sonnet`, `opus` or `fable` entry of `harnesses.claude.models`, else Claude as asked.
    // A key of `models` is yours, whatever its name reads like.
    if !s.models.contains_key(model)
        && cfg.handle(model).is_none()
        && model.starts_with("claude-")
        && let Some((alias, _)) = DELEGATE_IDS.iter().find(|(alias, _)| model.contains(alias))
    {
        return match s.delegate(alias).filter(|_| mode != Mode::Native) {
            Some(handle) => Route::Tap {
                handle: handle.clone(),
                fallback: s.fallback_to_native.then(|| model.to_string()),
            },
            None => Route::Native(None),
        };
    }
    let handle = s.models.get(model).map(String::as_str).unwrap_or(model);
    Route::Tap {
        handle: handle.into(),
        fallback: None,
    }
}

/// The user's model a request for `model` goes to while mmate routes it, through `models` or by name.
pub fn users_model(cfg: &Config, model: &str, profile: Option<&Profile>) -> Option<String> {
    match route_in(cfg, &json!({ "model": model }), Mode::On, profile) {
        Route::Tap { handle, .. } => cfg.resolve(&handle).map(|r| r.handle.to_string()),
        Route::Native(_) => None,
    }
}

/// Where a session's requests for `model` end up, for `status`: mmate or Claude, and which model.
pub fn explain(
    cfg: &Config,
    model: &str,
    session: Option<&str>,
    profile: Option<&Profile>,
) -> Value {
    explain_in(cfg, model, session, mode_of(session, profile), profile)
}

fn explain_in(
    cfg: &Config,
    model: &str,
    session: Option<&str>,
    mode: Mode,
    profile: Option<&Profile>,
) -> Value {
    let user_id = json!({ "session_id": session }).to_string();
    // `/model sonnet` is the alias Claude Code resolves to the delegate id.
    let sent = DELEGATE_IDS
        .iter()
        .find(|(alias, _)| *alias == model)
        .map_or(model, |(_, id)| *id);
    let body = json!({ "model": sent, "metadata": { "user_id": user_id } });
    let claude = |id: &str| json!({ "model": model, "via": "claude", "claudeModel": id, "effort": null, "context": null, "maxOutput": null });
    match route_in(cfg, &body, mode, profile) {
        Route::Native(id) => claude(id.as_deref().unwrap_or(model)),
        Route::Tap { handle, .. } => match cfg.resolve(&handle) {
            Some(r) => {
                let effort = r.model.reasoning.as_ref().map(|re| {
                    json!(
                        CLAUDE_LEVELS
                            .iter()
                            .map(|l| (*l, re.sent_for(l)))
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
    fn a_profile_answers_every_claude_model_and_keeps_your_names() {
        let cfg = Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "messages", "baseUrl": "http://x" } },
                 "models": { "big": { "provider": "p", "id": "v/big" }, "small": { "provider": "p", "id": "v/small" },
                             "other": { "provider": "p", "id": "v/other" }, "claude-paid": { "provider": "p", "id": "v/paid" },
                             "claude-kept": { "provider": "p", "id": "v/kept" } },
                 "harnesses": { "claude": { "models": { "sonnet": "other", "claude-opus-5-5": "other" }, "fallbackToNative": true } },
                 "profiles": { "u": { "model": "big", "models": { "haiku": "small", "fable": "other", "claude-opus-4-1": "other", "claude-kept": "claude-kept" } } } }"#,
        )
        .unwrap();
        let p = &cfg.profiles["u"];
        let answer = |model: &str, mode: Mode| match route_in(
            &cfg,
            &json!({ "model": model }),
            mode,
            Some(p),
        ) {
            Route::Tap { handle, fallback } => {
                assert_eq!(fallback, None, "{model}");
                Some(handle)
            }
            Route::Native(_) => None,
        };
        let on = |model: &str| answer(model, Mode::On);
        for id in [
            "claude-sonnet-5-5",
            "claude-opus-9-9",
            "claude-opus-5-5",
            "mmate-opus",
            "opus",
        ] {
            assert_eq!(on(id).as_deref(), Some("big"), "{id}");
        }
        assert_eq!(on("claude-haiku-4-5-20251001").as_deref(), Some("small"));
        assert_eq!(on("mmate-haiku").as_deref(), Some("small"));
        assert_eq!(on("claude-opus-4-1").as_deref(), Some("other"));
        assert_eq!(on("claude-fable-5-1").as_deref(), Some("other"));
        // A key of `models` named like a Claude id is still a Claude id, unless the profile lists it.
        assert_eq!(on("claude-paid").as_deref(), Some("big"));
        assert_eq!(on("claude-kept").as_deref(), Some("claude-kept"));
        // Your own names stay as asked, and a name that is nobody's is left to the usual rules.
        assert_eq!(on("other").as_deref(), Some("other"));
        assert_eq!(on("gpt-5").as_deref(), Some("gpt-5"));
        // A session switched to `native` gets Claude back.
        assert_eq!(answer("claude-haiku-5-5", Mode::Native), None);
    }

    #[test]
    fn explain_says_whether_mmate_or_claude_answers() {
        let cfg = Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x" } }, "models": { "A": { "provider": "p", "id": "vendor/a", "vision": false, "context": 200000, "maxOutput": 64000,
                                    "reasoning": { "levels": ["low", "high", "medium", "max"], "map": { "xhigh": "max" } } } },
                 "harnesses": { "claude": { "models": { "sonnet": "A", "fable": "A", "claude-haiku-5-5": "A" } } } }"#,
        )
        .unwrap();
        let e = |m: &str| explain_in(&cfg, m, None, Mode::On, None);
        assert_eq!(e("mmate-sonnet")["handle"], "A");
        assert_eq!(e("claude-haiku-5-5")["upstreamModel"], "vendor/a");
        assert_eq!(e("claude-opus-5-5")["via"], "claude");
        assert_eq!(e("mmate-opus")["via"], "claude");
        assert_eq!(e("sonnet")["handle"], "A");
        // Claude Code's own names: a Sonnet nobody listed by id follows the `sonnet` entry, an Opus
        // with no entry stays on Claude.
        assert_eq!(e("claude-sonnet-9-9")["handle"], "A");
        assert_eq!(e("claude-opus-9-9")["via"], "claude");
        assert_eq!(e("claude-fable-9-9")["handle"], "A");
        let native = explain_in(&cfg, "fable", None, Mode::Native, None);
        assert_eq!(native["claudeModel"], "claude-fable-5-2");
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
                ("medium", "medium"),
                ("high", "high"),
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
