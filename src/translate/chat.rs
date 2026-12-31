//! Anthropic Messages <-> OpenAI chat completions, for upstream models that only reason properly
//! (graded `reasoning_effort`) on the chat API. Covers what Claude Code sends: system blocks, text,
//! images, tool use and results, thinking, streaming. Existing translators were not used because
//! they drop images and thinking history, cap tools at 128 and lose the usage chunk that arrives
//! after `finish_reason`.

use super::completions::marked;
use serde_json::{Map, Value, json};

/// A tool call of a reply, offered for review: the id is what Claude Code correlates results by.
#[derive(PartialEq, Debug)]
pub struct PendingCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

/// The tool calls of a translated non-streaming message.
pub fn tool_uses_of(message: &Value) -> Vec<PendingCall> {
    message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["type"] == "tool_use")
        .map(|b| PendingCall {
            id: b["id"].as_str().unwrap_or_default().to_string(),
            name: b["name"].as_str().unwrap_or_default().to_string(),
            // Arguments that are not JSON are text here (`input_of`), and `Null` to a judge, as in `Stream::pending`.
            input: match &b["input"] {
                Value::String(text) => serde_json::from_str(text).unwrap_or_default(),
                input => input.clone(),
            },
        })
        .collect()
}

/// The `input` of a `tool_use` in a reply that is not streamed. Arguments that are not a JSON object go as the text
/// they are: `{}` in their place would run the tool with no input. Claude Code parses that text as it does a streamed
/// call's, and refuses it the same way (ADR 0021).
pub(super) fn input_of(arguments: &Value) -> Value {
    // Some providers send the object itself, not its text.
    let text = arguments_of(arguments);
    match serde_json::from_str(&text) {
        Ok(input @ Value::Object(_)) => input,
        Ok(Value::Null) => json!({}),
        _ if text.trim().is_empty() => json!({}),
        _ => json!(text),
    }
}

/// A `tool_use`'s `input` as a call's argument text: what [`input_of`] kept as text goes as it is.
pub(crate) fn arguments_of(input: &Value) -> String {
    match input {
        Value::String(text) => text.clone(),
        input => input.to_string(),
    }
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// An image, or a document's file, as a chat part.
fn media_part(block: &Value) -> Option<Value> {
    let src = &block["source"];
    let url = match src["type"].as_str()? {
        "base64" => format!(
            "data:{};base64,{}",
            src["media_type"].as_str()?,
            src["data"].as_str()?
        ),
        "url" => src["url"].as_str()?.to_string(),
        _ => return None,
    };
    // Only a base64 one is left a `document` for chat (`unfold_documents`).
    Some(match block["type"].as_str() {
        Some("document") => {
            json!({ "type": "file", "file": { "filename": super::filename(block), "file_data": url } })
        }
        _ => json!({ "type": "image_url", "image_url": { "url": url } }),
    })
}

/// `part` with the cache marker of `from`, when the provider takes it (`cacheControl`).
fn with_marker(part: Value, from: &Value, cache: bool) -> Value {
    if cache { marked(part, from) } else { part }
}

fn text_part(block: &Value, cache: bool) -> Value {
    with_marker(
        json!({ "type": "text", "text": block["text"] }),
        block,
        cache,
    )
}

/// The images and files inside a tool result, as chat parts. The `tool` role takes text only.
fn result_media(content: &Value, cache: bool) -> Vec<Value> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| super::is_media(p))
        .filter_map(|p| media_part(p).map(|part| with_marker(part, p, cache)))
        .collect()
}

/// `file` when `parts` hold one, else `image`.
fn media_noun(parts: &[Value]) -> &'static str {
    match parts.iter().any(|p| p["type"] == "file") {
        true => "file",
        false => "image",
    }
}

/// What the `tool` message of a result says: its text, or where its image or file went.
fn result_text(result: &Value, media: &[Value]) -> String {
    let mut content = text_of(&result["content"]);
    if content.is_empty() && !media.is_empty() {
        let what = media_noun(media);
        let article = if what == "image" { "an" } else { "a" };
        content = format!("(the result is {article} {what}, in the next message)");
    }
    if result["is_error"] == true && !content.starts_with("Error") {
        content = format!("Error: {content}");
    }
    content
}

/// The marker the one text part of a result takes: its own, or that of a part of it that is not an image or a file.
fn result_mark(result: &Value) -> Option<&Value> {
    std::iter::once(result)
        .chain(result["content"].as_array().into_iter().flatten())
        .find(|p| !super::is_media(p) && !p["cache_control"].is_null())
}

/// Whether a `cache_control` marker of the request has no place in the chat one: on a tool call or another kind of
/// block, on an empty result, on an image with no chat form, or on a tool that is not sent.
pub(super) fn loses_a_marker(body: &Value) -> bool {
    let marked = |v: &Value| !v["cache_control"].is_null();
    let sent: Vec<&Value> = super::client_tools(body).collect();
    // A tool's marker goes with the definition of its name that is sent: a server tool, one withdrawn, and one a
    // message defines again without it lose theirs.
    let tool_lost =
        |t: &Value| marked(t) && !sent.iter().any(|s| s["name"] == t["name"] && marked(s));
    // A `file` source has no chat form.
    let media_lost = |b: &Value| super::is_media(b) && marked(b) && media_part(b).is_none();
    super::blocks_of(body).any(|b| match b["type"].as_str() {
        Some("text") => false,
        Some("image" | "document") => media_lost(b),
        Some("tool_result") => {
            let media = result_media(&b["content"], false);
            result_mark(b).is_some() && result_text(b, &media).is_empty()
                || b["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(media_lost)
        }
        Some("tool_addition") => marked(b) || tool_lost(&b["tool"]["definition"]),
        _ => marked(b),
    }) || body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(tool_lost)
}

/// The user message that carries the images and files of tool results, which a `tool` message cannot.
fn media_message(media: Vec<Value>) -> Value {
    let what = if media_noun(&media) == "file" {
        "File"
    } else {
        "Image"
    };
    let mut parts =
        vec![json!({ "type": "text", "text": format!("{what} from the tool result above:") })];
    parts.extend(media);
    json!({ "role": "user", "content": parts })
}

/// Chat request for an Anthropic one. Reasoning effort is the caller's to set: its parameter is the
/// model's. `cache` passes Anthropic's `cache_control` markers on, for providers that take them.
pub fn request(body: &Value, model: &str, cache: bool) -> Value {
    let mut messages: Vec<Value> = vec![];
    let system = text_of(&body["system"]);
    if cache
        && body["system"]
            .as_array()
            .is_some_and(|b| b.iter().any(|b| !b["cache_control"].is_null()))
    {
        let parts: Vec<Value> = body["system"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["type"] == "text")
            .map(|b| text_part(b, true))
            .collect();
        messages.push(json!({ "role": "system", "content": parts }));
    } else if !system.is_empty() {
        messages.push(json!({ "role": "system", "content": system }));
    }
    for m in body["messages"].as_array().into_iter().flatten() {
        let role = m["role"].as_str().unwrap_or("user");
        let Some(blocks) = m["content"].as_array() else {
            messages.push(json!({ "role": role, "content": text_of(&m["content"]) }));
            continue;
        };
        let (mut tools, mut text, mut parts, mut calls, mut reasoning) =
            (vec![], vec![], vec![], vec![], String::new());
        let mut result_media_of_message = vec![];
        let mut cached = false;
        for b in blocks {
            match b["type"].as_str().unwrap_or("") {
                "text" => {
                    text.push(b["text"].as_str().unwrap_or("").to_string());
                    cached |= cache && !b["cache_control"].is_null();
                    parts.push(text_part(b, cache));
                }
                "image" | "document" => {
                    parts.extend(media_part(b).map(|part| with_marker(part, b, cache)))
                }
                "thinking" => reasoning.push_str(b["thinking"].as_str().unwrap_or("")),
                "tool_use" => calls.push(json!({ "id": b["id"], "type": "function",
                    "function": { "name": super::short_name(b["name"].as_str().unwrap_or_default()), "arguments": b["input"].to_string() } })),
                "tool_result" => {
                    let media = result_media(&b["content"], cache);
                    let said = result_text(b, &media);
                    result_media_of_message.extend(media);
                    let content = match result_mark(b) {
                        Some(from) if cache && !said.is_empty() => {
                            json!([marked(json!({ "type": "text", "text": said }), from)])
                        }
                        _ => json!(said),
                    };
                    tools.push(json!({ "role": "tool", "tool_call_id": b["tool_use_id"], "content": content }));
                }
                _ => {}
            }
        }
        // Tool results come first: they answer the assistant message just before.
        messages.extend(tools);
        if !result_media_of_message.is_empty() {
            messages.push(media_message(result_media_of_message));
        }
        if text.is_empty() && parts.is_empty() && calls.is_empty() {
            continue;
        }
        let needs_parts = parts.iter().any(|p| p["type"] != "text") || cached;
        let mut msg = Map::new();
        msg.insert("role".into(), json!(role));
        msg.insert(
            "content".into(),
            if needs_parts {
                Value::Array(parts)
            } else {
                json!(text.join("\n"))
            },
        );
        if !calls.is_empty() {
            msg.insert("tool_calls".into(), Value::Array(calls));
        }
        if !reasoning.is_empty() && role == "assistant" {
            msg.insert("reasoning_content".into(), json!(reasoning));
        }
        messages.push(Value::Object(msg));
    }

    let mut out = Map::new();
    out.insert("model".into(), json!(model));
    out.insert("messages".into(), Value::Array(messages));
    for (from, to) in [
        ("max_tokens", "max_tokens"),
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("stop_sequences", "stop"),
    ] {
        if !body[from].is_null() {
            out.insert(to.into(), body[from].clone());
        }
    }
    let format = &body["output_config"]["format"];
    if format["type"] == "json_schema" {
        out.insert("response_format".into(), json!({ "type": "json_schema", "json_schema": { "name": "reply", "schema": format["schema"], "strict": false } }));
    }
    if body["stream"] == true {
        out.insert("stream".into(), json!(true));
        out.insert("stream_options".into(), json!({ "include_usage": true }));
    }
    let tools: Vec<Value> = super::client_tools(body)
        .map(|t| with_marker(json!({ "type": "function", "function": { "name": super::short_name(t["name"].as_str().unwrap_or_default()), "description": t["description"], "parameters": t["input_schema"] } }), t, cache))
        .collect();
    if !tools.is_empty() {
        out.insert("tools".into(), Value::Array(tools));
        let choice = match body["tool_choice"]["type"].as_str() {
            Some("any") => Some(json!("required")),
            Some("none") => Some(json!("none")),
            Some("tool") => Some(
                json!({ "type": "function", "function": { "name": super::short_name(body["tool_choice"]["name"].as_str().unwrap_or_default()) } }),
            ),
            Some("auto") => Some(json!("auto")),
            _ => None,
        };
        if let Some(c) = choice {
            out.insert("tool_choice".into(), c);
        }
        // Only with tools: OpenAI refuses it on a request with none.
        if body["tool_choice"]["disable_parallel_tool_use"] == true {
            out.insert("parallel_tool_calls".into(), json!(false));
        }
    }
    // The request's own marker (automatic caching) is a field of the chat request too.
    if cache && !body["cache_control"].is_null() {
        out.insert("cache_control".into(), body["cache_control"].clone());
    }
    Value::Object(out)
}

/// Gemini's and Ollama's chat endpoints finish a tool call with "stop", so the calls decide.
fn stop_reason(finish: Option<&str>, has_calls: bool) -> &'static str {
    match finish {
        Some("length") => "max_tokens",
        Some("tool_calls") | Some("function_call") => "tool_use",
        Some("content_filter") => "refusal",
        _ if has_calls => "tool_use",
        _ => "end_turn",
    }
}

