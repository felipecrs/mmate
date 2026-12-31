//! Anthropic Messages <-> Gemini [`generateContent`](https://ai.google.dev/api/generate-content) (ADR 0043).
//! The request is rebuilt; the reply stream is turned into chat-completions chunks and finished by the chat
//! translator, as the Responses one is.
//!
//! Gemini 3 and later refuse a tool turn whose function call lacks the
//! [thought signature](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures)
//! it came with. It travels in the `signature` of a thinking block, which clients send back.

use serde_json::{Map, Value, json};
use std::collections::HashMap;

use super::chat;

/// Marks a thinking block's signature as a Gemini thought signature.
pub(super) const SIGNED: &str = "gm:";

/// The value Google documents for a function call that no Gemini model signed (history from another model).
const UNSIGNED: &str = "skip_thought_signature_validator";

/// Whether a provider's 400 says it cannot read a thought signature: another model or account gave it ("Corrupted
/// thought signature" from Antigravity, "Invalid thought signature" from Vertex).
pub fn unreadable_signature(error: &str) -> bool {
    error.to_ascii_lowercase().contains("thought signature")
}

/// Takes every thought signature out of a request, the function calls getting [`UNSIGNED`] instead. False when there
/// was none to take out.
pub fn unsign(request: &mut Value) -> bool {
    let mut any = false;
    let Some(contents) = request.get_mut("contents").and_then(Value::as_array_mut) else {
        return any;
    };
    for parts in contents
        .iter_mut()
        .filter_map(|t| t["parts"].as_array_mut())
    {
        for part in parts.iter_mut().filter_map(Value::as_object_mut) {
            if part.get("thoughtSignature").is_none_or(|s| s == UNSIGNED) {
                continue;
            }
            any = true;
            if part.contains_key("functionCall") {
                part.insert("thoughtSignature".into(), UNSIGNED.into());
            } else {
                part.remove("thoughtSignature");
            }
        }
        // The empty part that only carried a signature.
        parts.retain(|p| *p != json!({ "text": "" }));
    }
    contents.retain(|t| t["parts"].as_array().is_none_or(|p| !p.is_empty()));
    any
}

/// The `generateContent` request for an Anthropic one. The model is in the URL, and the effort is the caller's to set
/// (`generationConfig.thinkingConfig.thinkingLevel`).
pub fn request(body: &Value) -> Value {
    translate(body).0
}

/// What [`request`] cannot carry and leaves out, or stands in for.
pub(super) fn lost(body: &Value) -> Vec<&'static str> {
    translate(body).1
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

/// An image, or a document's file, as a part. An image's URL is only passed on when its name says what it is: the API
/// wants the type.
fn media(block: &Value, lost: &mut Vec<&'static str>) -> Option<Value> {
    let src = &block["source"];
    match src["type"].as_str()? {
        "base64" => {
            Some(json!({ "inlineData": { "mimeType": src["media_type"], "data": src["data"] } }))
        }
        "url" => {
            let url = src["url"].as_str()?;
            let path = url.split(['?', '#']).next().unwrap_or(url);
            let kind = if block["type"] == "document" {
                // The only file a Messages document has by URL.
                "application/pdf"
            } else {
                match path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
                    "png" => "image/png",
                    "jpg" | "jpeg" => "image/jpeg",
                    "webp" => "image/webp",
                    _ => {
                        note(lost, "URL images");
                        return None;
                    }
                }
            };
            Some(json!({ "fileData": { "mimeType": kind, "fileUri": url } }))
        }
        // A `file` source is named by `gaps` for every API.
        _ => None,
    }
}

fn note(lost: &mut Vec<&'static str>, what: &'static str) {
    if !lost.contains(&what) {
        lost.push(what);
    }
}

/// The parts of one turn being built. Gemini's turns are `user` and `model`, and neighbours of one role are one turn.
#[derive(Default)]
struct Turns {
    done: Vec<Value>,
    role: &'static str,
    parts: Vec<Value>,
    /// The signature of the next part.
    signature: Option<String>,
    /// Unsigned thinking, and a signature of Gemini's: with both, the thinking is Gemini's own summary.
    summary: bool,
    signed: bool,
    lost: Vec<&'static str>,
}

