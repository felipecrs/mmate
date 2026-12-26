//! Anthropic Messages <-> OpenAI chat completions and Responses, written here on purpose.
//!
//! Crates checked on 2026-12-09 (docs and source): `llm_bridge_core` 0.5 (the engine behind
//! `agent-proxy-rust-bridge`) covers all three formats but drops thinking blocks and images going to
//! Responses ("lossy downgrade"), keeps no encrypted reasoning, and reads reasoning text events, not the
//! summary ones the ChatGPT backend sends; `anyllm_translate` 0.17 has no Responses; `genai` is a client
//! with its own message model, so signatures, cache breakpoints and the raw stream are lost; `async-openai`
//! has the Responses types but no translation. Revisit `llm_bridge_core` when it keeps reasoning and
//! images, or when mmate serves OpenAI clients (Codex), where its other directions would help.
//! The mock of `tests/mock_llm.rs` checks these translators against an independent implementation.

pub mod chat;
pub mod codex;
pub mod completions;
pub mod responses;

use crate::config::Api;
use serde_json::{Value, json};

/// Content blocks that can be left out of a request to another API: they are the record of something
/// Anthropic ran on its own side, and the model it goes to never needs them.
const SKIPPED_BLOCKS: [&str; 8] = [
    // `tool_addition` and `tool_removal` (mid-conversation tool changes) are acted on in `withdrawn`: the
    // `tools` array is rebuilt on every request, so the block itself says nothing the target needs.
    "tool_addition",
    "tool_removal",
    "redacted_thinking",
    "server_tool_use",
    "web_search_tool_result",
    "web_fetch_tool_result",
    "code_execution_tool_result",
    "tool_search_tool_result",
];

/// What the chat and Responses translators carry.
const CARRIED_BLOCKS: [&str; 5] = ["text", "image", "thinking", "tool_use", "tool_result"];

/// Names of the tools a harness withdrew mid-conversation (`tool_removal` in a system message) and did not add
/// back after, which a translated request leaves out of its `tools`.
pub fn withdrawn(body: &Value) -> Vec<&str> {
    let mut gone: Vec<&str> = vec![];
    for b in blocks_of(body) {
        let Some(name) = b["tool"]["name"].as_str() else {
            continue;
        };
        match b["type"].as_str() {
            Some("tool_removal") if !gone.contains(&name) => gone.push(name),
            Some("tool_addition") => gone.retain(|n| *n != name),
            _ => {}
        }
    }
    gone
}

/// Whether Anthropic defines the tool and may run it itself (web search and the like): a harness's own tools have no
/// `type`, or `custom`.
pub fn is_server_tool(tool: &Value) -> bool {
    !tool["type"].is_null() && tool["type"] != "custom"
}

/// What a request asks for that its target API cannot take.
#[derive(Debug, Default, PartialEq)]
pub struct Gaps {
    /// A feature with no translation yet: the request is refused with this reason.
    pub refused: Option<String>,
    /// Features that are left out. They change speed or cost, never the meaning of the request.
    pub dropped: Vec<&'static str>,
}

fn drop_once(out: &mut Gaps, what: &'static str) {
    if !out.dropped.contains(&what) {
        out.dropped.push(what);
    }
}

fn blocks_of(body: &Value) -> impl Iterator<Item = &Value> {
    let system = body["system"].as_array().into_iter().flatten();
    let messages = body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|m| m["content"].as_array().into_iter().flatten());
    system.chain(messages)
}

/// Whether anything in the request is marked for Anthropic's prompt cache.
fn marks_cache(body: &Value) -> bool {
    let marked = |b: &Value| !b["cache_control"].is_null();
    marked(body)
        || blocks_of(body)
            .chain(body["tools"].as_array().into_iter().flatten())
            // The parts of a tool result can carry their own.
            .any(|b| marked(b) || b["content"].as_array().into_iter().flatten().any(marked))
}