fn error_body(message: &str) -> Value {
    json!({ "type": "error", "error": { "type": "api_error", "message": message } })
}

/// The error a provider put in the body of a reply or the chunk of a stream, which some do under a 200.
pub fn failure(v: &Value) -> Option<Value> {
    match &v["error"] {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        e => Some(error_body(
            e["message"]
                .as_str()
                .or(e.as_str())
                .unwrap_or("the model failed"),
        )),
    }
}

/// Anthropic's usage for a chat one, whose prompt count holds the tokens read from and written to the cache.
pub(super) fn usage(u: &Value) -> Value {
    let detail = |k: &str| u["prompt_tokens_details"][k].as_u64().unwrap_or(0);
    let (cached, written) = (detail("cached_tokens"), detail("cache_write_tokens"));
    let input = u["prompt_tokens"].as_u64().unwrap_or(0);
    json!({ "input_tokens": input.saturating_sub(cached + written), "cache_read_input_tokens": cached,
        "cache_creation_input_tokens": written, "output_tokens": u["completion_tokens"].as_u64().unwrap_or(0) })
}

fn message_id(id: &Value) -> String {
    format!(
        "msg_{}",
        id.as_str().unwrap_or("0").trim_start_matches("chatcmpl-")
    )
}

/// What the harness is told when a chat model wrote its tool call into its text.
pub const LEAKED_TOOL_CALL: &str = "mmate: the model wrote a tool call into its text instead of calling the tool, so the turn is not ended; retry";

/// The markers of GLM's arguments, `<tool_call>name<arg_key>k</arg_key><arg_value>v</arg_value></tool_call>`
/// ([the template](https://huggingface.co/zai-org/GLM-4.5/blob/main/chat_template.jinja)).
const ARG_MARKERS: [&str; 4] = ["<arg_key>", "</arg_key>", "<arg_value>", "</arg_value>"];

/// Some open chat models leave a Qwen-style `<tool_call>` tag in their text instead of calling the tool. Ended as a
/// normal turn, the harness stops with no error to read. A reply whose tags are all [`mentioned`] or examples is not
/// that. A call let through is lost, and a false error is only retried, so one tag left keeps what [`tags_left`]
/// found. Judging what is left by it instead would not do: in a call cut in a parser's source, hiding a later
/// mention makes an earlier, closed tag the last one.
pub fn leaked_call(text: &str) -> bool {
    tags_left(text) && {
        let left = without_mentions(text);
        let mut tags = ["<tool_call", "</tool_call>"].iter().chain(&ARG_MARKERS);
        tags.any(|tag| left.contains(tag))
    }
}

/// A tag that closes the text, or never closes, is a leak; one followed by more prose is not. So is a call whose head
/// the provider ate (GLM, issue 22): its arguments, or its closing tag, reach the text with no opening tag before
/// them. A model writing about the format has written the opening tag first.
fn tags_left(text: &str) -> bool {
    let text = text.trim_end();
    let before_a_tag = &text[..text.find("<tool_call").unwrap_or(text.len())];
    if ARG_MARKERS.iter().any(|m| before_a_tag.contains(m)) {
        return true;
    }
    match text.rfind("<tool_call") {
        Some(i) => text.ends_with("</tool_call>") || !text[i..].contains("</tool_call>"),
        None => text.ends_with("</tool_call>"),
    }
}

/// `text` without the `<` of the tags it only talks about: those [`mentioned`], and those of an example.
fn without_mentions(text: &str) -> String {
    let mut out = text.as_bytes().to_vec();
    let mut hide = |code: std::ops::Range<usize>| {
        for i in code {
            if out[i] == b'<' {
                out[i] = b' ';
            }
        }
    };
    // An example is code whose tags are all paired. A call that was cut, or lost its head, never is.
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        // The first backtick of a line with the second, the third with the fourth.
        let mut ticks = line.match_indices('`').map(|(i, _)| at + i);
        while let (Some(open), Some(close)) = (ticks.next(), ticks.next()) {
            if all_paired(text, open + 1..close) {
                hide(open + 1..close);
            }
        }
        at += line.len();
    }
    for code in super::textcall::fences(text).0 {
        // The tag alone in a fence is the tag being shown: a call has a name or JSON to go with it.
        let alone = matches!(text[code.clone()].trim(), "<tool_call>" | "<tool_calls>");
        if alone || all_paired(text, code.clone()) {
            hide(code);
        }
    }
    for (i, _) in text.match_indices('<') {
        if mentioned(text, i) {
            out[i] = b' ';
        }
    }
    String::from_utf8(out).expect("an ASCII byte replaced another")
}

/// Whether every call tag in `code` that is not [`mentioned`] is closed, in order.
fn all_paired(text: &str, code: std::ops::Range<usize>) -> bool {
    let mut open = vec![];
    for (i, _) in text[code.clone()].match_indices('<') {
        let at = code.start + i;
        if mentioned(text, at) {
            continue;
        }
        let tag = &text[at + 1..code.end];
        let (closes, tag) = match tag.strip_prefix('/') {
            Some(tag) => (true, tag),
            None => (false, tag),
        };
        // `<tool_call` stands for `<tool_calls>` too.
        let kinds = ["tool_call", "arg_key>", "arg_value>"];
        let Some(kind) = kinds.into_iter().find(|k| tag.starts_with(k)) else {
            continue;
        };
        if !closes {
            open.push(kind);
        } else if open.pop() != Some(kind) {
            return false;
        }
    }
    open.is_empty()
}

/// Whether the tag at `at` is one the reply talks about: quoted on its own, or named as a tag.
fn mentioned(text: &str, at: usize) -> bool {
    let name = text[at + 1..].trim_start_matches(|c: char| matches!(c, 'a'..='z' | '_' | '/'));
    let tag = &text[at + 1..text.len() - name.len()];
    // Another tag, unlike `<tool_call_begin>`, which some templates open a call with.
    if tag == "tool_call_id" && name.starts_with('>') {
        return true;
    }
    let call_tags = ["tool_call", "tool_calls", "arg_key", "arg_value"];
    if !call_tags.contains(&tag.trim_start_matches('/')) {
        return false;
    }
    let after = name.strip_prefix('>').unwrap_or(name);
    let quote = text[..at].chars().next_back();
    let quoted = quote
        .filter(|c| matches!(c, '`' | '"' | '\''))
        .and_then(|q| after.strip_prefix(q))
        // A value cut short may start with the quote that happens to stand before its tag.
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '<'));
    // "the <tool_call> tag", "<arg_value> tags." and not a tool or a command that begins with "tag".
    let named = after.strip_prefix(" tag").is_some_and(|rest| {
        let rest = rest.strip_prefix('s').unwrap_or(rest);
        rest.starts_with(['.', ',', ';', ':', '?', '!', ')'])
            || rest
                .strip_prefix(' ')
                .is_some_and(|word| word.starts_with(char::is_alphabetic))
    });
    quoted || named
}

