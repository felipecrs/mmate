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

/// The smallest window among the models one session can reach: the one it was launched with
/// (`picked`: a picker entry or a handle), every `picker` entry (Claude Code can switch to any of
/// them) and every configured `delegate` alias (the aliases can be used at any time). `None` when
/// no reachable model declares a window, which leaves Claude Code's own defaults in charge.
///
/// Claude Code ignores `CLAUDE_CODE_MAX_CONTEXT_TOKENS` for ids it recognizes (the picker entries
/// are Claude ids), so the auto-compact window is what actually bounds the session. Both get the
/// same smallest value, which is why a session on a model with a bigger window compacts early.
pub fn context_limits(cfg: &Config, picked: Option<&str>) -> ContextLimits {
    let s = &cfg.harnesses.claude;
    let mut handles: Vec<&str> = s.picker.values().map(String::as_str).collect();
    if let Some(d) = &s.delegate {
        for alias in ["haiku", "sonnet", "opus"] {
            if let Some(handle) = d.get(alias) {
                handles.push(handle);
            }
        }
    }
    handles.extend(picked);
    let window = handles
        .iter()
        .filter_map(|h| cfg.resolve(h).and_then(|r| r.model.context))
        .min();
    ContextLimits {
        window,
        auto_compact_at: window,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(extra: &str) -> Config {
        Config::parse(&format!(
            r#"{{ "providers": {{ "p": {{ "format": "anthropic", "baseUrl": "http://x" }} }},
                "models": {{ "a": {{ "provider": "p", "id": "x/a", "context": 256000 }},
                            "b": {{ "provider": "p", "id": "x/b", "context": 500000 }},
                            "c": {{ "provider": "p", "id": "x/c" }} }}{extra} }}"#
        ))
        .unwrap()
    }

    #[test]
    fn the_smallest_reachable_window_wins() {
        let c = cfg(
            r#", "harnesses": { "claude": { "picker": { "claude-sonnet-5-5": "a", "claude-haiku-5-5": "b" }, "delegate": { "haiku": "b" } } }"#,
        );
        let l = context_limits(&c, Some("claude-sonnet-5-5"));
        assert_eq!(
            l,
            ContextLimits {
                window: Some(256000),
                auto_compact_at: Some(256000)
            }
        );
    }

    #[test]
    fn a_session_without_a_picked_model_is_still_covered() {
        let c = cfg(
            r#", "harnesses": { "claude": { "picker": { "claude-sonnet-5-5": "b" }, "delegate": { "sonnet": "a" } } }"#,
        );
        assert_eq!(context_limits(&c, None).window, Some(256000));
    }

    #[test]
    fn models_without_a_window_do_not_block_the_smallest_one() {
        let c = cfg(
            r#", "harnesses": { "claude": { "picker": { "claude-sonnet-5-5": "c", "claude-haiku-5-5": "b" } } }"#,
        );
        assert_eq!(
            context_limits(&c, Some("claude-sonnet-5-5")).window,
            Some(500000)
        );
        assert_eq!(context_limits(&c, None).window, Some(500000));
    }

    #[test]
    fn nothing_reachable_means_no_limit() {
        let c = cfg(r#", "harnesses": { "claude": { "picker": { "claude-sonnet-5-5": "c" } } }"#);
        assert_eq!(
            context_limits(&c, Some("claude-sonnet-5-5")),
            ContextLimits::default()
        );
        assert_eq!(
            context_limits(&c, Some("claude-opus-5-5")),
            ContextLimits::default()
        );
    }
}
