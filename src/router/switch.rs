//! Moving a session's request to another model than the one it asks for.

use super::{App, with_fallbacks};
use axum::body::{Body, Bytes};
use axum::http::request::Parts;
use axum::http::{HeaderValue, Request, Response};
use serde_json::Value;
use std::sync::Arc;

/// The request `parts` made again, with `body` as its body.
pub(super) fn request(parts: &Parts, body: Bytes) -> Request<Body> {
    let mut r = Request::new(Body::from(body));
    *r.method_mut() = parts.method.clone();
    *r.uri_mut() = parts.uri.clone();
    *r.headers_mut() = parts.headers.clone();
    r.headers_mut().remove("content-length");
    // What was already decided for this request (`stuck::Decided`).
    *r.extensions_mut() = parts.extensions.clone();
    r
}

/// Says in the reply which model answered a request that went to another than it asked for.
pub(super) fn say(res: &mut Response<Body>, model: &str) {
    if let Ok(v) = HeaderValue::from_str(model)
        && !res.headers().contains_key("x-mmate-model")
    {
        res.headers_mut().insert("x-mmate-model", v);
    }
}

/// Sends a request to the user's model `model` instead of the one it asks for. Renaming the model is all
/// it takes: for a model of the user's the router already asks Claude Code for the whole conversation in
/// place of a thread (`serve`) and follows the `fallback` list (`with_fallbacks`). Not for a Claude
/// model: Anthropic refuses a thread whose model changed.
pub(super) async fn to(
    app: Arc<App>,
    parts: &Parts,
    mut body: Value,
    model: &str,
) -> Response<Body> {
    body["model"] = Value::String(model.to_string());
    // Not `handle`, which looks at the limit: a request that was moved is never moved again.
    let bytes = Bytes::from(body.to_string());
    let mut res = with_fallbacks(app, parts, bytes, Some(body)).await;
    say(&mut res, model);
    res
}