/// Whether a reply of `text` leaves a call in it: [`leaked_call`], or, with `offered` tools, a written one not made.
pub fn left_a_call(text: &str, offered: &[Value]) -> bool {
    leaked_call(text) || !offered.is_empty() && super::textcall::ends_a_call(text)
}

/// Anthropic message for a non-streaming chat response.
pub fn response(chat: &Value, model: &str) -> Value {
    let choice = &chat["choices"][0];
    let m = &choice["message"];
    let mut content = vec![];
    if let Some(r) = m["reasoning_content"]
        .as_str()
        .or(m["reasoning"].as_str())
        .filter(|r| !r.is_empty())
    {
        content.push(json!({ "type": "thinking", "thinking": r, "signature": "" }));
    }
    if let Some(t) = m["content"].as_str().filter(|t| !t.is_empty()) {
        content.push(json!({ "type": "text", "text": t }));
    }
    for (n, c) in m["tool_calls"].as_array().into_iter().flatten().enumerate() {
        let input = input_of(&c["function"]["arguments"]);
        let id = c["id"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| super::textcall::id(&message_id(&chat["id"]), n));
        content.push(
            json!({ "type": "tool_use", "id": id, "name": c["function"]["name"], "input": input }),
        );
    }
    json!({ "id": message_id(&chat["id"]), "type": "message", "role": "assistant", "model": model, "content": content,
        "stop_reason": stop_reason(choice["finish_reason"].as_str(), m["tool_calls"].as_array().is_some_and(|c| !c.is_empty())), "stop_sequence": null, "usage": usage(&chat["usage"]) })
}

