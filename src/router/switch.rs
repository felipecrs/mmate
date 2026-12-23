//! Moving a session's request to another model than the one it asks for.

use super::{App, handle};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::request::Parts;
use axum::http::{HeaderValue, Request, Response};
use serde_json::Value;
use std::sync::Arc;

/// The request `parts` made again, with `body` as its body.
pub(super) fn request(parts: &Parts, body: &Value) -> Request<Body> {
    let mut r = Request::new(Body::from(Bytes::from(body.to_string())));
    *r.method_mut() = parts.method.clone();
    *r.uri_mut() = parts.uri.clone();
    *r.headers_mut() = parts.headers.clone();
    r.headers_mut().remove("content-length");
    // What was already decided for this request (`stuck::Decided`).
    *r.extensions_mut() = parts.extensions.clone();
    r
}

/// Sends a request to the user's model `model` instead of the one it asks for. Renaming the model is all
/// it takes: for a model of the user's the router already asks Claude Code for the whole conversation in
/// place of a thread (`serve`) and follows the `fallback` list (`handle`). A Claude model only for a
/// request that continues no other model's thread, which Anthropic refuses (`stuck::Tracker::turn` sees
/// to that).
pub(super) async fn to(
    app: Arc<App>,
    parts: &Parts,
    mut body: Value,
    model: &str,
) -> Response<Body> {
    body["model"] = Value::String(model.to_string());
    let mut res = Box::pin(handle(State(app), request(parts, &body))).await;
    if let Ok(v) = HeaderValue::from_str(model)
        && !res.headers().contains_key("x-mmate-model")
    {
        res.headers_mut().insert("x-mmate-model", v);
    }
    res
}
