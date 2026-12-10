//! The context window a Claude Code session may grow to, whatever ends up answering it.

use crate::config::Config;

/// What the shim tells Claude Code so a session never outgrows the model that answers it.
#[derive(Debug, Default, PartialEq)]
pub struct ContextLimits {
    /// For `CLAUDE_CODE_MAX_CONTEXT_TOKENS`: the window Claude Code assumes for an unknown id.
    pub window: Option<u64>,
    /// For `CLAUDE_CODE_AUTO_COMPACT_WINDOW`: where Claude Code compacts, for every model id.
    pub auto_compact_at: Option<u64>,
}

/// The smallest window among the models that can be handed the session's whole conversation: the
/// one it was launched with (`picked`: a mapped Claude id or a model), and the models behind the
/// `sonnet` and `opus` aliases, which `/model` switches to mid-session. Not `haiku`: Claude Code
/// gives it its own short requests (titles, summaries, the Explore subagent's fresh context), never
/// the main conversation, so a small haiku window must not make an Opus session compact early.
/// `None` when none of them declares a window, which leaves Claude Code's own defaults in charge.
///
/// Claude Code ignores `CLAUDE_CODE_MAX_CONTEXT_TOKENS` for ids it recognizes (the mapped ids are
/// Claude ids), so the auto-compact window is what actually bounds the session. Both get the same
/// value.
pub fn context_limits(cfg: &Config, picked: Option<&str>) -> ContextLimits {
    let s = &cfg.harnesses.claude;
    let window = ["sonnet", "opus"]
        .into_iter()
        .filter_map(|alias| s.delegate(alias).map(String::as_str))
        .chain(picked)
        .filter_map(|h| cfg.resolve(h).map(|r| r.model.context_or_assumed()))
        .min();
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
            context_limits(&c, Some("b")),
            ContextLimits {
                window: Some(256000),
                auto_compact_at: Some(256000)
            }
        );
        // Another mapped Claude id the session was not launched on does not count.
        assert_eq!(context_limits(&c, None).window, Some(256000));
        assert_eq!(context_limits(&c, Some("small")).window, Some(128000));
    }

    #[test]
    fn a_small_haiku_does_not_shrink_the_session() {
        let c = cfg(r#"{ "models": { "haiku": "small", "sonnet": "b" } }"#);
        assert_eq!(context_limits(&c, None).window, Some(500000));
    }

    #[test]
    fn an_unknown_window_is_assumed() {
        let c = cfg(r#"{ "models": { "sonnet": "c" } }"#);
        let assumed = crate::config::ASSUMED_CONTEXT;
        assert_eq!(
            context_limits(&c, Some("c")),
            ContextLimits {
                window: Some(assumed),
                auto_compact_at: Some(assumed)
            }
        );
        // A launch model that is not one of ours adds nothing; the mapped sonnet still counts.
        assert_eq!(
            context_limits(&c, Some("claude-opus-5-5")).window,
            Some(assumed)
        );
        assert_eq!(
            context_limits(&cfg("{}"), Some("claude-opus-5-5")),
            ContextLimits::default()
        );
    }
}