impl Turns {
    /// A signature no part came after goes on an empty one, as the API's own streams end.
    fn settle(&mut self) {
        if let Some(s) = self.signature.take() {
            self.parts
                .push(json!({ "text": "", "thoughtSignature": s }));
        }
    }

    fn turn(&mut self, role: &'static str) {
        if self.role == role {
            return;
        }
        self.close();
        self.role = role;
    }

    fn close(&mut self) {
        self.settle();
        if !self.parts.is_empty() {
            self.done
                .push(json!({ "role": self.role, "parts": std::mem::take(&mut self.parts) }));
        }
        if std::mem::take(&mut self.summary) && !self.signed {
            note(&mut self.lost, "thinking history");
        }
        self.signed = false;
    }

    fn push(&mut self, mut part: Value) {
        if let Some(s) = self.signature.take() {
            part["thoughtSignature"] = json!(s);
        }
        self.parts.push(part);
    }
}

fn translate(body: &Value) -> (Value, Vec<&'static str>) {
    let messages: Vec<&Value> = body["messages"].as_array().into_iter().flatten().collect();
    let blocks = |m: &Value| match &m["content"] {
        Value::String(s) => vec![json!({ "type": "text", "text": s })],
        content => content.as_array().cloned().unwrap_or_default(),
    };
    // A result names its call by id only, and Gemini wants the tool's name too.
    let names: HashMap<String, String> = messages
        .iter()
        .flat_map(|m| m["content"].as_array().into_iter().flatten())
        .filter(|b| b["type"] == "tool_use")
        .filter_map(|b| Some((b["id"].as_str()?.into(), b["name"].as_str()?.into())))
        .collect();
    // Google checks signatures from the last message that is not a tool's result, and not before it.
    let current = messages
        .iter()
        .rposition(|m| m["role"] == "user" && blocks(m).iter().all(|b| b["type"] != "tool_result"))
        .unwrap_or(0);
    let mut turns = Turns::default();
    for (i, m) in messages.into_iter().enumerate() {
        // A system message in the conversation goes in its place, as the user's.
        turns.turn(if m["role"] == "assistant" {
            "model"
        } else {
            "user"
        });
        let model = turns.role == "model";
        for b in blocks(m) {
            match b["type"].as_str().unwrap_or("") {
                "text" => {
                    if let Some(t) = b["text"].as_str().filter(|t| !t.is_empty()) {
                        turns.push(json!({ "text": t }));
                    }
                }
                "image" | "document" => {
                    if let Some(part) = media(&b, &mut turns.lost) {
                        turns.push(part);
                    }
                }
                // The signature holds the thinking: its summary is not sent back.
                "thinking" if model => {
                    match b["signature"].as_str().and_then(|s| s.strip_prefix(SIGNED)) {
                        Some(s) => {
                            turns.settle();
                            turns.signature = Some(s.into());
                            turns.signed = true;
                        }
                        None if b["thinking"].as_str().is_none_or(str::is_empty) => {}
                        None if b["signature"].as_str().is_none_or(str::is_empty) => {
                            turns.summary = true
                        }
                        // Another provider signed it.
                        None => note(&mut turns.lost, "thinking history"),
                    }
                }
                "tool_use" => {
                    // Only the first call of a step is signed.
                    let first = !turns.parts.iter().any(|p| p["functionCall"].is_object());
                    if first && turns.signature.is_none() && i >= current {
                        turns.signature = Some(UNSIGNED.into());
                        note(&mut turns.lost, "thought signatures");
                    }
                    turns.push(json!({ "functionCall": { "id": b["id"], "name": b["name"], "args": b["input"] } }));
                }
                "tool_result" => {
                    let id = b["tool_use_id"].as_str().unwrap_or_default();
                    let key = if b["is_error"] == true {
                        "error"
                    } else {
                        "output"
                    };
                    let mut response = json!({ "id": id, "name": names.get(id).map_or("tool", String::as_str),
                        "response": { key: text_of(&b["content"]) } });
                    let mut parts = vec![];
                    for p in b["content"].as_array().into_iter().flatten() {
                        if super::is_media(p) {
                            parts.extend(media(p, &mut turns.lost));
                        }
                    }
                    if !parts.is_empty() {
                        response["parts"] = json!(parts);
                    }
                    turns.push(json!({ "functionResponse": response }));
                }
                _ => {}
            }
        }
    }
    turns.close();
    let mut lost = std::mem::take(&mut turns.lost);

    let mut out = Map::new();
    out.insert("contents".into(), Value::Array(turns.done));
    let system = text_of(&body["system"]);
    if !system.is_empty() {
        out.insert(
            "systemInstruction".into(),
            json!({ "parts": [{ "text": system }] }),
        );
    }
    let mut config = Map::new();
    for (from, to) in [
        ("max_tokens", "maxOutputTokens"),
        ("temperature", "temperature"),
        ("top_p", "topP"),
        ("top_k", "topK"),
        ("stop_sequences", "stopSequences"),
    ] {
        if !body[from].is_null() {
            config.insert(to.into(), body[from].clone());
        }
    }
    let format = &body["output_config"]["format"];
    if format["type"] == "json_schema" {
        config.insert(
            "responseFormat".into(),
            json!({ "text": { "mimeType": "APPLICATION_JSON", "schema": format["schema"] } }),
        );
    }
    // The thoughts are summarised for a client that asked the model to think.
    let thinking = body["thinking"]["type"].as_str();
    let asked = matches!(thinking, Some("enabled" | "adaptive"))
        || body["output_config"]["effort"]
            .as_str()
            .is_some_and(|e| e != "off");
    if asked && thinking != Some("disabled") && body["thinking"]["display"] != "omitted" {
        config.insert("thinkingConfig".into(), json!({ "includeThoughts": true }));
    }
    if !config.is_empty() {
        out.insert("generationConfig".into(), Value::Object(config));
    }
    let tools: Vec<Value> = super::client_tools(body)
        .map(|t| {
            let schema = match &t["input_schema"] {
                Value::Null => json!({ "type": "object", "properties": {} }),
                s => s.clone(),
            };
            let mut f = json!({ "name": t["name"], "parametersJsonSchema": schema });
            if let Some(d) = t["description"].as_str() {
                f["description"] = json!(d);
            }
            f
        })
        .collect();
    if !tools.is_empty() {
        out.insert("tools".into(), json!([{ "functionDeclarations": tools }]));
        let choice = &body["tool_choice"];
        let mode = match choice["type"].as_str() {
            Some("any" | "tool") => Some("ANY"),
            Some("none") => Some("NONE"),
            _ => None,
        };
        if let Some(mode) = mode {
            let mut calling = json!({ "mode": mode });
            if choice["type"] == "tool" {
                calling["allowedFunctionNames"] = json!([choice["name"]]);
            }
            out.insert(
                "toolConfig".into(),
                json!({ "functionCallingConfig": calling }),
            );
        }
        // Gemini has no way to ask for one call at a time.
        if choice["disable_parallel_tool_use"] == true {
            note(&mut lost, "disable_parallel_tool_use");
        }
    }
    (Value::Object(out), lost)
}