pub fn error(status: u16, body: &[u8]) -> Value {
    let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let message = v["error"]["message"]
        .as_str()
        .or(v["detail"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| String::from_utf8_lossy(&body[..body.len().min(300)]).into_owned());
    let kind = match status {
        400 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        429 => "rate_limit_error",
        _ => "api_error",
    };
    json!({ "type": "error", "error": { "type": kind, "message": message } })
}

#[derive(PartialEq, Clone, Copy)]
enum Open {
    Thinking,
    Text,
    Tool(u64),
}

/// One tool call the stream has emitted: arguments arrive as `input_json_delta` fragments.
struct Call {
    n: u64,
    id: String,
    name: String,
    args: String,
}

/// Whether the closing `message_delta`/`message_stop` still wait: a held tail is emitted by
/// `finish_with`, which needs the tool-call verdicts the caller computes after the stream ends.
#[derive(PartialEq, Clone, Copy)]
enum Tail {
    Pending,
    Held,
    Done,
}

/// Turns chat SSE chunks into Anthropic SSE events as they arrive.
pub struct Stream {
    model: String,
    buffer: Vec<u8>,
    started: bool,
    tail: Tail,
    hold: bool,
    open: Option<Open>,
    next_index: u64,
    tools: Vec<(u64, u64)>,
    calls: Vec<Call>,
    id: Value,
    finish: Option<String>,
    usage: Value,
    /// The provider reported a failure mid-stream: the client got an `error` event, and no clean end follows.
    failed: bool,
    /// The text so far, to tell a leaked tool call at the end.
    text: String,
    /// The tools of the request, so that a call written into the text can be made. With none, text goes as it comes.
    offered: Vec<Value>,
    /// How much of `text` has gone to the client.
    sent: usize,
    /// Where in `text` what may be a written call starts: nothing from there on is sent before the reply ends.
    held: Option<usize>,
    /// The host that served the stream, when the router in front of the model says (OpenRouter's `provider`).
    host: Option<String>,
}

/// The host a router in front of the model says served a reply (OpenRouter's `provider`). It is shown in
/// a terminal, so control characters are left out.
pub fn host_of(reply: &Value) -> Option<String> {
    let host: String = reply["provider"]
        .as_str()?
        .chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect();
    (!host.is_empty()).then_some(host)
}

fn sse(out: &mut Vec<u8>, event: &str, data: Value) {
    out.extend_from_slice(format!("event: {event}\ndata: {data}\n\n").as_bytes());
}

impl Stream {
    pub fn new(model: &str, hold_tail: bool) -> Stream {
        Stream {
            model: model.into(),
            buffer: vec![],
            started: false,
            tail: Tail::Pending,
            hold: hold_tail,
            open: None,
            next_index: 0,
            tools: vec![],
            calls: vec![],
            id: Value::Null,
            finish: None,
            usage: Value::Null,
            failed: false,
            text: String::new(),
            offered: vec![],
            sent: 0,
            held: None,
            host: None,
        }
    }

    /// Makes the calls to `tools` that the model writes into its text ([`textcall`](super::textcall)).
    pub fn offering(mut self, tools: Vec<Value>) -> Stream {
        self.offered = tools;
        self
    }

    /// Sends the text up to `end` that has not gone yet.
    fn send_text(&mut self, out: &mut Vec<u8>, end: usize) {
        // A reply that is only a written call would otherwise start with a block of blank lines.
        let blank =
            self.sent == 0 && !self.offered.is_empty() && self.text[..end].trim().is_empty();
        if end <= self.sent || blank {
            return;
        }
        let i = self.block(out, Open::Text, json!({ "type": "text", "text": "" }));
        sse(
            out,
            "content_block_delta",
            json!({ "type": "content_block_delta", "index": i, "delta": { "type": "text_delta", "text": &self.text[self.sent..end] } }),
        );
        self.sent = end;
    }

    /// Sends what was held back as the text it is.
    fn release(&mut self, out: &mut Vec<u8>) {
        if self.held.take().is_some() {
            self.send_text(out, self.text.len());
        }
    }

    /// No more text comes: what was held back is the calls it spells, or text after all. A call that leaked and
    /// cannot be made is not shown, since the turn ends in an error.
    fn settle(&mut self, out: &mut Vec<u8>) {
        let Some(at) = self.held else { return };
        if self.calls.is_empty() {
            // Cut off or filtered: what is there may not be what the model meant to run.
            let whole = super::textcall::ran_to_its_end(self.finish.as_deref());
            let calls = whole.then(|| super::textcall::calls_at(&self.text, at, &self.offered));
            if let Some(calls) = calls.flatten() {
                self.held = None;
                for (n, (name, input)) in calls.into_iter().enumerate() {
                    let id = super::textcall::id(&message_id(&self.id), n);
                    let n = n as u64;
                    let i = self.block(
                        out,
                        Open::Tool(n),
                        json!({ "type": "tool_use", "id": id, "name": name, "input": {} }),
                    );
                    let args = input.to_string();
                    sse(
                        out,
                        "content_block_delta",
                        json!({ "type": "content_block_delta", "index": i, "delta": { "type": "input_json_delta", "partial_json": args } }),
                    );
                    self.calls.push(Call { n, id, name, args });
                }
                return;
            }
            if left_a_call(&self.text, &self.offered) {
                return;
            }
        }
        self.release(out);
    }

    pub fn host(&self) -> Option<String> {
        self.host.clone()
    }

    fn close(&mut self, out: &mut Vec<u8>) {
        if self.open.take().is_some() {
            sse(
                out,
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": self.next_index - 1 }),
            );
        }
    }

    fn start(&mut self, out: &mut Vec<u8>) {
        if !self.started {
            self.started = true;
            sse(
                out,
                "message_start",
                json!({ "type": "message_start", "message": { "id": message_id(&self.id), "type": "message", "role": "assistant",
                "model": self.model, "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": { "input_tokens": 0, "output_tokens": 0 } } }),
            );
        }
    }

    fn block(&mut self, out: &mut Vec<u8>, kind: Open, start: Value) -> u64 {
        if self.open != Some(kind) {
            self.close(out);
            sse(
                out,
                "content_block_start",
                json!({ "type": "content_block_start", "index": self.next_index, "content_block": start }),
            );
            self.open = Some(kind);
            self.next_index += 1;
        }
        self.next_index - 1
    }

    /// Bytes of the upstream stream in, Anthropic SSE out.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.buffer.extend_from_slice(bytes);
        let mut out = vec![];
        while let Some(end) = self.buffer.windows(1).position(|w| w == b"\n") {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim_end().strip_prefix("data:") else {
                continue;
            };
            self.chunk(data.trim(), &mut out);
        }
        out
    }

    fn chunk(&mut self, data: &str, out: &mut Vec<u8>) {
        if self.failed {
            return;
        }
        if data == "[DONE]" {
            self.end(out);
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            return;
        };
        // OpenRouter and others report a failure after the first tokens as an `error` object, or as finish "error".
        let error = failure(&v).or_else(|| {
            (v["choices"][0]["finish_reason"] == "error").then(|| error_body("the model failed"))
        });
        if let Some(e) = error {
            self.failed = true;
            sse(out, "error", e);
            return;
        }
        if self.id.is_null() {
            self.id = v["id"].clone();
        }
        if self.host.is_none() {
            self.host = host_of(&v);
        }
        if !v["usage"].is_null() {
            self.usage = usage(&v["usage"]);
        }
        let Some(choice) = v["choices"].get(0) else {
            return;
        };
        let delta = &choice["delta"];
        if let Some(r) = delta["reasoning_content"]
            .as_str()
            .or(delta["reasoning"].as_str())
            .filter(|r| !r.is_empty())
        {
            self.release(out);
            self.start(out);
            let i = self.block(
                out,
                Open::Thinking,
                json!({ "type": "thinking", "thinking": "", "signature": "" }),
            );
            sse(
                out,
                "content_block_delta",
                json!({ "type": "content_block_delta", "index": i, "delta": { "type": "thinking_delta", "thinking": r } }),
            );
        }
        // Set by the Responses and Gemini translators: what the next turn must carry, kept in the block's signature.
        if let Some(sig) = delta["reasoning_signature"].as_str() {
            if self.finish.is_none() {
                self.release(out);
            }
            self.start(out);
            let i = self.block(
                out,
                Open::Thinking,
                json!({ "type": "thinking", "thinking": "", "signature": "" }),
            );
            sse(
                out,
                "content_block_delta",
                json!({ "type": "content_block_delta", "index": i, "delta": { "type": "signature_delta", "signature": sig } }),
            );
            // Two signatures in one block would reach a client that joins the deltas as one.
            self.close(out);
        }
        if let Some(t) = delta["content"].as_str().filter(|t| !t.is_empty()) {
            self.text.push_str(t);
            self.start(out);
            if !self.offered.is_empty() {
                use super::textcall::{may_open, opening};
                self.held = self.held.filter(|&at| may_open(&self.text[at..]));
                self.held = self.held.or_else(|| opening(&self.text, self.sent));
            }
            let sent = self.sent;
            self.send_text(out, self.held.unwrap_or(self.text.len()));
            if self.held.is_some() && self.sent == sent {
                // The model is still at it: keeps the client, and the router's wait for a first token, from giving up.
                sse(out, "ping", json!({ "type": "ping" }));
            }
        }
        for c in delta["tool_calls"].as_array().into_iter().flatten() {
            self.release(out);
            self.start(out);
            let n = c["index"].as_u64().unwrap_or(0);
            // Some providers number every parallel call 0 and tell them apart by id.
            let new_id = c["id"].as_str().filter(|id| {
                !id.is_empty()
                    && self
                        .calls
                        .iter()
                        .rev()
                        .find(|c| c.n == n)
                        .is_some_and(|c| c.id != *id)
            });
            let known = self
                .tools
                .iter()
                .find(|(k, _)| *k == n)
                .map(|(_, i)| *i)
                .filter(|_| new_id.is_none());
            let i = match known {
                Some(i) => i,
                None => {
                    self.tools.retain(|(k, _)| *k != n);
                    self.close(out);
                    let i = self.next_index;
                    let told = c["function"]["name"].as_str().unwrap_or_default();
                    let name = super::long_name(told, &self.offered).to_string();
                    let id = c["id"]
                        .as_str()
                        .map(str::to_string)
                        // Made from the reply's own id: Anthropic refuses a conversation with an id in two turns.
                        .unwrap_or_else(|| super::textcall::id(&message_id(&self.id), n as usize));
                    self.block(
                        out,
                        Open::Tool(n),
                        json!({ "type": "tool_use", "id": id, "name": name, "input": {} }),
                    );
                    self.tools.push((n, i));
                    self.calls.push(Call {
                        n,
                        id,
                        name,
                        args: String::new(),
                    });
                    i
                }
            };
            let arguments = &c["function"]["arguments"];
            // Some providers send the value, not its text, and may open a call with `{}` before the text.
            let text =
                (!arguments.is_null() && *arguments != json!({})).then(|| arguments_of(arguments));
            if let Some(args) = text.as_deref().filter(|a| !a.is_empty()) {
                let call = self.calls.iter_mut().rev().find(|c| c.n == n);
                // A tool that takes nothing gets `null` from some models, where the harness wants an object.
                let args = match &call {
                    Some(call) if call.args.is_empty() && args.trim() == "null" => "{}",
                    _ => args,
                };
                if let Some(call) = call {
                    call.args.push_str(args);
                }
                sse(
                    out,
                    "content_block_delta",
                    json!({ "type": "content_block_delta", "index": i, "delta": { "type": "input_json_delta", "partial_json": args } }),
                );
            }
        }
        // Some providers send `""` until the last chunk.
        if let Some(f) = choice["finish_reason"].as_str().filter(|f| !f.is_empty()) {
            self.finish = Some(f.into());
            self.settle(out);
        }
    }

    /// Closes the message. The usage chunk comes after `finish_reason`, so this waits for `[DONE]` or the end of the stream.
    pub fn end(&mut self, out: &mut Vec<u8>) {
        if self.failed || self.tail != Tail::Pending {
            return;
        }
        // Before the verdicts are asked for, so that a call made from text is reviewed like any other.
        self.settle(out);
        if self.hold {
            // The tail carries the safeguard verdicts, which are only known after the stream ends.
            self.tail = Tail::Held;
            return;
        }
        self.tail = Tail::Done;
        self.emit_tail(out, None);
    }

    fn emit_tail(&mut self, out: &mut Vec<u8>, safeguards: Option<&Value>) {
        self.start(out);
        self.close(out);
        if self.calls.is_empty() && left_a_call(&self.text, &self.offered) {
            // An error the harness retries by itself, in place of a turn that ends with no tool call to run.
            sse(
                out,
                "error",
                json!({ "type": "error", "error": { "type": "overloaded_error", "message": LEAKED_TOOL_CALL } }),
            );
            return;
        }
        let usage = if self.usage.is_null() {
            json!({ "output_tokens": 0 })
        } else {
            self.usage.clone()
        };
        let mut delta = json!({ "stop_reason": stop_reason(self.finish.as_deref(), !self.calls.is_empty()), "stop_sequence": null });
        if let Some(s) = safeguards {
            delta["safeguard_results"] = s.clone();
        }
        sse(
            out,
            "message_delta",
            json!({ "type": "message_delta", "delta": delta, "usage": usage }),
        );
        sse(out, "message_stop", json!({ "type": "message_stop" }));
    }

    /// The tool calls this stream emitted, in order, with their assembled arguments.
    pub fn pending(&self) -> Vec<PendingCall> {
        self.calls
            .iter()
            .map(|c| PendingCall {
                id: c.id.clone(),
                name: c.name.clone(),
                // `Null`, which is never approved, for arguments that are not JSON: the client gets them as they are.
                input: match c.args.trim() {
                    "" => json!({}),
                    args => serde_json::from_str(args).unwrap_or_default(),
                },
            })
            .collect()
    }

    /// The upstream bytes ended. A stream that stops with no `[DONE]` and no finish reason was cut off:
    /// the client gets an `error` event, not a finished answer (whose half-sent tool call would run).
    fn cut_off(&mut self, out: &mut Vec<u8>) -> bool {
        if self.failed || self.tail != Tail::Pending || self.finish.is_some() {
            return false;
        }
        self.failed = true;
        sse(
            out,
            "error",
            error_body("the provider's stream ended before the model finished"),
        );
        true
    }

    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = vec![];
        if !self.cut_off(&mut out) {
            self.end(&mut out);
        }
        out
    }

    /// Emits the held tail with the safeguard results in the final `message_delta`'s delta.
    pub fn finish_with(&mut self, safeguards: &Value) -> Vec<u8> {
        let mut out = vec![];
        if self.cut_off(&mut out) || self.failed || self.tail == Tail::Done {
            return out;
        }
        self.tail = Tail::Done;
        self.emit_tail(&mut out, Some(safeguards));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_keep_images_tools_and_reasoning() {
        let body = json!({ "model": "x", "max_tokens": 10, "stream": true,
            "system": [{ "type": "text", "text": "be brief", "cache_control": { "type": "ephemeral" } }],
            "tools": [{ "name": "t", "description": "d", "input_schema": { "type": "object" } }],
            "thinking": { "type": "adaptive" }, "output_config": { "effort": "low" },
            "messages": [
                { "role": "user", "content": [{ "type": "text", "text": "hi" }, { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA" } }] },
                { "role": "assistant", "content": [{ "type": "thinking", "thinking": "hm", "signature": "s" }, { "type": "text", "text": "ok" }, { "type": "tool_use", "id": "c1", "name": "t", "input": { "a": 1 } }] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "c1", "content": [{ "type": "text", "text": "done" }] }, { "type": "text", "text": "next" }] } ] });
        let r = request(&body, "up/model", false);
        assert_eq!(r["model"], "up/model");
        assert_eq!(r["stream_options"]["include_usage"], true);
        assert!(r.get("thinking").is_none() && r.get("output_config").is_none());
        let m = r["messages"].as_array().unwrap();
        assert_eq!(m[0], json!({ "role": "system", "content": "be brief" }));
        assert_eq!(
            m[1]["content"][1]["image_url"]["url"],
            "data:image/png;base64,AA"
        );
        assert_eq!(m[2]["reasoning_content"], "hm");
        assert_eq!(m[2]["tool_calls"][0]["function"]["arguments"], "{\"a\":1}");
        assert_eq!(
            m[3],
            json!({ "role": "tool", "tool_call_id": "c1", "content": "done" })
        );
        assert_eq!(m[4], json!({ "role": "user", "content": "next" }));
        assert_eq!(
            r["tools"][0]["function"]["parameters"],
            json!({ "type": "object" })
        );
    }

    #[test]
    fn a_json_schema_and_one_tool_call_at_a_time_reach_the_chat_api() {
        let schema = json!({ "type": "object" });
        let body = json!({ "messages": [],
            "output_config": { "format": { "type": "json_schema", "schema": schema } },
            "tools": [{ "name": "a", "input_schema": {} }],
            "tool_choice": { "type": "auto", "disable_parallel_tool_use": true } });
        let out = request(&body, "m", false);
        assert_eq!(out["response_format"]["json_schema"]["schema"], schema);
        assert_eq!(out["parallel_tool_calls"], false);
        // Neither is sent unasked, and the limit is not sent with no tools to limit.
        let plain = request(
            &json!({ "messages": [], "tools": body["tools"] }),
            "m",
            false,
        );
        assert!(
            plain.get("response_format").is_none() && plain.get("parallel_tool_calls").is_none()
        );
        let bare = request(
            &json!({ "messages": [], "tool_choice": body["tool_choice"] }),
            "m",
            false,
        );
        assert!(bare.get("parallel_tool_calls").is_none());
    }

    #[test]
    fn cache_markers_travel_only_to_a_provider_that_takes_them() {
        let body = json!({
            "cache_control": { "type": "ephemeral" },
            "system": [{ "type": "text", "text": "be brief", "cache_control": { "type": "ephemeral" } }],
            "messages": [{ "role": "user", "content": [
                { "type": "text", "text": "hello", "cache_control": { "type": "ephemeral" } }] }] });
        let plain = request(&body, "m", false);
        assert!(plain["cache_control"].is_null(), "{plain}");
        assert_eq!(plain["messages"][0]["content"], "be brief");
        assert_eq!(plain["messages"][1]["content"], "hello");
        let cached = request(&body, "m", true);
        assert_eq!(
            cached["messages"][0]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert_eq!(cached["messages"][1]["content"][0]["text"], "hello");
        assert_eq!(
            cached["messages"][1]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
    }

    #[test]
    fn an_image_in_a_tool_result_follows_it_as_a_user_message() {
        let body = json!({ "messages": [
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "t", "name": "shot", "input": {} }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": [
                { "type": "text", "text": "done" },
                { "type": "image", "source": { "type": "url", "url": "http://i/x.png" } }] }] }] });
        let m = request(&body, "m", false)["messages"].clone();
        assert_eq!(m[1]["role"], "tool");
        assert_eq!(m[1]["content"], "done");
        assert_eq!(m[2]["role"], "user");
        assert_eq!(m[2]["content"][1]["image_url"]["url"], "http://i/x.png");
    }

    fn content(s: &mut Stream, text: &str) -> String {
        let chunk = json!({ "id": "chatcmpl-1", "choices": [{ "delta": { "content": text } }] });
        String::from_utf8(s.feed(format!("data: {chunk}\n").as_bytes())).unwrap()
    }

    #[test]
    fn a_call_made_from_text_is_there_for_the_verdicts() {
        let tool = json!({ "name": "ls", "input_schema": { "type": "object" } });
        let mut s = Stream::new("m", true).offering(vec![tool]);
        content(&mut s, "<invoke name=\"ls\">\n</invoke>");
        s.feed(b"data: [DONE]\n");
        // The review reads these before the tail is sent.
        assert_eq!(s.pending()[0].name, "ls");
        let tail = String::from_utf8(s.finish_with(&json!([]))).unwrap();
        assert!(tail.contains("\"stop_reason\":\"tool_use\""), "{tail}");
    }

    #[test]
    fn a_call_in_a_cut_off_or_filtered_reply_is_not_made() {
        for finish in [
            "length",
            "content_filter",
            "aborted",
            "insufficient_system_resource",
        ] {
            let tool = json!({ "name": "ls", "input_schema": { "type": "object" } });
            let mut s = Stream::new("m", false).offering(vec![tool.clone()]);
            content(&mut s, "<invoke name=\"ls\">\n</invoke>");
            let end = json!({ "choices": [{ "delta": {}, "finish_reason": finish }] });
            s.feed(format!("data: {end}\ndata: [DONE]\n").as_bytes());
            assert!(s.pending().is_empty(), "{finish}");
            let mut message = response(
                &json!({ "choices": [{ "message": { "content": "<invoke name=\"ls\">\n</invoke>" }, "finish_reason": finish }] }),
                "m",
            );
            super::super::textcall::recover(&mut message, &[tool], Some(finish));
            assert_eq!(message["content"][0]["type"], "text", "{finish}");
        }
    }

    #[test]
    fn only_what_may_be_a_call_is_held_back() {
        let tool = json!({ "name": "ls", "input_schema": { "type": "object" } });
        let mut s = Stream::new("m", false).offering(vec![tool.clone()]);
        // HTML opening a line is sent as it streams.
        assert!(content(&mut s, "See:\n<det").contains("<det"));
        assert!(content(&mut s, "ails>").contains("ails>"));
        // A tag that may open a call waits, and goes once it turns out to be prose.
        assert!(!content(&mut s, "\n<tool_calls>").contains("<tool_calls>"));
        let held = content(&mut s, " is a tag");
        assert!(
            held.contains("event: ping") && !held.contains("is a tag"),
            "{held}"
        );
        let mut s = Stream::new("m", false).offering(vec![tool]);
        content(
            &mut s,
            "Call it so:\n<invoke name=\"ls\">\n</invoke>\nThat lists them.",
        );
        let end = String::from_utf8(s.feed(
            b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\ndata: [DONE]\n",
        ))
        .unwrap();
        assert!(
            end.contains("That lists them.") && end.contains("end_turn"),
            "{end}"
        );
        assert!(s.pending().is_empty());
    }

    /// The Anthropic events of a reply that streams `deltas` to a request with an `ls` tool, then stops.
    fn replied(deltas: &[Value]) -> String {
        let tool = json!({ "name": "ls", "input_schema": { "type": "object" } });
        let mut s = Stream::new("m", false).offering(vec![tool]);
        let mut out = vec![];
        for delta in deltas {
            // Some providers send `""` until the last chunk.
            let chunk =
                json!({ "id": "chatcmpl-1", "choices": [{ "delta": delta, "finish_reason": "" }] });
            out.extend(s.feed(format!("data: {chunk}\n").as_bytes()));
        }
        out.extend(s.feed(
            b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\ndata: [DONE]\n",
        ));
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_call_split_over_chunks_is_made_and_leaves_no_blank_text() {
        let out = replied(&[
            json!({ "content": "\n\n" }),
            json!({ "content": "<invoke name=\"ls\">\n" }),
            json!({ "content": "</invoke>" }),
        ]);
        let reply = crate::threads::message_of(&out).unwrap();
        assert_eq!(reply.stop_reason.as_deref(), Some("tool_use"), "{out}");
        assert_eq!(reply.content.len(), 1, "{out}");
    }

    #[test]
    fn a_tool_name_too_long_for_chat_is_shortened_and_given_back() {
        let long = "mcp__server__".repeat(6);
        let tools = vec![json!({ "name": long, "input_schema": { "type": "object" } })];
        let r = request(
            &json!({ "messages": [], "tools": tools, "tool_choice": { "type": "tool", "name": long } }),
            "m",
            false,
        );
        let told = r["tools"][0]["function"]["name"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(told.len(), 64);
        assert_eq!(r["tool_choice"]["function"]["name"], told);
        let call = json!({ "index": 0, "function": { "name": told, "arguments": "{}" } });
        let mut s = Stream::new("m", false).offering(tools.clone());
        let chunk = json!({ "id": "c", "choices": [{ "delta": { "tool_calls": [call] } }] });
        let out = String::from_utf8(s.feed(format!("data: {chunk}\n").as_bytes())).unwrap();
        assert!(out.contains(&format!("\"name\":\"{long}\"")), "{out}");
        let mut whole = response(
            &json!({ "choices": [{ "message": { "tool_calls": [call] } }] }),
            "m",
        );
        crate::translate::restore_names(&mut whole, &tools);
        assert_eq!(whole["content"][0]["name"], long.as_str());
        assert_eq!(whole["content"][0]["id"], "toolu_0_0");
        // A call written as text names the tool as the model was told it.
        let written = format!("<invoke name=\"{told}\">\n</invoke>");
        let calls = crate::translate::textcall::parse(&written, &tools).unwrap();
        assert_eq!(calls[0].0, long);
    }

    #[test]
    fn cache_writes_are_counted_apart_from_the_input() {
        let u = usage(&json!({ "prompt_tokens": 100, "completion_tokens": 5,
            "prompt_tokens_details": { "cached_tokens": 30, "cache_write_tokens": 20 } }));
        assert_eq!(
            u,
            json!({ "input_tokens": 50, "cache_read_input_tokens": 30, "cache_creation_input_tokens": 20, "output_tokens": 5 })
        );
    }

    #[test]
    fn a_call_with_no_id_gets_one_of_its_replys_own() {
        let out = replied(&[
            json!({ "tool_calls": [{ "index": 0, "function": { "name": "ls", "arguments": "{}" } }] }),
        ]);
        // From the reply's id, so the next turn's call has another.
        assert!(out.contains("\"id\":\"toolu_1_0\""), "{out}");
    }

    #[test]
    fn held_text_goes_out_before_what_the_model_says_next() {
        let held = json!({ "content": "See:\n<tool_calls>" });
        let call = json!({ "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "ls", "arguments": "{}" } }] });
        for (next, mark) in [
            (call.clone(), "\"tool_use\""),
            (json!({ "reasoning_content": "hm" }), "thinking_delta"),
        ] {
            let out = replied(&[held.clone(), next]);
            assert!(
                out.find("<tool_calls>").unwrap() < out.find(mark).unwrap(),
                "{out}"
            );
        }
        // After a call of the model's own, a written one is only text.
        let out = replied(&[
            call,
            json!({ "content": "<invoke name=\"ls\">\n</invoke>" }),
        ]);
        assert_eq!(out.matches("\"type\":\"tool_use\"").count(), 1, "{out}");
        assert!(out.contains("<invoke"), "{out}");
    }

    #[test]
    fn a_tool_defined_mid_conversation_is_offered_as_its_newest_definition() {
        let tool = |n: &str, d: &str| json!({ "name": n, "description": d, "input_schema": { "type": "object" } });
        let added = |t: Value| json!({ "role": "system", "content": [{ "type": "tool_addition", "tool": { "type": "tool_definition", "definition": t } }] });
        let body = json!({ "tools": [tool("first", "a")], "messages": [
            { "role": "user", "content": "hi" }, added(tool("later", "old")), added(tool("later", "new")),
            added(tool("dropped", "d")),
            { "role": "system", "content": [{ "type": "tool_removal", "tool": { "type": "tool_reference", "name": "dropped" } }] }] });
        let r = request(&body, "m", false);
        let offered: Vec<(&str, &str)> = r["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                let f = &t["function"];
                (
                    f["name"].as_str().unwrap(),
                    f["description"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(offered, [("first", "a"), ("later", "new")]);
    }

    #[test]
    fn a_mid_conversation_tool_change_leaves_no_message_and_a_removed_tool_leaves_the_list() {
        let tool = |n: &str| json!({ "name": n, "description": "d", "input_schema": { "type": "object" } });
        let r = request(
            &json!({ "tools": [tool("keep"), tool("gone")], "messages": [
                { "role": "user", "content": "hi" },
                { "role": "system", "content": [{ "type": "tool_addition", "tool": { "type": "tool_reference", "name": "keep" } }] },
                { "role": "system", "content": [{ "type": "tool_removal", "tool": { "type": "tool_reference", "name": "gone" } }] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t", "content": [
                    { "type": "text", "text": "ok" }, { "type": "tool_reference", "name": "keep" }] }] }] }),
            "m",
            false,
        );
        let roles: Vec<&str> = r["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["user", "tool"]);
        assert_eq!(r["messages"][1]["content"], "ok");
        let names: Vec<&str> = r["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["keep"]);
    }

    #[test]
    fn a_tool_call_left_in_the_text_is_told_from_one_the_model_talks_about() {
        assert!(leaked_call(
            "Now checking.<tool_call>`true`\n</tool_call>\n"
        ));
        assert!(leaked_call("Now checking.<tool_call>{\"name\": \"ls\""));
        assert!(!leaked_call(
            "The <tool_call>x</tool_call> tag is Qwen's, and it is not used here."
        ));
        assert!(!leaked_call("a plain answer"));
    }

    /// A reply about these formats is an answer.
    #[test]
    fn a_tag_the_model_only_mentions_is_no_leak() {
        for said in [
            "Qwen models write calls with a <tool_call> tag, in plain text.",
            "DeepSeek wraps them in <tool_calls> tags.",
            "Each <tool_call> tag in the reply is one call.",
            "GLM puts each value in <arg_value> tags.",
            "Write `<tool_call>` to open it",
            "It ends with `</arg_value>`, and several go in `<tool_calls>`.",
            "```\n<tool_calls>\n```",
            "GLM's format: a <tool_call> tag, the name, then <arg_key>k</arg_key><arg_value>v</arg_value> and </tool_call>.",
            "GLM's format: `<tool_call>`, the name, then <arg_key>k</arg_key><arg_value>v</arg_value> and `</tool_call>`.",
            "<tool_call>name<arg_key>k</arg_key><arg_value>...</arg_value>...</tool_call> is the shape.",
            "Example:\n```xml\n<tool_call>\n```\nThat is the opening tag.",
            "A \\` then `<tool_call>` here",
            "Look for \"<tool_call>\" in the log.",
            "GLM has `<arg_key>`/`<arg_value>` pairs.",
            "Each argument is `<arg_key>name</arg_key>` then `<arg_value>value</arg_value>`.",
            "Parse `<arg_key>k</arg_key><arg_value>v</arg_value>` first",
            "A field such as <tool_call_id> names the call.",
            "`a` and `<arg_key>k</arg_key>` are both code.",
            "```\n<arg_key>k</arg_key><arg_value>v</arg_value>\n```",
            "~~~xml\n<arg_key>k</arg_key>\n<arg_value>v</arg_value>\n~~~\nThat is a pair.",
            "```python\nif line.startswith('<tool_call>'):\n    key = line.split('<arg_key>')[1]\n```\nThat reads it.",
            "```python\nRE = r\"<arg_key>(.*?)</arg_key>\"\n```",
            "```python\nif s.startswith('<tool_call>'):\n    RE = r\"<arg_key>(.*?)</arg_key>\"\n```",
        ] {
            assert!(!leaked_call(said), "{said}");
        }
    }

    /// Nothing that looks like a call, cut or whole, passes for a mention.
    #[test]
    fn a_leaked_or_cut_call_is_never_taken_for_a_mention() {
        for leaked in [
            // Cut at, in or after the tool's name, however it is written.
            "Now.<tool_call",
            "Now.<tool_call>",
            "Now.<tool_calls>\n<tool_call>",
            "Now.<tool_calls>",
            "Now.\n<tool_call>Power",
            "Now.<tool_call>PowerShell command",
            "Now.<tool_call>ls -la",
            "Now.<tool_call>\nls -la",
            "Now.<tool_call>Bash\nrm -rf build",
            "Now.<tool_call>Bash: rm -rf build",
            "Now.<tool_call>ls (\"-a\"",
            "Now.<tool_call> PowerShell",
            "Now.<tool_call> PowerShell<arg_key>",
            "Now.<tool_call name=\"Bash\" args=\"rm -rf",
            "Now.<tool_call id=\"1\">{\"name\":\"ls\"",
            "Now.<tool_call>\n{\"name\": \"ls\", \"argu",
            "<tool_call>\n{\"name\": \"x\", \"arguments\": {\"c\": \"echo `",
            "Now.<tool_callls -la",
            // What only resembles a mention.
            "Now.<tool_call> tag",
            "Now.<tool_call> tag_files",
            "Now.<tool_call> tags\n<arg_key>x",
            "Now.<arg_value> tag -a v1",
            "Now.`<arg_value>`date",
            "Run `ls`<tool_call>`true`",
            "Now.<tool_call_begin>Bash{\"command\": \"ls\"",
            "Now.<tool_call_start>Bash",
            // What stands between two code spans is not in one.
            "`a` <arg_value>v</arg_value> `b`",
            // Cut in a parser's source, after the tags it matches.
            "Now.<tool_call>Write<arg_key>content</arg_key><arg_value>RE = r\"<tool_call>(.*?)</tool_call>\"\nif \"<tool_call>\" in s:\n",
            "<tool_call>\n{\"name\": \"Write\", \"arguments\": {\"content\": \"re = r'<tool_call>(.*)</tool_call>'\\nif '<tool_call>' in s",
            "<tool_call>\n<function=write>\n<parameter=content>\nRE = r\"<tool_call>(.*?)</tool_call>\"\nif \"<tool_call>\" in s:\n",
            // Backticks and fences in the prose or in a call's own argument hide nothing.
            "Press ` then.<tool_call>Bash<arg_key>command</arg_key><arg_value>echo `date`",
            "Don`t stop.<tool_call>Bash<arg_key>command</arg_key><arg_value>echo `date`",
            "Run the ` key.<tool_call>Bash<arg_key>command</arg_key><arg_value>echo `da",
            "cat `x</arg_value><arg_key>b</arg_key><arg_value>y`",
            "see `</arg_value><arg_value>` now",
            "Here:\n```\nls\n<tool_call>Write<arg_key>content</arg_key><arg_value># T\n```\nmore",
            "```xml\n<tool_call>Write<arg_key>content</arg_key><arg_value># T\n```bash\nls",
            "<tool_call>Write<arg_key>c</arg_key><arg_value># T\n```\n<arg_key>k</arg_key>\n```\nmore",
            "Now.<tool_call>Write<arg_key>text</arg_key><arg_value>\n```\n<tool_call>\n```\nmore",
            // Only a closed fence with every tag paired is an example.
            "```\n<tool_call>Run<arg_key>command</arg_key><arg_value>\n```",
            "```\n<arg_value>\n```",
            "```\n<tool_call>\nls\n```",
            "```\n<arg_key>k</arg_value>\n```",
            "```\n<arg_key>k</arg_key><arg_value>v</arg_value>",
            "````\n<arg_value>v</arg_value>\n```",
            "```\n<arg_value>v</arg_value>\n```python",
            "```x```\n<arg_value>v</arg_value>\n```",
            "```\n<arg_value>v</arg_value>\n~~~",
            "Now.'<arg_value>'<<EOF",
            "```\n<tool_call>x</tool_call>\n```\nNow.<tool_call>ls",
            // The head was eaten: cut right after a tag, a value that starts as prose might, or whole.
            "Now.<arg_key>",
            "Now.<arg_value>",
            "Now.</arg_key>\n<arg_value>",
            "Now.<arg_value> ",
            "Now.<arg_value> ls",
            "Now.<arg_value>\nls -la /",
            "Now.<arg_value><!DOCTYPE html>\n<html>",
            "Now.<arg_value>{\n  \"a\": 1",
            "Now.<arg_value>[\n  {\"content\": \"x\"",
            "Now.<arg_value>ls</arg_value></tool_calls>",
            "Now.<arg_value>ls</arg_value>\n</function_calls>",
            "Now.<arg_value>ls</arg_value>\nDone.",
            "Now.ls</arg_value></tool_c",
            "Now.ls</tool_call>",
            "Now.grep '<tool_call>' src</tool_call>",
            "Qwen has a <tool_call> tag. ls</arg_value>",
        ] {
            assert!(leaked_call(leaked), "{leaked}");
        }
    }

    /// GLM writes a call as `<tool_call>name<arg_key>k</arg_key><arg_value>v</arg_value></tool_call>`; when its head
    /// was eaten upstream only the arguments reach the text, with no opening tag before them (issue 22).
    #[test]
    fn a_call_whose_head_was_eaten_is_a_leak_too() {
        // The reply of the report: prose, then the tail of the call.
        assert!(leaked_call(concat!(
            "Checking the page.</arg_key><arg_value>(() => 1)()</arg_value><arg_key>options</arg_key>",
            "<arg_value>{\"timeout_ms\": 120000}</arg_value></tool_call>"
        )));
        assert!(leaked_call("Now.<arg_value>ls -la</arg_value>"));
        assert!(leaked_call("Now.</arg_key>"));
        assert!(leaked_call("Now.</tool_call>\n"));
        // A model that talks about the format writes the opening tag too, or none of the markers.
        assert!(!leaked_call(
            "GLM writes <tool_call>name<arg_key>k</arg_key><arg_value>v</arg_value></tool_call>."
        ));
        assert!(!leaked_call(
            "Each tool call is wrapped in a tool call tag."
        ));
        // A marker after an opening tag is the existing check's to judge, as before.
        assert!(!leaked_call(
            "The <tool_call>x</tool_call> tag is GLM's, and <arg_key> is not used here."
        ));
    }

    #[test]
    fn a_stream_whose_text_leaks_a_tool_call_ends_in_an_error_not_a_stop() {
        let chunk = |c: &str| {
            format!(
                "data: {}\n\n",
                json!({ "id": "x", "choices": [{ "delta": { "content": c }, "index": 0 }] })
            )
        };
        let mut s = Stream::new("m", false);
        let mut out = s.feed(chunk("Now aligning.<tool_call>`true`\n</tool_call>").as_bytes());
        out.extend(s.feed(
            b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        ));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("event: error") && text.contains("overloaded_error"),
            "{text}"
        );
        assert!(!text.contains("message_stop"), "{text}");
    }

    #[test]
    fn more_than_128_tools_all_go_through() {
        let tools: Vec<Value> = (0..200)
            .map(|i| json!({ "name": format!("t{i}"), "input_schema": {} }))
            .collect();
        assert_eq!(
            request(&json!({ "tools": tools, "messages": [] }), "m", false)["tools"]
                .as_array()
                .unwrap()
                .len(),
            200
        );
    }

    #[test]
    fn responses_become_anthropic_messages() {
        let chat = json!({ "id": "chatcmpl-9", "choices": [{ "finish_reason": "tool_calls", "message": { "reasoning_content": "think", "content": "text",
            "tool_calls": [{ "id": "c", "function": { "name": "t", "arguments": "{\"x\":2}" } }] } }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 4, "prompt_tokens_details": { "cached_tokens": 6 } } });
        let r = response(&chat, "m");
        assert_eq!(r["id"], "msg_9");
        assert_eq!(r["stop_reason"], "tool_use");
        assert_eq!(r["content"][0]["type"], "thinking");
        assert_eq!(r["content"][2]["input"], json!({ "x": 2 }));
        assert_eq!(
            r["usage"],
            json!({ "input_tokens": 4, "cache_read_input_tokens": 6, "cache_creation_input_tokens": 0, "output_tokens": 4 })
        );
    }

    #[test]
    fn a_stream_with_reasoning_tool_and_trailing_usage_is_translated() {
        let chunks = [
            r#"{"id":"c1","choices":[{"delta":{"role":"assistant"}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"reasoning_content":"th"}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"content":"hi"}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"t","arguments":""}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"a\""}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            r#"{"id":"c1","choices":[],"usage":{"prompt_tokens":9,"completion_tokens":3}}"#,
        ];
        let mut s = Stream::new("m", false);
        let mut out = vec![];
        for c in chunks {
            // Split mid-line on purpose: network chunks do not respect line ends.
            let line = format!("data: {c}\n\n");
            let (a, b) = line.split_at(line.len() / 2);
            out.extend(s.feed(a.as_bytes()));
            out.extend(s.feed(b.as_bytes()));
        }
        out.extend(s.feed(b"data: [DONE]\n\n"));
        let text = String::from_utf8(out).unwrap();
        let events: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("event: "))
            .collect();
        assert_eq!(
            events,
            [
                "message_start",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "content_block_start",
                "content_block_delta",
                "content_block_delta",
                "content_block_stop",
                "message_delta",
                "message_stop"
            ]
        );
        assert!(text.contains(r#""partial_json":"{\"a\""#));
        assert!(text.contains(r#""stop_reason":"tool_use""#));
        assert!(
            text.contains(r#""output_tokens":3"#),
            "usage that follows finish_reason must survive"
        );
        assert!(s.finish().is_empty(), "a second end adds nothing");
    }

    /// Every chunk of `chunks` through a fresh stream, then `[DONE]`; the events as `(name, data)`.
    fn events_of(chunks: &[&str]) -> (Vec<(String, Value)>, Stream) {
        let mut s = Stream::new("m", false);
        let mut out = vec![];
        for c in chunks {
            out.extend(s.feed(format!("data: {c}\n\n").as_bytes()));
        }
        out.extend(s.feed(b"data: [DONE]\n\n"));
        let text = String::from_utf8(out).unwrap();
        let events = text
            .split("\n\n")
            .filter(|e| !e.is_empty())
            .map(|e| {
                let (name, data) = e.split_once("\ndata: ").unwrap();
                (
                    name.trim_start_matches("event: ").to_string(),
                    serde_json::from_str(data).unwrap(),
                )
            })
            .collect();
        (events, s)
    }

    #[test]
    fn a_stream_cut_off_mid_answer_is_an_error_not_a_finished_answer() {
        for hold in [false, true] {
            let mut s = Stream::new("m", hold);
            let mut out = s.feed(b"data: {\"id\":\"c\",\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"a\",\"function\":{\"name\":\"t\",\"arguments\":\"{\\\"x\\\":\"}}]}}]}\n\n");
            out.extend(if hold {
                s.finish_with(&json!([]))
            } else {
                s.finish()
            });
            let text = String::from_utf8(out).unwrap();
            assert!(
                text.ends_with("}}\n\n") && text.contains("event: error\n"),
                "{text}"
            );
            assert!(!text.contains("message_stop"), "{text}");
        }
        // With a finish reason, the missing [DONE] is only a missing [DONE].
        let mut s = Stream::new("m", false);
        s.feed(b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n");
        assert!(
            String::from_utf8(s.finish())
                .unwrap()
                .contains("message_stop")
        );
    }

    #[test]
    fn tool_calls_end_in_tool_use_even_when_the_provider_says_stop() {
        // Gemini's and Ollama's chat endpoints finish a tool call with "stop".
        let (events, _) = events_of(&[
            r#"{"id":"c","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"t","arguments":"{}"}}]},"finish_reason":"stop"}]}"#,
        ]);
        let delta = events.iter().find(|(n, _)| n == "message_delta").unwrap();
        assert_eq!(delta.1["delta"]["stop_reason"], "tool_use");
        let message = response(
            &json!({ "choices": [{ "message": { "content": "", "tool_calls": [{ "id": "c1", "function": { "name": "t", "arguments": "{}" } }] }, "finish_reason": "stop" }] }),
            "m",
        );
        assert_eq!(message["stop_reason"], "tool_use");
    }

    #[test]
    fn parallel_calls_that_all_claim_index_0_stay_separate_calls() {
        // Some providers number every call 0 and tell them apart by id.
        let (events, s) = events_of(&[
            r#"{"id":"c","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_a","function":{"name":"ls","arguments":"{\"a\":1}"}}]}}]}"#,
            r#"{"id":"c","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_b","function":{"name":"cat","arguments":"{\"b\":2}"}}]}}]}"#,
            r#"{"id":"c","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ]);
        let starts: Vec<&Value> = events
            .iter()
            .filter(|(n, _)| n == "content_block_start")
            .map(|(_, d)| &d["content_block"])
            .collect();
        assert_eq!(starts.len(), 2, "{events:?}");
        assert_eq!(
            (starts[0]["name"].as_str(), starts[1]["name"].as_str()),
            (Some("ls"), Some("cat"))
        );
        let calls = s.pending();
        assert_eq!(calls[0].input, json!({ "a": 1 }));
        assert_eq!(calls[1].input, json!({ "b": 2 }));
    }

    #[test]
    fn a_failure_in_the_stream_is_an_error_event_not_a_clean_end() {
        // OpenRouter reports a failure after the first tokens as an `error` chunk, or as finish "error".
        for last in [
            r#"{"id":"c","error":{"code":502,"message":"upstream hung up"},"choices":[{"delta":{"content":""},"finish_reason":"error"}]}"#,
            r#"{"error":{"message":"upstream hung up"}}"#,
        ] {
            let (events, _) = events_of(&[
                r#"{"id":"c","choices":[{"delta":{"content":"partial"}}]}"#,
                last,
            ]);
            let names: Vec<&str> = events.iter().map(|(n, _)| n.as_str()).collect();
            assert_eq!(names.last(), Some(&"error"), "{names:?}");
            assert!(!names.contains(&"message_stop"), "{names:?}");
            assert_eq!(
                events.last().unwrap().1["error"]["message"],
                "upstream hung up"
            );
        }
    }

    #[test]
    fn a_stream_without_done_is_closed_by_finish() {
        let mut s = Stream::new("m", false);
        let mut out = s.feed(b"data: {\"id\":\"c\",\"choices\":[{\"delta\":{\"content\":\"x\"},\"finish_reason\":\"stop\"}]}\n\n");
        out.extend(s.finish());
        assert!(
            String::from_utf8(out)
                .unwrap()
                .ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n")
        );
    }

    #[test]
    fn a_held_tail_carries_the_safeguard_results() {
        let chunks = [
            r#"{"id":"c1","choices":[{"delta":{"content":"hi"}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"Bash","arguments":"{\"c\""}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":":\"ls\"}"}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
            r#"{"id":"c1","choices":[],"usage":{"prompt_tokens":9,"completion_tokens":3}}"#,
        ];
        let mut s = Stream::new("m", true);
        let mut out = vec![];
        for c in chunks {
            out.extend(s.feed(format!("data: {c}\n\n").as_bytes()));
        }
        out.extend(s.feed(b"data: [DONE]\n\n"));
        let pending = s.pending();
        assert_eq!(
            pending,
            vec![PendingCall {
                id: "call_1".into(),
                name: "Bash".into(),
                input: json!({ "c": "ls" })
            }]
        );
        assert!(
            !String::from_utf8(out.clone())
                .unwrap()
                .contains("message_delta"),
            "the tail waits for the verdicts"
        );
        out.extend(s.finish_with(
            &json!([{ "type": "dangerous_tool_use", "status": { "type": "available",
            "tool_uses": { "call_1": { "type": "evaluated", "outcome": "not_flagged" } } } }]),
        ));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(r#""safeguard_results":[{"type":"dangerous_tool_use""#));
        assert!(text.contains(r#""stop_reason":"tool_use""#));
        assert!(text.ends_with("event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"));
        assert!(
            s.finish_with(&json!([])).is_empty(),
            "a second finish adds nothing"
        );
    }

    #[test]
    fn a_held_tail_with_no_tool_calls_still_closes() {
        let mut s = Stream::new("m", true);
        let mut out = s.feed(b"data: {\"id\":\"c\",\"choices\":[{\"delta\":{\"content\":\"x\"},\"finish_reason\":\"stop\"}]}\n\n");
        assert!(s.pending().is_empty());
        out.extend(s.finish_with(&json!([{ "type": "dangerous_tool_use", "status": { "type": "available", "tool_uses": {} } }])));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("message_delta") && text.contains("message_stop"));
    }

    #[test]
    fn arguments_that_are_not_json_are_not_judged_as_empty_ones() {
        let mut s = Stream::new("m", false);
        s.feed(br#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c","function":{"name":"Bash","arguments":"{\"command\":"}}]}}]}

"#);
        assert_eq!(s.pending()[0].input, Value::Null);
    }

    #[test]
    fn arguments_sent_as_an_object_are_carried() {
        let call = json!({ "id": "c", "function": { "name": "ls", "arguments": { "path": "a" } } });
        let reply = response(
            &json!({ "choices": [{ "message": { "tool_calls": [call] }, "finish_reason": "tool_calls" }] }),
            "m",
        );
        assert_eq!(reply["content"][0]["input"], json!({ "path": "a" }));
        let mut s = Stream::new("m", false);
        let delta = json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c", "function": call["function"] }] } }] });
        s.feed(format!("data: {delta}\n\n").as_bytes());
        assert_eq!(s.pending()[0].input, json!({ "path": "a" }));
    }

    #[test]
    fn streamed_arguments_that_are_not_text_are_carried() {
        let sent = |deltas: &[Value]| {
            let mut s = Stream::new("m", false);
            for arguments in deltas {
                let delta = json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c", "function": { "name": "ls", "arguments": arguments } }] } }] });
                s.feed(format!("data: {delta}\n\n").as_bytes());
            }
            s.pending()[0].input.clone()
        };
        assert_eq!(
            sent(&[json!({}), json!("{\"a\":"), json!("1}")]),
            json!({ "a": 1 })
        );
        assert_eq!(sent(&[json!([1, 2])]), json!([1, 2]));
    }

    #[test]
    fn arguments_that_are_not_json_stay_the_text_they_are_in_a_reply_that_is_not_streamed() {
        let cut = r#"{"path": "build"#;
        let reply = response(
            &json!({ "choices": [{ "message": { "tool_calls": [{ "id": "c", "function": { "name": "cleanup", "arguments": cut } }] }, "finish_reason": "tool_calls" }] }),
            "m",
        );
        assert_eq!(reply["content"][0]["input"], cut);
        // As `Stream::pending` reads the same call: never approved.
        assert_eq!(tool_uses_of(&reply)[0].input, Value::Null);
    }

    #[test]
    fn tool_uses_of_reads_a_non_streaming_message() {
        let msg = json!({ "content": [
            { "type": "text", "text": "hm" },
            { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "ls" } },
            { "type": "tool_use", "id": "t2", "name": "Read", "input": {} }
        ] });
        let calls = tool_uses_of(&msg);
        assert_eq!(calls.len(), 2);
        assert_eq!(
            (calls[0].id.as_str(), calls[1].name.as_str()),
            ("t1", "Read")
        );
    }

    #[test]
    fn a_tool_that_takes_nothing_gets_an_empty_object_when_the_model_writes_null() {
        let mut s = Stream::new("m", false);
        let mut out = vec![];
        for chunk in [
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"get_time","arguments":""}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"null"}}]}}]}"#,
            r#"{"id":"c1","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ] {
            out.extend(s.feed(format!("data: {chunk}\n\n").as_bytes()));
        }
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains(r#""partial_json":"{}""#) && !text.contains("null\""),
            "{text}"
        );
        assert_eq!(s.pending()[0].input, json!({}));
        let reply = response(
            &json!({ "choices": [{ "message": { "tool_calls": [{ "id": "c", "function": { "name": "t", "arguments": "null" } }] }, "finish_reason": "tool_calls" }] }),
            "m",
        );
        assert_eq!(reply["content"][0]["input"], json!({}));
    }
}
