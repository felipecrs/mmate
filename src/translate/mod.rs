//! Anthropic Messages <-> OpenAI chat completions, Responses and Google's Gemini API, written here on purpose.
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
pub mod gemini;
pub mod generate_content;
pub mod responses;
pub mod textcall;

use crate::config::Api;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Content blocks that can be left out of a request to another API: they are the record of something
/// Anthropic ran on its own side, and the model it goes to never needs them.
const SKIPPED_BLOCKS: [&str; 8] = [
    // `tool_addition` and `tool_removal` (mid-conversation tool changes) are acted on in `definitions`: the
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

/// What the translators carry.
const CARRIED_BLOCKS: [&str; 5] = ["text", "image", "thinking", "tool_use", "tool_result"];

/// Names of the tools a harness withdrew mid-conversation (`tool_removal` in a system message) and did not add
/// back after, which a translated request leaves out of its `tools`.
pub fn withdrawn(body: &Value) -> Vec<&str> {
    let mut gone: Vec<&str> = vec![];
    for b in blocks_of(body) {
        let tool = &b["tool"];
        let Some(name) = tool["name"]
            .as_str()
            .or(tool["definition"]["name"].as_str())
        else {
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

/// The tools a request offers: `tools`, and those a message defines (`tool_addition` with a `tool_definition`), the
/// newest definition of a name winning, less the ones withdrawn.
/// <https://platform.claude.com/docs/en/build-with-claude/mid-conversation-system-messages>
pub fn definitions(body: &Value) -> Vec<&Value> {
    let mut tools: Vec<&Value> = body["tools"].as_array().into_iter().flatten().collect();
    for b in blocks_of(body).filter(|b| b["type"] == "tool_addition") {
        let new = &b["tool"]["definition"];
        if new.is_null() {
            continue;
        }
        match tools.iter_mut().find(|t| t["name"] == new["name"]) {
            Some(old) => *old = new,
            None => tools.push(new),
        }
    }
    let gone = withdrawn(body);
    tools.retain(|t| !t["name"].as_str().is_some_and(|n| gone.contains(&n)));
    tools
}

/// The [`definitions`] the harness runs itself: a tool Anthropic runs has nothing to translate to.
pub fn client_tools(body: &Value) -> impl Iterator<Item = &Value> {
    definitions(body).into_iter().filter(|t| !is_server_tool(t))
}

/// What a call the model writes into its text may be made into: nothing when the request asks for no call.
pub fn callable_tools(body: &Value) -> Vec<Value> {
    if body["tool_choice"]["type"] == "none" {
        return vec![];
    }
    client_tools(body).cloned().collect()
}

/// Whether Anthropic defines the tool and may run it itself (web search and the like): a harness's own tools have no
/// `type`, or `custom`.
pub fn is_server_tool(tool: &Value) -> bool {
    !tool["type"].is_null() && tool["type"] != "custom"
}

/// Why a request is refused that the translation would leave with no tool: the model gets a bare "search for X" and
/// answers from memory, and the harness takes that for the result.
pub fn only_server_tools(tools: &[&Value], target: &str, instead: &str) -> String {
    let kinds: Vec<&str> = tools.iter().filter_map(|t| t["type"].as_str()).collect();
    format!(
        "`{}` cannot be carried to a `{target}` provider and would leave the model no tool, so it could only make a result up; use a model on a `{instead}` provider that takes it",
        kinds.join("`, `")
    )
}

/// Makes a conversation that other models answered acceptable to Anthropic, which refuses thinking it did not
/// sign (none, or one of mmate's own) and call ids such as `functions.Read:0`. Claude's own blocks stay as they
/// are. Says what was left out.
pub fn for_anthropic(body: &mut Value) -> Vec<&'static str> {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return vec![];
    };
    let mut lost = false;
    for message in messages.iter_mut() {
        let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        let before = blocks.len();
        blocks.retain(|b| b["type"] != "thinking" || anthropic_signed(&b["signature"]));
        lost |= blocks.len() < before;
        for block in blocks {
            let key = match block["type"].as_str() {
                Some("tool_use") => "id",
                Some("tool_result") => "tool_use_id",
                _ => continue,
            };
            let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
            if let Some(id) = block[key].as_str()
                && !id.chars().all(plain)
            {
                block[key] = json!(id.replace(|c| !plain(c), "_"));
            }
        }
    }
    // A turn that was only thinking is gone with it: Anthropic refuses an empty one.
    messages.retain(|m| m["content"].as_array().is_none_or(|c| !c.is_empty()));
    if lost {
        vec!["another model's thinking"]
    } else {
        vec![]
    }
}

fn anthropic_signed(signature: &Value) -> bool {
    signature.as_str().is_some_and(|s| {
        !s.is_empty() && !s.starts_with(responses::SIGNED) && !s.starts_with(gemini::SIGNED)
    })
}

/// What Chat Completions takes of a function name
/// ([openai-python](https://github.com/openai/openai-python/blob/main/src/openai/types/shared/function_definition.py));
/// Claude and Codex allow 128.
pub const NAME_LIMIT: usize = 64;

/// `name` within [`NAME_LIMIT`], the same every time so the reply's call can be given its own name back. A hash of
/// the whole keeps two that start alike apart.
pub fn short_name(name: &str) -> std::borrow::Cow<'_, str> {
    if name.len() <= NAME_LIMIT {
        return name.into();
    }
    let hash: String = Sha256::digest(name.as_bytes())
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect();
    let start: String = name.chars().take(NAME_LIMIT - 1 - hash.len()).collect();
    format!("{start}_{hash}").into()
}

/// The name among `tools` that the model was told as `name`.
pub fn long_name<'a>(name: &'a str, tools: &'a [Value]) -> &'a str {
    tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .find(|own| short_name(own) == name)
        .unwrap_or(name)
}

/// Gives the calls of a whole reply their tools' own names.
pub fn restore_names(message: &mut Value, tools: &[Value]) {
    let content = message.get_mut("content").and_then(Value::as_array_mut);
    for block in content.into_iter().flatten() {
        if block["type"] == "tool_use"
            && let Some(name) = block["name"].as_str()
        {
            block["name"] = json!(long_name(name, tools));
        }
    }
}

/// What a request asks for that its target API cannot take.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Gaps {
    /// A feature with no translation yet: the request is refused with this reason.
    pub refused: Option<String>,
    /// Features that are left out. None of them is all that the request asks for.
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
            // Every tool a message defines, those that do not last too.
            .chain(blocks_of(body).map(|b| &b["tool"]["definition"]))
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
    let target = match api {
        Api::Chat => "chat",
        Api::Gemini => "gemini",
        _ => "responses",
    };
    for b in blocks_of(body) {
        let kind = b["type"].as_str().unwrap_or("");
        if !kind.is_empty() && !CARRIED_BLOCKS.contains(&kind) && !SKIPPED_BLOCKS.contains(&kind) {
            out.refused = Some(format!(
                "a \"{kind}\" block cannot be sent to a `{target}` provider yet; use a model on the `messages` API for this conversation"
            ));
            return out;
        }
        // A `file` source has no chat or Responses form.
        let parts = (kind == "tool_result")
            .then(|| b["content"].as_array())
            .flatten();
        let no_form = |p: &Value| {
            p["type"] == "image" && !matches!(p["source"]["type"].as_str(), Some("base64" | "url"))
        };
        if parts.into_iter().flatten().chain([b]).any(no_form) {
            drop_once(&mut out, "file images");
        }
        if kind == "tool_addition" && b["tool"]["definition"].is_null() {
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
    let passed_on = cache_markers && api == Api::Chat;
    if marks_cache(body) && (!passed_on || chat::loses_a_marker(body)) {
        out.dropped.push("cache_control");
    }
    let (server, client): (Vec<_>, Vec<_>) = definitions(body)
        .into_iter()
        .partition(|t| is_server_tool(t));
    if !server.is_empty() {
        // The advisor is a second opinion, left out for every provider of the user's anyway (`upstream`): a reply
        // without it makes nothing up. And `tool_choice: none` asks for no call, so nothing is lost with the tool.
        let advisor = |t: &&Value| {
            t["type"]
                .as_str()
                .is_some_and(|k| k.starts_with("advisor_"))
        };
        if client.is_empty() && !server.iter().all(advisor) && body["tool_choice"]["type"] != "none"
        {
            out.refused = Some(only_server_tools(&server, target, "messages"));
            return out;
        }
        out.dropped.push("server tools");
    }
    if !body["top_k"].is_null() && api != Api::Gemini {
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
    if api == Api::Gemini {
        out.dropped.extend(gemini::lost(body));
    }
    out
}

/// What each feature becomes on a target API, for `mmate check` and the docs.
pub fn features(api: Api, cache_markers: bool) -> Vec<(&'static str, &'static str)> {
    if !api.translated() {
        return vec![("everything", "native: the request is sent as it is")];
    }
    let gemini = api == Api::Gemini;
    let mut v = vec![
        ("text, images, tool calls and results", "native"),
        (
            "images inside a tool result",
            if gemini {
                "native, which Gemini 3 and later take"
            } else {
                "emulated: sent in a user message after the result"
            },
        ),
        ("images given by file_id", "dropped, and logged"),
        (
            "thinking history",
            match api {
                Api::Responses => "native: carried in the thinking block's signature",
                Api::Gemini => {
                    "native: Gemini's thought signature rides in the thinking block's signature; another model's thinking is left out, and logged"
                }
                _ => "emulated: sent as reasoning text, with no signature",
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
        (
            "a tool defined mid-conversation (tool_definition)",
            "emulated: added to the tools list",
        ),
        ("tool_removal", "emulated: the tool leaves the tools list"),
        (
            "a tool call a chat model wrote into its text",
            "emulated: an `<invoke>` or GLM `<tool_call>` call to an offered tool is made; else the turn ends in an overloaded error, which the harness retries",
        ),
        (
            "documents, search results, other block types",
            "refused: no translation yet",
        ),
        (
            "server tools (web search and the like)",
            "dropped, and logged; refused when the request has no other tool",
        ),
        (
            "top_k",
            if gemini {
                "native"
            } else {
                "dropped, and logged"
            },
        ),
        (
            "a JSON schema for the reply, one tool call at a time",
            match api {
                Api::Responses => "native",
                Api::Gemini => "schema native; one call at a time dropped, and logged",
                _ => "native: dropped, and logged, when the provider refuses it",
            },
        ),
    ];
    if gemini {
        v.push((
            "a tool call of another model's turn (no thought signature)",
            "emulated: sent with Google's documented skip value, and logged",
        ));
        v.push((
            "an image by URL",
            "native when the name ends in a PNG, JPEG or WebP ending; else dropped, and logged",
        ));
    }
    v.push((
        "cache_control markers",
        if gemini {
            "dropped, and logged: Gemini caches on its own"
        } else if cache_markers && api == Api::Chat {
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
    fn an_image_by_file_id_is_logged() {
        let file = json!({ "type": "image", "source": { "type": "file", "file_id": "f" } });
        for block in [
            file.clone(),
            json!({ "type": "tool_result", "content": [file] }),
        ] {
            let body = json!({ "messages": [{ "role": "user", "content": [block] }] });
            for api in [Api::Chat, Api::Responses] {
                assert_eq!(gaps(&body, api, false).dropped, ["file images"], "{body}");
            }
            assert!(gaps(&body, Api::Messages, false).dropped.is_empty());
        }
    }

    #[test]
    fn a_marker_chat_has_no_place_for_is_logged() {
        let mark = json!({ "type": "ephemeral" });
        let dropped = |block: Value| {
            let body = json!({ "messages": [{ "role": "user", "content": [block] }] });
            gaps(&body, Api::Chat, true).dropped
        };
        let result =
            json!({ "type": "tool_result", "content": "a.txt", "cache_control": mark.clone() });
        assert!(dropped(result).is_empty());
        let empty = json!([{ "type": "tool_reference", "cache_control": mark.clone() }]);
        for lost in [
            json!({ "type": "tool_use", "cache_control": mark.clone() }),
            json!({ "type": "tool_result", "content": "", "cache_control": mark.clone() }),
            json!({ "type": "tool_result", "content": empty }),
            json!({ "type": "image", "source": { "type": "file", "file_id": "f" }, "cache_control": mark.clone() }),
        ] {
            assert!(dropped(lost.clone()).contains(&"cache_control"), "{lost}");
        }
        // A marker leaves with its tool: a server tool, or one the request withdraws.
        let server =
            json!({ "type": "web_search_20250305", "name": "web_search", "cache_control": mark });
        let gone = json!({ "name": "ls", "input_schema": {}, "cache_control": mark });
        for tool in [server, gone] {
            let body = json!({ "tools": [{ "name": "cat", "input_schema": {} }, tool], "messages": [{ "role": "system",
                "content": [{ "type": "tool_removal", "tool": { "type": "tool_reference", "name": "ls" } }] }] });
            let gaps = gaps(&body, Api::Chat, true);
            assert!(gaps.dropped.contains(&"cache_control"), "{body}");
        }
        // A tool a message defines again is sent without the old marker, and a marker on the new one counts too.
        let defined = |old: Value, new: Value| {
            json!({ "tools": [old], "messages": [{ "role": "system",
                "content": [{ "type": "tool_addition", "tool": { "type": "tool_definition", "definition": new } }] }] })
        };
        let plain = json!({ "name": "ls", "input_schema": {} });
        let with_mark = json!({ "name": "ls", "input_schema": {}, "cache_control": mark });
        let again = defined(with_mark.clone(), plain.clone());
        assert!(
            gaps(&again, Api::Chat, true)
                .dropped
                .contains(&"cache_control")
        );
        // The new definition keeps the marker: it is sent.
        let kept = defined(with_mark.clone(), with_mark.clone());
        assert!(
            !gaps(&kept, Api::Chat, true)
                .dropped
                .contains(&"cache_control")
        );
        // A marked definition that does not last: replaced without a marker, or withdrawn.
        let change = |kind: &str, tool: Value| json!({ "type": kind, "tool": tool });
        let add = |t: &Value| {
            change(
                "tool_addition",
                json!({ "type": "tool_definition", "definition": t }),
            )
        };
        let remove = change(
            "tool_removal",
            json!({ "type": "tool_reference", "name": "ls" }),
        );
        for changes in [[add(&with_mark), add(&plain)], [add(&with_mark), remove]] {
            let body = json!({ "messages": [{ "role": "system", "content": changes }] });
            for api in [Api::Chat, Api::Responses] {
                assert!(
                    gaps(&body, api, true).dropped.contains(&"cache_control"),
                    "{body}"
                );
            }
        }
        // An image with no chat form loses its marker, inside a tool result too.
        let image = json!({ "type": "image", "source": { "type": "file", "file_id": "f" }, "cache_control": mark });
        let result =
            json!({ "type": "tool_result", "content": [{ "type": "text", "text": "a" }, image] });
        assert!(dropped(result).contains(&"cache_control"));
        let new = defined(plain, with_mark);
        assert!(
            !gaps(&new, Api::Chat, true)
                .dropped
                .contains(&"cache_control")
        );
        assert!(
            gaps(&new, Api::Chat, false)
                .dropped
                .contains(&"cache_control")
        );
    }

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
    fn a_defined_tool_is_carried_and_one_removed_can_be_defined_again() {
        let change = |kind: &str, tool: Value| json!({ "role": "system", "content": [{ "type": kind, "tool": tool }] });
        let defined = |t: Value| json!({ "type": "tool_definition", "definition": t });
        let body = json!({ "messages": [
            change("tool_addition", defined(json!({ "name": "a", "input_schema": {} }))),
            change("tool_removal", json!({ "type": "tool_reference", "name": "a" })),
            change("tool_addition", defined(json!({ "name": "a", "input_schema": {} }))),
            change("tool_addition", defined(json!({ "type": "web_search_20250305", "name": "web_search" })))] });
        assert_eq!(definitions(&body).len(), 2);
        assert_eq!(gaps(&body, Api::Chat, false).dropped, ["server tools"]);
    }

    /// Claude Code's `WebSearch`: a request whose only tool is Anthropic's. Without it the model makes the results up.
    #[test]
    fn a_request_with_only_server_tools_is_refused() {
        let mut body = json!({ "tools": [{ "type": "web_search_20250305", "name": "web_search" }], "messages": [] });
        for api in [Api::Chat, Api::Responses] {
            let why = gaps(&body, api, false).refused.unwrap();
            assert!(why.contains("web_search_20250305"), "{why}");
        }
        assert_eq!(gaps(&body, Api::Messages, false), Gaps::default());
        // It asks for no call, so the answer is from memory on any API.
        body["tool_choice"] = json!({ "type": "none" });
        assert_eq!(gaps(&body, Api::Chat, false).dropped, ["server tools"]);
        let advised =
            json!({ "tools": [{ "type": "advisor_20260301", "name": "advisor" }], "messages": [] });
        assert_eq!(gaps(&advised, Api::Chat, false).dropped, ["server tools"]);
    }

    #[test]
    fn a_written_call_is_only_made_into_a_tool_the_harness_runs_and_the_request_lets_be_called() {
        let mut body = json!({ "tools": [{ "name": "ls", "input_schema": {} }, { "type": "web_search_20250305", "name": "web_search" }] });
        assert_eq!(callable_tools(&body), [body["tools"][0].clone()]);
        body["tool_choice"] = json!({ "type": "none" });
        assert!(callable_tools(&body).is_empty());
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