/// Gemini's counts as a chat reply's: the prompt holds the cached tokens, and thinking is billed as output.
fn usage(u: &Value) -> Value {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    json!({ "prompt_tokens": n("promptTokenCount"), "completion_tokens": n("candidatesTokenCount") + n("thoughtsTokenCount"),
        "prompt_tokens_details": { "cached_tokens": n("cachedContentTokenCount") } })
}

fn failed(kind: &str, message: String) -> Value {
    json!({ "type": "error", "error": { "type": kind, "message": message } })
}

/// The chat `finish_reason` of a candidate's `finishReason`, or the error that ends the turn.
fn finish(candidate: &Value) -> Result<Option<&'static str>, Value> {
    let reason = candidate["finishReason"].as_str().unwrap_or("");
    let said = || match candidate["finishMessage"].as_str() {
        Some(m) => format!("Gemini stopped with {reason}: {m}"),
        None => format!("Gemini stopped with {reason}"),
    };
    Ok(Some(match reason {
        "" | "FINISH_REASON_UNSPECIFIED" => return Ok(None),
        "STOP" => "stop",
        "MAX_TOKENS" | "CONTINUATION" => "length",
        "SAFETY"
        | "RECITATION"
        | "LANGUAGE"
        | "BLOCKLIST"
        | "PROHIBITED_CONTENT"
        | "SPII"
        | "IMAGE_SAFETY"
        | "IMAGE_PROHIBITED_CONTENT"
        | "IMAGE_RECITATION"
        | "IMAGE_OTHER"
        | "NO_IMAGE" => "content_filter",
        // The model's own slip: the harness retries an overloaded reply by itself.
        "MALFORMED_FUNCTION_CALL"
        | "MALFORMED_RESPONSE"
        | "UNEXPECTED_TOOL_CALL"
        | "TOO_MANY_TOOL_CALLS" => return Err(failed("overloaded_error", said())),
        _ => return Err(failed("api_error", said())),
    }))
}