/// Marks the request of a client that cannot mark its own (a chat program, Codex), so that Anthropic caches its
/// prompt: at the end of what new conversations share (the instructions, else the tools), and at the end of the
/// conversation, which the next turn reads. A request that marks anything is left as it is.
pub fn mark_cache(body: &mut Value) {
    if marks_cache(body) {
        return;
    }
    let mark = json!({ "type": "ephemeral" });
    if let Some(text) = body["system"].as_str() {
        body["system"] = json!([{ "type": "text", "text": text }]);
    }
    let shared = if body["system"].is_array() {
        "system"
    } else {
        "tools"
    };
    if let Some(block) = body
        .get_mut(shared)
        .and_then(Value::as_array_mut)
        .and_then(|blocks| blocks.last_mut())
    {
        block["cache_control"] = mark.clone();
    }
    // The last block that takes a marker, which may be before the last message.
    if let Some(block) = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .rev()
        .filter_map(|m| m.get_mut("content")?.as_array_mut())
        .flat_map(|blocks| blocks.iter_mut().rev())
        .find(|b| takes_marker(b))
    {
        block["cache_control"] = mark;
    }
}

/// Anthropic takes no marker on a thinking block or on an empty one. An empty tool result is passed over too:
/// the docs do not say, and a marker just before it caches as much.
fn takes_marker(block: &Value) -> bool {
    let empty = |v: &Value| {
        v.is_null() || v.as_str() == Some("") || v.as_array().is_some_and(Vec::is_empty)
    };
    match block["type"].as_str() {
        Some("thinking") => false,
        Some("text") => !empty(&block["text"]),
        Some("tool_result") => !empty(&block["content"]),
        _ => true,
    }
}

/// Checks an Anthropic request against the API it is being translated to. `cache_markers` says the
/// provider takes `cache_control` as it is.
pub fn gaps(body: &Value, api: Api, cache_markers: bool) -> Gaps {
    let mut out = Gaps::default();
    if !api.translated() {
        return out;
    }
    let target = if api == Api::Chat {
        "chat"
    } else {
        "responses"
    };
    for b in blocks_of(body) {
        let kind = b["type"].as_str().unwrap_or("");
        if !kind.is_empty() && !CARRIED_BLOCKS.contains(&kind) && !SKIPPED_BLOCKS.contains(&kind) {
            out.refused = Some(format!(
                "a \"{kind}\" block cannot be sent to a `{target}` provider yet; use a model on the `messages` API for this conversation"
            ));
            return out;
        }
        if kind == "tool_addition" {
            drop_once(&mut out, "tool_addition");
        }
        if kind == "tool_result" {
            for inner in b["content"].as_array().into_iter().flatten() {
                let t = inner["type"].as_str().unwrap_or("");
                if t == "tool_reference" {
                    // It only surfaces a tool of `tools`, which the target has already seen.
                    drop_once(&mut out, "tool_reference");
                } else if t != "text" && t != "image" {
                    out.refused = Some(format!(
                        "a \"{t}\" block inside a tool result cannot be sent to a `{target}` provider yet"
                    ));
                    return out;
                }
            }
        }
    }
    if marks_cache(body) && !(cache_markers && api == Api::Chat) {
        out.dropped.push("cache_control");
    }
    if body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(is_server_tool)
    {
        out.dropped.push("server tools");
    }
    if !body["top_k"].is_null() {
        out.dropped.push("top_k");
    }
    if api == Api::Responses {
        for field in ["temperature", "top_p", "stop_sequences"] {
            if !body[field].is_null() {
                out.dropped.push(match field {
                    "temperature" => "temperature",
                    "top_p" => "top_p",
                    _ => "stop_sequences",
                });
            }
        }
    }
    out
}

