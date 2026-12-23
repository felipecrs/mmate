//! The Claude plan's usage limit. While Anthropic says it is reached, requests for Claude's models go
//! to the model `harnesses.claude.onUsageLimit` names; at the reset they go to Claude again. The
//! `anthropic-ratelimit-unified-*` headers are what Claude Code itself reads; they are not in
//! Anthropic's documentation.

use super::{App, handle, json_response, now_ms, retryable, serve};
use crate::config::Config;
use crate::harness::claude::Route;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Request, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// The limits reached: the models each covers (`None`: every Claude model) and until when (Unix s).
/// In memory: after a restart the first request learns of the limit again, and Anthropic does not
/// count a request it rejects.
#[derive(Default)]
pub(super) struct Limits(Mutex<Vec<(Option<String>, u64)>>);

impl Limits {
    fn reached(&self, model: &str, now: u64) -> bool {
        let mut limits = self.0.lock().unwrap();
        limits.retain(|(_, until)| *until > now);
        limits
            .iter()
            .any(|(family, _)| family.as_deref().is_none_or(|f| model.contains(f)))
    }

    /// Records the limit a reply of Anthropic's tells of; `false` when it is none (any other 429
    /// is Claude Code's to retry).
    fn record(&self, status: StatusCode, headers: &HeaderMap, now: u64) -> bool {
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
        // `seven_day_opus` covers Opus only; `five_hour` and `seven_day` cover everything.
        let family = text("anthropic-ratelimit-unified-representative-claim")
            .and_then(|claim| claim.strip_prefix("seven_day_"))
            .map(str::to_string);
        let mut limits = self.0.lock().unwrap();
        limits.retain(|(other, _)| *other != family);
        // A clock of ours ahead of Anthropic's must not send the next request straight back.
        limits.push((family, until.max(now + 10)));
        true
    }
}

/// The Claude model a request would be answered by, `None` for one of the user's models.
pub(super) fn claude_model(cfg: &Config, route: Route, body: &Value) -> Option<String> {
    let asked = || body["model"].as_str().unwrap_or("").to_string();
    match route {
        Route::Native(id) => Some(id.unwrap_or_else(asked)),
        Route::Tap { handle, .. } => {
            (cfg.resolve(&handle).is_none() && handle.starts_with("claude-")).then_some(handle)
        }
    }
}

/// Answers a request for the Claude model `claude`: by Claude, and by the model `instead` while
/// Claude's limit is reached.
pub(super) async fn answer(
    app: Arc<App>,
    parts: &Parts,
    mut body: Value,
    claude: &str,
    instead: &str,
) -> Response<Body> {
    let request = |body: &Value| {
        let mut r = Request::new(Body::from(Bytes::from(body.to_string())));
        *r.method_mut() = parts.method.clone();
        *r.uri_mut() = parts.uri.clone();
        *r.headers_mut() = parts.headers.clone();
        r.headers_mut().remove("content-length");
        r
    };
    let now = now_ms() / 1000;
    if !app.limits.reached(claude, now) {
        let res = retryable(serve(State(app.clone()), request(&body)).await).await;
        if !app.limits.record(res.status(), res.headers(), now) {
            return res;
        }
    }
    // Claude Code keeps the conversation in a thread on Anthropic's side and sends only the new
    // messages (`continue`). No other model sees that thread, so Claude Code is asked for the whole
    // conversation the way Anthropic asks. The way back needs nothing: Anthropic answers the same for
    // a reply it did not write, and Claude Code drops the thinking blocks Anthropic then refuses.
    if body["thread"]["type"] == "continue" {
        return json_response(
            StatusCode::NOT_FOUND,
            &json!({ "type": "error", "error": {
                "type": "not_found_error",
                "message": "mmate: Claude's usage limit is reached, send the whole conversation",
                "details": { "error_code": "thread_not_found" },
            } }),
        );
    }
    body["model"] = Value::String(instead.to_string());
    // Through `handle`, so the model's own `fallback` list applies.
    let mut res = Box::pin(handle(State(app), request(&body))).await;
    if let Ok(v) = HeaderValue::from_str(instead)
        && !res.headers().contains_key("x-mmate-model")
    {
        res.headers_mut().insert("x-mmate-model", v);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(!l.record(too_many, &HeaderMap::new(), 100));
        assert!(!l.record(StatusCode::OK, &rejected("five_hour", "500"), 100));
        assert!(l.record(too_many, &rejected("seven_day_opus", "500"), 100));
        assert!(l.reached("claude-opus-5-5", 101));
        assert!(!l.reached("claude-haiku-5-5", 101));
        assert!(!l.reached("claude-opus-5-5", 500));
        assert!(l.record(too_many, &rejected("five_hour", "900"), 600));
        assert!(l.reached("claude-haiku-5-5", 899));
        assert!(!l.reached("claude-haiku-5-5", 900));
        // A reset that our clock says is past still holds for a moment.
        assert!(l.record(too_many, &rejected("five_hour", "900"), 1000));
        assert!(l.reached("claude-haiku-5-5", 1005));
    }
}