/// The call's id, or one made of the reply's: a harness matches results by it.
fn call_id(call: &Value, reply: &str, n: usize) -> String {
    call["id"]
        .as_str()
        .map_or_else(|| format!("toolu_gm_{reply}_{n}"), str::to_string)
}

fn args(call: &Value) -> Value {
    match &call["args"] {
        Value::Null => json!({}),
        a => a.clone(),
    }
}

/// The Anthropic message for a whole reply, and the chat `finish_reason` it stopped with.
pub fn response(reply: &Value, model: &str) -> Result<(Value, &'static str), Value> {
    if let Some(e) = chat::failure(reply) {
        return Err(e);
    }
    let candidate = &reply["candidates"][0];
    let id = reply["responseId"].as_str().unwrap_or("0");
    let mut content: Vec<Value> = vec![];
    let mut calls = 0;
    let unsigned = |b: &Value| b["type"] == "thinking" && b["signature"] == "";
    for part in candidate["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if let Some(s) = part["thoughtSignature"].as_str() {
            let signature = format!("{SIGNED}{s}");
            match content.last_mut().filter(|b| unsigned(b)) {
                Some(block) => block["signature"] = json!(signature),
                None => content
                    .push(json!({ "type": "thinking", "thinking": "", "signature": signature })),
            }
        }
        let call = &part["functionCall"];
        if call.is_object() {
            content.push(json!({ "type": "tool_use", "id": call_id(call, id, calls), "name": call["name"], "input": args(call) }));
            calls += 1;
            continue;
        }
        let Some(text) = part["text"].as_str().filter(|t| !t.is_empty()) else {
            continue;
        };
        let kind = if part["thought"] == true {
            "thinking"
        } else {
            "text"
        };
        match content.last_mut().filter(|b| b["type"] == kind) {
            Some(block) => {
                if let Value::String(s) = &mut block[kind] {
                    s.push_str(text);
                }
            }
            None if kind == "thinking" => {
                content.push(json!({ "type": kind, "thinking": text, "signature": "" }))
            }
            None => content.push(json!({ "type": kind, "text": text })),
        }
    }
    let finish = match finish(candidate)? {
        // A blocked prompt has no candidate at all.
        None if reply["promptFeedback"]["blockReason"].is_string() => "content_filter",
        None => return Err(failed("api_error", "Gemini sent no finished reply".into())),
        Some(f) => f,
    };
    let stop = match finish {
        "length" => "max_tokens",
        "content_filter" => "refusal",
        _ if calls > 0 => "tool_use",
        _ => "end_turn",
    };
    let u = usage(&reply["usageMetadata"]);
    let cached = u["prompt_tokens_details"]["cached_tokens"]
        .as_u64()
        .unwrap_or(0);
    let message = json!({ "id": format!("msg_{id}"), "type": "message", "role": "assistant",
        "model": model, "content": content, "stop_reason": stop, "stop_sequence": null,
        "usage": { "input_tokens": u["prompt_tokens"].as_u64().unwrap_or(0).saturating_sub(cached), "cache_read_input_tokens": cached,
            "cache_creation_input_tokens": 0, "output_tokens": u["completion_tokens"].as_u64().unwrap_or(0) } });
    let finish = if stop == "tool_use" {
        "tool_calls"
    } else {
        finish
    };
    Ok((message, finish))
}

