//! The Claude plan's usage limit. While Anthropic says it is reached, requests for Claude's models go
//! to the model `harnesses.claude.onUsageLimit` names; at the reset they go to Claude again. The
//! `anthropic-ratelimit-unified-*` headers are what Claude Code itself reads; they are not in
//! Anthropic's documentation ([ADR 0033](../../docs/adr/0033-carry-on-at-the-usage-limit.md)).

use super::{App, now_ms, retryable, serve, switch};
use crate::config::Config;
use crate::harness::claude::Route;
use crate::mode::{self, Mode};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::request::Parts;
use axum::http::{HeaderMap, Response, StatusCode};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};

/// A limit Anthropic told of.
struct Limit {
    /// A hash of the credential the refused request carried: a limit is one account's.
    login: u64,
    /// The model family it covers (`None`: every Claude model).
    family: Option<String>,
    until: u64,
    /// The sessions it has moved, for `mmate status`.
    sessions: Vec<String>,
}

/// The limits reached. In memory: after a restart, or with a new login token, the first request learns
/// of the limit again.
#[derive(Default)]
pub(super) struct Limits(Mutex<Vec<Limit>>);

fn login(headers: &HeaderMap) -> u64 {
    let mut hasher = DefaultHasher::new();
    (headers.get("authorization"), headers.get("x-api-key")).hash(&mut hasher);
    hasher.finish()
}

/// Whether a reply of Anthropic's says the plan's limit is reached; any other 429 is Claude Code's to
/// retry.
pub(super) fn refused(status: StatusCode, headers: &HeaderMap) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        && headers
            .get("anthropic-ratelimit-unified-status")
            .is_some_and(|v| v == "rejected")
}

impl Limits {
    /// Whether a limit of this login's covers `model`; notes the session it then moves.
    fn reached(&self, login: u64, model: &str, session: Option<&str>, now: u64) -> bool {
        let mut limits = self.0.lock().unwrap();
        let mut reached = false;
        for limit in limits.iter_mut().filter(|l| {
            l.login == login
                && l.until > now
                && l.family.as_deref().is_none_or(|f| model.contains(f))
        }) {
            reached = true;
            if let Some(session) = session
                && !limit.sessions.iter().any(|known| known == session)
            {
                limit.sessions.push(session.to_string());
            }
        }
        reached
    }

    /// The limits as the router's health check tells them, for `mmate status`.
    pub(super) fn json(&self) -> Value {
        let limits = self.0.lock().unwrap();
        limits
            .iter()
            .map(|l| json!({ "family": l.family, "until": l.until, "sessions": l.sessions }))
            .collect()
    }

    /// Records the limit a reply of Anthropic's to a request for `model` tells of; `false` when it
    /// tells of none.
    fn record(
        &self,
        login: u64,
        model: &str,
        status: StatusCode,
        headers: &HeaderMap,
        now: u64,
    ) -> bool {
        let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let number = |name: &str| text(name).and_then(|v| v.parse::<u64>().ok());
        if !refused(status, headers) {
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
        // A clock of ours ahead of Anthropic's must not send the next request straight back.
        let until = until.max(now + 10);
        let mut limits = self.0.lock().unwrap();
        limits.retain(|l| l.until > now);
        match limits
            .iter_mut()
            .find(|l| l.login == login && l.family == family)
        {
            Some(limit) => limit.until = until,
            None => limits.push(Limit {
                login,
                family,
                until,
                sessions: Vec::new(),
            }),
        }
        true
    }
}

/// Until when (Unix s) one of the `limits` a router tells covers the Claude model `model` of
/// `session`: with no model, any model; with no session, any session. `None` when none does at `now`.
pub fn limited_until(
    limits: &Value,
    model: Option<&str>,
    session: Option<&str>,
    now: u64,
) -> Option<u64> {
    limits
        .as_array()?
        .iter()
        .filter(|l| {
            let family = l["family"].as_str();
            family.is_none_or(|f| model.is_none_or(|m| m.contains(f)))
        })
        .filter(|l| {
            session.is_none_or(|s| {
                let moved = l["sessions"].as_array();
                moved.is_some_and(|m| m.iter().any(|known| known.as_str() == Some(s)))
            })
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
    bytes: Bytes,
    body: &Value,
    claude: &str,
    instead: &str,
) -> Response<Body> {
    let now = now_ms() / 1000;
    let login = login(&parts.headers);
    let session = mode::session_of(body);
    let reached = |app: &App| app.limits.reached(login, claude, session.as_deref(), now);
    if !reached(&app) {
        let res = serve(State(app.clone()), switch::request(parts, bytes)).await;
        let res = retryable(res).await;
        if !app
            .limits
            .record(login, claude, res.status(), res.headers(), now)
        {
            return res;
        }
        reached(&app);
    }
    switch::to(app, parts, body.clone(), instead).await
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
        let record = |model: &str, status, headers: &HeaderMap, now| {
            l.record(1, model, status, headers, now)
        };
        let reached = |model: &str, now| l.reached(1, model, None, now);
        // Another 429, and a rejected reply that is not a 429, are not the plan's limit.
        let opus = "claude-opus-5-5";
        assert!(!record(opus, too_many, &HeaderMap::new(), 100));
        assert!(!record(
            opus,
            StatusCode::OK,
            &rejected("five_hour", "500"),
            100
        ));
        assert!(record(
            opus,
            too_many,
            &rejected("seven_day_opus", "500"),
            100
        ));
        assert!(reached(opus, 101));
        assert!(!reached("claude-haiku-5-5", 101));
        assert!(!reached(opus, 500));
        assert!(record(opus, too_many, &rejected("five_hour", "900"), 600));
        assert!(reached("claude-haiku-5-5", 899));
        assert!(!reached("claude-haiku-5-5", 900));
        // A reset that our clock says is past still holds for a moment.
        assert!(record(opus, too_many, &rejected("five_hour", "900"), 1000));
        assert!(reached("claude-haiku-5-5", 1005));
        // A claim that names no model holds the refused one's family.
        let claim = rejected("seven_day_overage_included", "3000");
        assert!(record("claude-fable-5-1", too_many, &claim, 2000));
        assert!(reached("claude-fable-5-2", 2001));
        assert!(!reached("claude-sonnet-5-6", 2001));
        // Without a reset header, `retry-after` says how long.
        let mut retry = rejected("five_hour", "soon");
        retry.insert("retry-after", HeaderValue::from_static("60"));
        assert!(record(opus, too_many, &retry, 4000));
        assert!(reached(opus, 4059));
        assert!(!reached(opus, 4060));
    }

    #[test]
    fn a_limit_is_one_logins_and_status_tells_of_it_to_the_sessions_it_moved() {
        let l = Limits::default();
        let headers = rejected("five_hour", "500");
        assert!(l.record(1, "m", StatusCode::TOO_MANY_REQUESTS, &headers, 100));
        assert!(!l.reached(2, "m", Some("theirs"), 101));
        assert!(l.reached(1, "m", Some("mine"), 101));
        // A second refusal (two requests in flight) keeps the sessions already moved.
        assert!(l.record(1, "m", StatusCode::TOO_MANY_REQUESTS, &headers, 102));
        let told = |session| limited_until(&l.json(), None, session, 103);
        assert_eq!(told(Some("mine")), Some(500));
        assert_eq!(told(Some("theirs")), None);
        assert_eq!(told(None), Some(500));
    }
}
