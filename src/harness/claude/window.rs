//! The context window a Claude Code session may grow to, whatever ends up answering it.

use crate::config::{Config, Profile};

/// What the shim tells Claude Code so a session never outgrows the model that answers it.
#[derive(Debug, Default, PartialEq)]
pub struct ContextLimits {
    /// For `CLAUDE_CODE_MAX_CONTEXT_TOKENS`: the window Claude Code assumes for an unknown id.
    pub window: Option<u64>,
    /// For `CLAUDE_CODE_AUTO_COMPACT_WINDOW`: where Claude Code compacts, for every model id.
    pub auto_compact_at: Option<u64>,
}

/// Where Claude Code compacts a 1M model by itself
/// ([its docs](https://code.claude.com/docs/en/model-config#compaction-near-400k-on-a-1m-model)).
const CLAUDE_COMPACTS_AT: u64 = 400_000;

/// The least window Claude Code compacts at: it takes a smaller one as this.
pub const MIN_COMPACT_WINDOW: u64 = 100_000;

/// The smallest window among the models that can be handed the session's whole conversation: the
/// one it was launched with (`picked`: a mapped Claude id or a model), the models behind the
/// `sonnet`, `opus` and `fable` aliases, which `/model` switches to mid-session, and the models the router can
/// move it to (`onUsageLimit`, `stuck.model`). In a `profile` session those aliases mean the profile's models,
/// and Claude's usage limit never moves it.
/// Not `haiku`: Claude Code gives it its own short requests (titles, summaries, the Explore subagent's
/// fresh context), never the main conversation, so a small haiku window must not make an Opus session
/// compact early. `None` when none of them sets one, which leaves Claude Code's own defaults in charge.
///
/// Claude Code ignores `CLAUDE_CODE_MAX_CONTEXT_TOKENS` for ids it recognizes (the mapped ids are
/// Claude ids), so the auto-compact window is what actually bounds the session. Both get the same
/// value.
pub fn context_limits(
    cfg: &Config,
    picked: Option<&str>,
    profile: Option<&Profile>,
) -> ContextLimits {
    let s = &cfg.harnesses.claude;
    let window_of = |h: &str| cfg.resolve(h).map(|r| r.model.context_or_assumed());
    let own = ["sonnet", "opus", "fable"]
        .into_iter()
        .filter_map(|alias| match profile {
            Some(p) => Some(p.models.get(alias).unwrap_or(&p.model).as_str()),
            None => s.delegate(alias).map(String::as_str),
        })
        .chain(picked)
        .filter_map(window_of)
        .min();
    // A large model the router moves to must not push back where Claude Code compacts by itself.
    let moved_to = [
        s.on_usage_limit.as_deref().filter(|_| profile.is_none()),
        s.stuck.as_ref().map(|r| r.model.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter_map(window_of)
    .filter(|w| own.is_some() || *w < CLAUDE_COMPACTS_AT)
    .min();
    let window = own.into_iter().chain(moved_to).min();
    ContextLimits {
        window,
        auto_compact_at: window,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(claude: &str) -> Config {
        Config::parse(&format!(
            r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://x" }} }},
                  "models": {{ "a": {{ "provider": "p", "id": "x/a", "context": 256000 }},
                               "b": {{ "provider": "p", "id": "x/b", "context": 500000 }},
                               "small": {{ "provider": "p", "id": "x/s", "context": 128000 }},
                               "c": {{ "provider": "p", "id": "x/c" }} }},
                  "harnesses": {{ "claude": {claude} }} }}"#
        ))
        .unwrap()
    }

    #[test]
    fn the_launched_model_and_the_sonnet_and_opus_models_bound_the_session() {
        let c = cfg(
            r#"{ "models": { "claude-sonnet-5-5": "b", "claude-fable-5-1": "small", "opus": "a" } }"#,
        );
        assert_eq!(
            context_limits(&c, Some("b"), None),
            ContextLimits {
                window: Some(256000),
                auto_compact_at: Some(256000)
            }
        );
        // Another mapped Claude id the session was not launched on does not count.
        assert_eq!(context_limits(&c, None, None).window, Some(256000));
        assert_eq!(context_limits(&c, Some("small"), None).window, Some(128000));
    }

    #[test]
    fn the_usage_limit_model_bounds_the_session_but_never_widens_it() {
        let window = |claude: &str| context_limits(&cfg(claude), None, None).window;
        // Smaller than where Claude Code compacts by itself: it must fit what the session grew to.
        assert_eq!(window(r#"{ "onUsageLimit": "a" }"#), Some(256000));
        assert_eq!(window(r#"{ "stuck": { "model": "a" } }"#), Some(256000));
        // A larger one leaves Claude Code's default alone, and only tightens what the others set.
        assert_eq!(window(r#"{ "onUsageLimit": "b" }"#), None);
        assert_eq!(
            window(r#"{ "models": { "sonnet": "a" }, "onUsageLimit": "b" }"#),
            Some(256000)
        );
        assert_eq!(
            window(r#"{ "models": { "sonnet": "b" }, "onUsageLimit": "small" }"#),
            Some(128000)
        );
    }

    #[test]
    fn a_profile_is_bounded_by_its_own_models() {
        let mut c = cfg(r#"{ "models": { "sonnet": "small" }, "onUsageLimit": "small" }"#);
        c.profiles.insert(
            "u".into(),
            serde_json::from_str(
                r#"{ "model": "b", "models": { "haiku": "small", "opus": "a" } }"#,
            )
            .unwrap(),
        );
        let window = |picked| context_limits(&c, picked, c.profiles.get("u")).window;
        // The `opus` exception bounds it; the global `sonnet`, a small haiku and `onUsageLimit` do not.
        assert_eq!(window(None), Some(256000));
        assert_eq!(window(Some("small")), Some(128000));
    }

    #[test]
    fn a_small_haiku_does_not_shrink_the_session() {
        let c = cfg(r#"{ "models": { "haiku": "small", "sonnet": "b" } }"#);
        assert_eq!(context_limits(&c, None, None).window, Some(500000));
        // `/model fable` can move the conversation, so its window counts.
        let c = cfg(r#"{ "models": { "fable": "small", "sonnet": "b" } }"#);
        assert_eq!(context_limits(&c, None, None).window, Some(128000));
    }

    #[test]
    fn an_unknown_window_is_assumed() {
        let c = cfg(r#"{ "models": { "sonnet": "c" } }"#);
        let assumed = crate::config::ASSUMED_CONTEXT;
        assert_eq!(
            context_limits(&c, Some("c"), None),
            ContextLimits {
                window: Some(assumed),
                auto_compact_at: Some(assumed)
            }
        );
        // A launch model that is not one of ours adds nothing; the mapped sonnet still counts.
        assert_eq!(
            context_limits(&c, Some("claude-opus-5-5"), None).window,
            Some(assumed)
        );
        assert_eq!(
            context_limits(&cfg("{}"), Some("claude-opus-5-5"), None),
            ContextLimits::default()
        );
    }
}