/// Gemini SSE (`streamGenerateContent?alt=sse`) in, Anthropic SSE out.
pub struct Stream {
    chat: chat::Stream,
    buffer: Vec<u8>,
    calls: usize,
    id: Option<String>,
    failed: bool,
    /// The signature of an empty part: it waits for the finish, by which a call written as text is made.
    trailing: Option<String>,
}

impl Stream {
    pub fn new(model: &str, hold_tail: bool) -> Stream {
        Stream {
            chat: chat::Stream::new(model, hold_tail),
            buffer: vec![],
            calls: 0,
            id: None,
            failed: false,
            trailing: None,
        }
    }

    /// [`chat::Stream::offering`].
    pub fn offering(mut self, tools: Vec<Value>) -> Stream {
        self.chat = self.chat.offering(tools);
        self
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.buffer.extend_from_slice(bytes);
        let mut out = vec![];
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            if let Some(data) = line.trim_end().strip_prefix("data:")
                && let Ok(v) = serde_json::from_str::<Value>(data.trim())
            {
                self.event(&v, &mut out);
            }
        }
        out
    }

    /// Hands the chat translator one chunk.
    fn chunk(&mut self, out: &mut Vec<u8>, delta: Value, finish: Option<&str>, usage: &Value) {
        let id = self.id.as_deref().unwrap_or("0");
        let mut c = json!({ "id": id, "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] });
        if !usage.is_null() {
            c["usage"] = usage.clone();
        }
        out.extend(self.chat.feed(format!("data: {c}\n").as_bytes()));
    }

    fn sign(&mut self, out: &mut Vec<u8>) {
        if let Some(s) = self.trailing.take() {
            self.chunk(out, json!({ "reasoning_signature": s }), None, &Value::Null);
        }
    }

    fn fail(&mut self, out: &mut Vec<u8>, error: Value) {
        self.failed = true;
        out.extend(format!("event: error\ndata: {error}\n\n").as_bytes());
    }

    fn event(&mut self, v: &Value, out: &mut Vec<u8>) {
        if self.failed {
            return;
        }
        if let Some(e) = chat::failure(v) {
            return self.fail(out, e);
        }
        if self.id.is_none() {
            self.id = v["responseId"].as_str().map(str::to_string);
        }
        let candidate = &v["candidates"][0];
        for part in candidate["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let call = &part["functionCall"];
            // Another part follows it, so it did not end the reply.
            self.sign(out);
            if let Some(s) = part["thoughtSignature"].as_str() {
                self.trailing = Some(format!("{SIGNED}{s}"));
                if call.is_object() || part["text"].as_str().is_some_and(|t| !t.is_empty()) {
                    self.sign(out);
                }
            }
            let delta = if call.is_object() {
                let n = self.calls;
                self.calls += 1;
                let id = call_id(call, self.id.as_deref().unwrap_or("0"), n);
                json!({ "tool_calls": [{ "index": n, "id": id, "function": { "name": call["name"], "arguments": args(call).to_string() } }] })
            } else if let Some(text) = part["text"].as_str().filter(|t| !t.is_empty()) {
                let key = if part["thought"] == true {
                    "reasoning_content"
                } else {
                    "content"
                };
                json!({ key: text })
            } else {
                continue;
            };
            self.chunk(out, delta, None, &Value::Null);
        }
        // Each event counts the whole reply so far.
        let u = match &v["usageMetadata"] {
            Value::Null => Value::Null,
            u => usage(u),
        };
        match finish(candidate) {
            Err(e) => self.fail(out, e),
            Ok(f) => {
                let blocked = v["promptFeedback"]["blockReason"].is_string();
                let f = f.or(blocked.then_some("content_filter"));
                if f.is_some() || !u.is_null() {
                    self.chunk(out, json!({}), f, &u);
                }
                if f.is_some() {
                    self.sign(out);
                }
            }
        }
    }

    pub fn pending(&self) -> Vec<chat::PendingCall> {
        self.chat.pending()
    }

    pub fn finish(&mut self) -> Vec<u8> {
        if self.failed {
            vec![]
        } else {
            self.chat.finish()
        }
    }

    pub fn finish_with(&mut self, safeguards: &Value) -> Vec<u8> {
        if self.failed {
            vec![]
        } else {
            self.chat.finish_with(safeguards)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threads::message_of;

    #[test]
    fn a_conversation_becomes_turns_with_their_signatures() {
        let body = json!({ "system": [{ "type": "text", "text": "be brief" }], "max_tokens": 100, "top_k": 5,
            "tools": [{ "name": "ls", "description": "d", "input_schema": { "type": "object" } }],
            "tool_choice": { "type": "tool", "name": "ls" },
            "output_config": { "effort": "high" },
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": [
                    { "type": "thinking", "thinking": "summary", "signature": "gm:SIG" },
                    { "type": "tool_use", "id": "c1", "name": "ls", "input": { "p": "." } },
                    { "type": "tool_use", "id": "c2", "name": "ls", "input": {} } ] },
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "c1", "content": [
                        { "type": "text", "text": "a.txt" },
                        { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA" } } ] },
                    { "type": "tool_result", "tool_use_id": "c2", "content": "no", "is_error": true },
                    { "type": "text", "text": "next" } ] } ] });
        let (r, lost) = translate(&body);
        assert!(lost.is_empty(), "{lost:?}");
        assert_eq!(r["systemInstruction"]["parts"][0]["text"], "be brief");
        assert_eq!(r["generationConfig"]["maxOutputTokens"], 100);
        assert_eq!(r["generationConfig"]["topK"], 5);
        assert_eq!(
            r["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );
        assert_eq!(
            r["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["type"],
            "object"
        );
        assert_eq!(
            r["toolConfig"]["functionCallingConfig"],
            json!({ "mode": "ANY", "allowedFunctionNames": ["ls"] })
        );
        let model = &r["contents"][1];
        assert_eq!(model["role"], "model");
        assert_eq!(model["parts"][0]["thoughtSignature"], "SIG");
        assert_eq!(model["parts"][0]["functionCall"]["args"]["p"], ".");
        assert!(model["parts"][1]["thoughtSignature"].is_null());
        let results = &r["contents"][2]["parts"];
        assert_eq!(results[0]["functionResponse"]["name"], "ls");
        assert_eq!(
            results[0]["functionResponse"]["response"]["output"],
            "a.txt"
        );
        assert_eq!(
            results[0]["functionResponse"]["parts"][0]["inlineData"]["data"],
            "AA"
        );
        assert_eq!(results[1]["functionResponse"]["response"]["error"], "no");
        assert_eq!(results[2]["text"], "next");
    }

    #[test]
    fn another_models_history_is_sent_with_the_skip_value_and_named() {
        let body = json!({ "tools": [{ "name": "a", "input_schema": {} }], "tool_choice": { "type": "auto", "disable_parallel_tool_use": true },
            "messages": [{ "role": "assistant", "content": [
                { "type": "thinking", "thinking": "hm", "signature": "rs:x:y" },
                { "type": "tool_use", "id": "c1", "name": "a", "input": {} },
                { "type": "image", "source": { "type": "url", "url": "https://h/x" } } ] }] });
        let (r, lost) = translate(&body);
        assert_eq!(r["contents"][0]["parts"][0]["thoughtSignature"], UNSIGNED);
        assert!(r.get("toolConfig").is_none());
        assert_eq!(
            lost,
            [
                "thinking history",
                "thought signatures",
                "URL images",
                "disable_parallel_tool_use"
            ]
        );
        // Before the current turn nothing is checked, so nothing is stood in for.
        let body = json!({ "messages": [
            { "role": "assistant", "content": [{ "type": "tool_use", "id": "c1", "name": "a", "input": {} }] },
            { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "c1", "content": "x" }] },
            { "role": "user", "content": "next" }] });
        let (r, lost) = translate(&body);
        assert!(r["contents"][0]["parts"][0]["thoughtSignature"].is_null());
        assert!(lost.is_empty(), "{lost:?}");
    }

    #[test]
    fn a_signature_after_the_text_goes_back_on_an_empty_part() {
        let body = json!({ "messages": [
            { "role": "assistant", "content": [{ "type": "text", "text": "ok" }] },
            { "role": "assistant", "content": [{ "type": "thinking", "thinking": "", "signature": "gm:S" }] },
            { "role": "user", "content": "go on" }] });
        let r = request(&body);
        assert_eq!(
            r["contents"][0]["parts"],
            json!([{ "text": "ok" }, { "text": "", "thoughtSignature": "S" }])
        );
        assert_eq!(r["contents"][1]["role"], "user");
    }

    #[test]
    fn a_summary_of_geminis_own_is_not_named_as_lost() {
        let turn = |signature: &str| {
            json!({ "messages": [{ "role": "assistant", "content": [
                { "type": "thinking", "thinking": "summary", "signature": "" }, { "type": "text", "text": "ok" },
                { "type": "thinking", "thinking": "", "signature": signature }] }] })
        };
        assert!(translate(&turn("gm:S")).1.is_empty());
        assert_eq!(translate(&turn("")).1, ["thinking history"]);
    }

    #[test]
    fn a_reply_becomes_a_message() {
        let reply = json!({ "responseId": "r1", "candidates": [{ "finishReason": "STOP", "content": { "parts": [
                { "thought": true, "text": "hm " }, { "thought": true, "text": "yes" },
                { "functionCall": { "name": "ls" }, "thoughtSignature": "S" } ] } }],
            "usageMetadata": { "promptTokenCount": 100, "cachedContentTokenCount": 60, "candidatesTokenCount": 7, "thoughtsTokenCount": 3 } });
        let (m, finish) = response(&reply, "g").unwrap();
        assert_eq!(finish, "tool_calls");
        assert_eq!(
            m["content"][0],
            json!({ "type": "thinking", "thinking": "hm yes", "signature": "gm:S" })
        );
        assert_eq!(
            m["content"][1],
            json!({ "type": "tool_use", "id": "toolu_gm_r1_0", "name": "ls", "input": {} })
        );
        assert_eq!(m["stop_reason"], "tool_use");
        assert_eq!(m["usage"]["input_tokens"], 40);
        assert_eq!(m["usage"]["cache_read_input_tokens"], 60);
        assert_eq!(m["usage"]["output_tokens"], 10);
        let blocked = json!({ "promptFeedback": { "blockReason": "SAFETY" } });
        assert_eq!(response(&blocked, "g").unwrap().0["stop_reason"], "refusal");
        let slip = json!({ "candidates": [{ "finishReason": "MALFORMED_FUNCTION_CALL" }] });
        assert_eq!(
            response(&slip, "g").unwrap_err()["error"]["type"],
            "overloaded_error"
        );
    }

    fn sse(events: &[Value]) -> Vec<u8> {
        events
            .iter()
            .map(|e| format!("data: {e}\r\n\r\n"))
            .collect::<String>()
            .into_bytes()
    }

    fn streamed(events: &[Value]) -> String {
        let mut s = Stream::new("g", false);
        let mut out = s.feed(&sse(events));
        out.extend(s.finish());
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn a_stream_becomes_anthropic_events() {
        let part = |p: Value| json!({ "responseId": "r1", "candidates": [{ "content": { "parts": [p] } }] });
        let text = streamed(&[
            part(json!({ "thought": true, "text": "think" })),
            part(
                json!({ "functionCall": { "id": "c1", "name": "ls", "args": { "a": 1 } }, "thoughtSignature": "S1" }),
            ),
            part(json!({ "functionCall": { "id": "c2", "name": "ls", "args": {} } })),
            json!({ "candidates": [{ "finishReason": "STOP" }], "usageMetadata": { "promptTokenCount": 9, "candidatesTokenCount": 3, "thoughtsTokenCount": 2 } }),
        ]);
        let reply = message_of(&text).unwrap();
        assert_eq!(reply.stop_reason.as_deref(), Some("tool_use"), "{text}");
        assert_eq!(reply.content[0]["signature"], "gm:S1", "{text}");
        assert_eq!(reply.content[0]["thinking"], "think");
        assert_eq!(reply.content[1]["id"], "c1");
        assert_eq!(reply.content[1]["input"], json!({ "a": 1 }));
        assert_eq!(reply.content[2]["id"], "c2");
        assert!(text.contains("\"output_tokens\":5"), "{text}");
    }

    #[test]
    fn a_trailing_signature_leaves_a_written_call_a_call() {
        let tools = vec![json!({ "name": "ls", "input_schema": { "type": "object" } })];
        let part = |p: Value| json!({ "candidates": [{ "content": { "parts": [p] } }] });
        let written = "<invoke name=\"ls\"></invoke>";
        let mut last = part(json!({ "text": "", "thoughtSignature": "S" }));
        last["candidates"][0]["finishReason"] = json!("STOP");
        let mut s = Stream::new("g", false).offering(tools.clone());
        let mut out = s.feed(&sse(&[part(json!({ "text": written })), last]));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        let streamed = message_of(&text).unwrap();
        let whole = json!({ "candidates": [{ "finishReason": "STOP", "content": { "parts": [
            { "text": written }, { "text": "", "thoughtSignature": "S" } ] } }] });
        let mut whole = response(&whole, "g").unwrap().0;
        crate::translate::textcall::recover(&mut whole, &tools, Some("stop"));
        for content in [&json!(streamed.content), &whole["content"]] {
            assert_eq!(content[0]["type"], "tool_use", "{content}");
            assert_eq!(content[1]["signature"], "gm:S", "{content}");
        }
        // One that cannot be made is not shown.
        let written = "<invoke name=\"ls\"><parameter name=\"nope\">1</parameter></invoke>";
        let mut last = part(json!({ "text": "", "thoughtSignature": "S" }));
        last["candidates"][0]["finishReason"] = json!("STOP");
        let tools = vec![
            json!({ "name": "ls", "input_schema": { "type": "object", "properties": { "path": {} } } }),
        ];
        let mut s = Stream::new("g", false).offering(tools);
        let mut out = s.feed(&sse(&[part(json!({ "text": written })), last]));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("event: error") && !text.contains("parameter"),
            "{text}"
        );
    }

    #[test]
    fn two_signatures_stay_two_blocks() {
        let part = |p: Value| json!({ "candidates": [{ "content": { "parts": [p] } }] });
        let text = streamed(&[
            part(json!({ "thought": true, "text": "t", "thoughtSignature": "A" })),
            part(
                json!({ "functionCall": { "id": "c1", "name": "ls", "args": {} }, "thoughtSignature": "B" }),
            ),
            json!({ "candidates": [{ "finishReason": "STOP" }] }),
        ]);
        let reply = message_of(&text).unwrap();
        let signed: Vec<&str> = reply
            .content
            .iter()
            .filter_map(|b| b["signature"].as_str().filter(|s| !s.is_empty()))
            .collect();
        assert_eq!(signed, ["gm:A", "gm:B"], "{text}");
    }

    #[test]
    fn a_stream_that_fails_or_is_cut_off_ends_in_an_error() {
        let said = json!({ "candidates": [{ "content": { "parts": [{ "text": "par" }] } }] });
        for last in [
            json!({ "error": { "code": 503, "message": "overloaded", "status": "UNAVAILABLE" } }),
            json!({ "candidates": [{ "finishReason": "MISSING_THOUGHT_SIGNATURE" }] }),
        ] {
            let text = streamed(&[said.clone(), last]);
            assert!(
                text.contains("event: error") && !text.contains("message_stop"),
                "{text}"
            );
        }
        let text = streamed(&[said]);
        assert!(
            text.contains("event: error") && !text.contains("message_stop"),
            "{text}"
        );
    }
}
