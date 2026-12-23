//! The Claude plan's usage limit. While Anthropic says it is reached, requests for Claude's models go
//! to the model `harnesses.claude.onUsageLimit` names; at the reset they go to Claude again. The
//! `anthropic-ratelimit-unified-*` headers are what Claude Code itself reads; they are not in
//! Anthropic's documentation ([ADR 0033](../../docs/adr/0033-carry-on-at-the-usage-limit.md)).

use super::{App, now_ms, retryable, serve, switch};
use crate::config::Config;
use crate::harness::claude::Route;
use crate::mode::{self, Mode};
use axum::body::Body;
use axum::extract::State;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// The limits reached: the model family each covers (`None`: every Claude model) and until when (Unix s).
/// In memory: after a restart the first request learns of the limit again.
#[derive(Default)]
pub(super) struct Limits(Mutex<Vec<(Option<String>, u64)>>);

impl Limits {
    pub(super) fn reached(&self, model: &str, now: u64) -> bool {
        limited_until(&self.json(), Some(model), now).is_some()
    }

    /// The limits as the router's health check tells them, for `mmate status`.
    pub(super) fn json(&self) -> Value {
        let limits = self.0.lock().unwrap();
        limits
            .iter()
            .map(|(family, until)| json!({ "family": family, "until": until }))
            .collect()
    }

    /// Records the limit a reply of Anthropic's to a request for `model` tells of; `false` when it
    /// is none (any other 429 is Claude Code's to retry).
    fn record(&self, model: &str, status: StatusCode, headers: &HeaderMap, now: u64) -> bool {
        let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let number = |name: &str| text(name).and_then(|v| v.parse::<u64>().ok());
        if status != StatusCode::TOO_MANY_REQUESTS
            || text("anthropic-ratelimit-unified-status") != Some("rejected")
        {
            return false;
        }
        let Some(until) = number("anthropic-ratelimit-unified-reset")
            .or_else(|| number("retry-after").map(|s| now + s))
        else {
            return false;
        };
        // `five_hour` and `seven_day` cover the account. Every other claim (`seven_day_opus` and
        // names that do not say their model) is held to the family of the model that was refused:
        // another family that is limited too says so with its own 429.
        let family = match text("anthropic-ratelimit-unified-representative-claim") {
            Some("five_hour" | "seven_day") => None,
            _ => ["fable", "opus", "sonnet", "haiku"]
                .into_iter()
                .find(|family| model.contains(family))
                .map(str::to_string),
        };
        let mut limits = self.0.lock().unwrap();
        limits.retain(|(other, until)| *other != family && *until > now);
        // A clock of ours ahead of Anthropic's must not send the next request straight back.
        limits.push((family, until.max(now + 10)));
        true
    }
}

/// Until when (Unix s) one of the `limits` a router tells covers the Claude model `model`; with no
/// model, until when any does. `None` when none does at `now`.
pub fn limited_until(limits: &Value, model: Option<&str>, now: u64) -> Option<u64> {
    limits
        .as_array()?
        .iter()
        .filter(|l| {
            let family = l["family"].as_str();
            family.is_none_or(|f| model.is_none_or(|m| m.contains(f)))
        })
        .filter_map(|l| l["until"].as_u64())
        .filter(|until| *until > now)
        .max()
}

/// The Claude model a request would be answered by. `None` for one of the user's models, and in
/// `native` mode, where the session asked for Claude alone.
pub(super) fn claude_model(cfg: &Config, route: Route, body: &Value) -> Option<String> {
    let session = mode::session_of(body);
    if mode::effective("claude", session.as_deref()) == Mode::Native {
        return None;
    }
    match route {
        Route::Native(id) => {
            Some(id.unwrap_or_else(|| body["model"].as_str().unwrap_or("").into()))
        }
        Route::Tap { handle, .. } => {
            (cfg.resolve(&handle).is_none() && handle.starts_with("claude-")).then_some(handle)
        }
    }
}

/// Answers a request for the Claude model `claude`: by Claude, and by the model `instead` while
/// Claude's limit is reached. The way back needs nothing: Anthropic does not know the thread of a
/// reply it did not write, so Claude Code sends the whole conversation and drops the thinking blocks
/// Anthropic then refuses.
pub(super) async fn answer(
    app: Arc<App>,
    parts: &Parts,
    body: Value,
    claude: &str,
    instead: &str,
) -> Response<Body> {
    let now = now_ms() / 1000;
    if !app.limits.reached(claude, now) {
        let res = serve(State(app.clone()), switch::request(parts, &body)).await;
        let res = retryable(res).await;
        // `stuck` may have asked a stronger Claude model, and then the limit is that one's.
        let asked = res.headers().get("x-mmate-model");
        let asked = asked.and_then(|v| v.to_str().ok()).unwrap_or(claude);
        if !app.limits.record(asked, res.status(), res.headers(), now) {
            return res;
        }
    }
    switch::to(app, parts, body, instead).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn rejected(claim: &str, reset: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            "anthropic-ratelimit-unified-status",
            HeaderValue::from_static("rejected"),
        );
        h.insert(
            "anthropic-ratelimit-unified-representative-claim",
            HeaderValue::from_str(claim).unwrap(),
        );
        h.insert(
            "anthropic-ratelimit-unified-reset",
            HeaderValue::from_str(reset).unwrap(),
        );
        h
    }

    #[test]
    fn a_limit_lasts_until_its_reset_and_covers_its_models() {
        let l = Limits::default();
        let too_many = StatusCode::TOO_MANY_REQUESTS;
        // Another 429, and a rejected reply that is not a 429, are not the plan's limit.
        let opus = "claude-opus-5-5";
        assert!(!l.record(opus, too_many, &HeaderMap::new(), 100));
        assert!(!l.record(opus, StatusCode::OK, &rejected("five_hour", "500"), 100));
        assert!(l.record(opus, too_many, &rejected("seven_day_opus", "500"), 100));
        assert!(l.reached(opus, 101));
        assert!(!l.reached("claude-haiku-5-5", 101));
        assert!(!l.reached("claude-opus-5-5", 500));
        assert!(l.record(opus, too_many, &rejected("five_hour", "900"), 600));
        assert!(l.reached("claude-haiku-5-5", 899));
        assert!(!l.reached("claude-haiku-5-5", 900));
        // A reset that our clock says is past still holds for a moment.
        assert!(l.record(opus, too_many, &rejected("five_hour", "900"), 1000));
        assert!(l.reached("claude-haiku-5-5", 1005));
        // A claim that names no model holds the refused one's family.
        let claim = rejected("seven_day_overage_included", "3000");
        assert!(l.record("claude-fable-5-1", too_many, &claim, 2000));
        assert!(l.reached("claude-fable-5-2", 2001));
        assert!(!l.reached("claude-sonnet-5-6", 2001));
    }
}