/// What each feature becomes on a target API, for `mmate check` and the docs.
pub fn features(api: Api, cache_markers: bool) -> Vec<(&'static str, &'static str)> {
    if !api.translated() {
        return vec![("everything", "native: the request is sent as it is")];
    }
    let mut v = vec![
        ("text, images, tool calls and results", "native"),
        (
            "images inside a tool result",
            "emulated: sent in a user message after the result",
        ),
        (
            "thinking history",
            if api == Api::Responses {
                "native: carried in the thinking block's signature"
            } else {
                "emulated: sent as reasoning text, with no signature"
            },
        ),
        (
            "redacted thinking and Anthropic's server-side results",
            "left out: they only record work Anthropic did",
        ),
        (
            "tool_reference and tool_addition (tools surfaced mid-conversation)",
            "dropped, and logged: the target already has every tool",
        ),
        ("tool_removal", "emulated: the tool leaves the tools list"),
        (
            "a tool call a chat model wrote into its text",
            "retried by the harness: the turn ends in an overloaded error, not a normal stop",
        ),
        (
            "documents, search results, other block types",
            "refused: no translation yet",
        ),
        (
            "server tools (web search and the like)",
            "dropped, and logged",
        ),
        ("top_k", "dropped, and logged"),
        (
            "a JSON schema for the reply, one tool call at a time",
            if api == Api::Responses {
                "native"
            } else {
                "native: dropped, and logged, when the provider refuses it"
            },
        ),
    ];
    v.push((
        "cache_control markers",
        if cache_markers && api == Api::Chat {
            "native: passed on (cacheControl)"
        } else {
            "dropped, and logged (set cacheControl on a provider that takes them)"
        },
    ));
    if api == Api::Responses {
        v.push(("temperature, top_p, stop_sequences", "dropped, and logged"));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thinking_block_takes_no_marker() {
        let mut body = json!({ "messages": [{ "role": "assistant", "content": [
            { "type": "text", "text": "a" }, { "type": "thinking", "thinking": "t", "signature": "s" }] }] });
        mark_cache(&mut body);
        let said = &body["messages"][0]["content"];
        assert!(said[0]["cache_control"].is_object() && said[1]["cache_control"].is_null());
    }

    #[test]
    fn a_block_with_no_translation_is_refused_and_one_that_is_only_a_record_is_not() {
        let doc = json!({ "messages": [{ "role": "user", "content": [{ "type": "document", "source": {} }] }] });
        assert!(
            gaps(&doc, Api::Chat, false)
                .refused
                .unwrap()
                .contains("document")
        );
        let record = json!({ "messages": [{ "role": "assistant", "content": [
            { "type": "redacted_thinking", "data": "x" }, { "type": "server_tool_use", "id": "1" },
            { "type": "text", "text": "hi" }] }] });
        assert_eq!(gaps(&record, Api::Chat, false), Gaps::default());
        assert_eq!(gaps(&doc, Api::Messages, false), Gaps::default());
    }

    #[test]
    fn tools_surfaced_or_withdrawn_mid_conversation_are_not_refused() {
        let body = json!({ "messages": [
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": [
                { "type": "text", "text": "ok" }, { "type": "tool_reference", "name": "get_forecast" }] }] },
            { "role": "system", "content": [{ "type": "tool_addition", "tool": { "type": "tool_reference", "name": "a" } }] },
            { "role": "system", "content": [{ "type": "tool_removal", "tool": { "type": "tool_reference", "name": "b" } }] },
            { "role": "system", "content": [{ "type": "tool_removal", "tool": { "type": "tool_reference", "name": "a" } }] },
            { "role": "system", "content": [{ "type": "tool_addition", "tool": { "type": "tool_reference", "name": "a" } }] }] });
        for api in [Api::Chat, Api::Responses] {
            let g = gaps(&body, api, false);
            assert!(g.refused.is_none(), "{:?}", g.refused);
            assert_eq!(g.dropped, ["tool_reference", "tool_addition"]);
        }
        // `b` is gone; `a` was removed and added back, so it stays.
        assert_eq!(withdrawn(&body), ["b"]);
    }

    #[test]
    fn what_is_left_out_is_named() {
        let body = json!({ "top_k": 5, "temperature": 0.2,
            "system": [{ "type": "text", "text": "s", "cache_control": { "type": "ephemeral" } }],
            "tools": [{ "type": "web_search_20250305", "name": "web_search" }, { "name": "ls", "input_schema": {} }],
            "messages": [] });
        let g = gaps(&body, Api::Chat, false);
        assert_eq!(g.dropped, ["cache_control", "server tools", "top_k"]);
        assert_eq!(
            gaps(&body, Api::Chat, true).dropped,
            ["server tools", "top_k"]
        );
        assert!(
            gaps(&body, Api::Responses, true)
                .dropped
                .contains(&"temperature")
        );
    }

    #[test]
    fn a_tool_result_may_hold_images_but_not_documents() {
        let with = |inner: Value| {
            json!({ "messages": [{ "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": "t", "content": [inner] }] }] })
        };
        assert!(
            gaps(&with(json!({ "type": "image" })), Api::Chat, false)
                .refused
                .is_none()
        );
        assert!(
            gaps(&with(json!({ "type": "document" })), Api::Chat, false)
                .refused
                .is_some()
        );
    }
}
