//! Gemini [`generateContent`](https://ai.google.dev/api/generate-content) as a client (`agy`) speaks it ->
//! Anthropic Messages, and the Anthropic reply back as `generateContent` responses. The other way round from
//! [`gemini`](super::gemini), which is for Gemini providers. Anthropic is the pivot, as for Codex (ADR 0051).

use super::codex::{push, push_result};
use super::completions::JSON_MODE;
use super::{Gaps, drop_once};
use crate::config::Api;
use base64::Engine;
use serde_json::{Value, json};
use std::collections::HashMap;

const BASE64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// Thinking blocks go back in a part's `thoughtSignature`: one JSON record per block, base64. `agy` joins the
/// signatures of the parts it merges, byte after byte, so one signature can hold several records.
fn pack(blocks: &[Value]) -> String {
    let records: String = blocks
        .iter()
        .map(|b| match b["type"] == "redacted_thinking" {
            true => json!({ "r": b["data"] }).to_string(),
            false => json!({ "t": b["thinking"].as_str().unwrap_or(""),
                "s": b["signature"].as_str().unwrap_or("") })
            .to_string(),
        })
        .collect();
    BASE64.encode(records)
}

/// What Gemini takes in place of a signature, for a call that no model signed: `agy` has these.
const NO_SIGNATURE: [&[u8]; 2] = [
    b"skip_thought_signature_validator",
    b"context_engineering_is_the_way_to_go",
];

/// The blocks that [`pack`] put in a signature; `None` for one that this router did not write.
fn unpack(signature: &str) -> Option<Vec<Value>> {
    let raw = BASE64.decode(signature).ok()?;
    if NO_SIGNATURE.contains(&raw.as_slice()) {
        return Some(vec![]);
    }
    serde_json::Deserializer::from_slice(&raw)
        .into_iter::<Value>()
        .map(|record| {
            let v = record.ok()?;
            if v["r"].is_string() {
                return Some(json!({ "type": "redacted_thinking", "data": v["r"] }));
            }
            let (text, signature) = (v["t"].as_str()?, v["s"].as_str()?);
            Some(json!({ "type": "thinking", "thinking": text, "signature": signature }))
        })
        .collect()
}

fn refuse(out: &mut Gaps, why: impl Into<String>) {
    out.refused.get_or_insert_with(|| why.into());
}

/// Logs the keys of `object` that are not in `known`.
fn rest(object: &Value, known: &[&str], out: &mut Gaps) {
    let mut keys = object.as_object().into_iter().flatten();
    if keys.any(|(k, v)| !v.is_null() && !known.contains(&k.as_str())) {
        drop_once(out, "unknown fields");
    }
}

/// An image or a PDF of a part, given inline or by URL.
fn media(part: &Value, out: &mut Gaps) -> Option<Value> {
    let inline = !part["inlineData"].is_null();
    let data = &part[if inline { "inlineData" } else { "fileData" }];
    let mime = data["mimeType"].as_str().unwrap_or("");
    let kind = match mime {
        m if m.starts_with("image/") => "image",
        "application/pdf" => "document",
        _ => {
            refuse(out, format!("a `{mime}` part cannot be sent to this model"));
            return None;
        }
    };
    let source = if inline {
        json!({ "type": "base64", "media_type": mime, "data": data["data"] })
    } else {
        let uri = data["fileUri"].as_str().unwrap_or("");
        if !uri.starts_with("http://") && !uri.starts_with("https://") {
            refuse(
                out,
                "a file that only Google can read cannot be sent to this model",
            );
            return None;
        }
        json!({ "type": "url", "url": uri })
    };
    Some(json!({ "type": kind, "source": source }))
}

/// A tool result's content, and whether it failed, from a `functionResponse`.
fn result(response: &Value, out: &mut Gaps) -> (Value, bool) {
    let said = &response["response"];
    // `agy` answers `{output}` or `{error}`: the text goes as it is, anything else as JSON.
    let one = said.as_object().filter(|o| o.len() == 1);
    let text_of = |key: &str| one.and_then(|o| o.get(key)?.as_str().map(String::from));
    let failed = !said["error"].is_null();
    let text = text_of("output")
        .or_else(|| text_of("error"))
        .unwrap_or_else(|| said.to_string());
    let mut blocks: Vec<Value> = vec![];
    for part in response["parts"].as_array().into_iter().flatten() {
        rest(part, &["inlineData", "fileData", "mediaResolution"], out);
        if !part["mediaResolution"].is_null() {
            drop_once(out, "mediaResolution");
        }
        blocks.extend(media(part, out));
    }
    if !response["mediaResolution"].is_null() {
        drop_once(out, "mediaResolution");
    }
    rest(
        response,
        &["id", "name", "response", "parts", "mediaResolution"],
        out,
    );
    if blocks.is_empty() {
        return (json!(text), failed);
    }
    if !text.is_empty() {
        blocks.insert(0, json!({ "type": "text", "text": text }));
    }
    (json!(blocks), failed)
}

/// The messages of `contents`. Each part says whose it is: `agy` puts a tool's result in a `model` turn.
fn messages(contents: &Value, out: &mut Gaps) -> Vec<Value> {
    let mut messages: Vec<Value> = vec![];
    // Calls not answered yet, for a result that names only its tool.
    let mut open: Vec<(String, String)> = vec![];
    let mut made = 0;
    for content in contents.as_array().into_iter().flatten() {
        let model = content["role"] == "model";
        let parts = content["parts"].as_array().map_or(&[][..], Vec::as_slice);
        // With the thinking in a signature, the text of a thought is its copy, merged by the client.
        let signed = parts.iter().any(|p| {
            let signature = p["thoughtSignature"].as_str();
            signature.and_then(unpack).is_some_and(|b| !b.is_empty())
        });
        // The blocks of the assistant's turn.
        let mut said: Vec<Value> = vec![];
        for part in parts {
            // Thinking goes right before the part that carries it: Claude refuses a turn whose blocks moved.
            if let Some(signature) = part["thoughtSignature"].as_str() {
                match unpack(signature) {
                    Some(blocks) => said.extend(blocks),
                    None => drop_once(out, "another model's thinking"),
                }
            }
            if !part["mediaResolution"].is_null() {
                drop_once(out, "mediaResolution");
            }
            let known = [
                "text",
                "thought",
                "thoughtSignature",
                "functionCall",
                "functionResponse",
                "inlineData",
                "fileData",
                "mediaResolution",
            ];
            rest(part, &known, out);
            let block = if let Some(response) = part.get("functionResponse") {
                push(&mut messages, "assistant", std::mem::take(&mut said));
                let name = response["name"].as_str().unwrap_or("").to_string();
                let id = response["id"].as_str().map(String::from).or_else(|| {
                    let at = open.iter().position(|(_, n)| *n == name)?;
                    Some(open[at].0.clone())
                });
                open.retain(|(i, _)| Some(i) != id.as_ref());
                let (content, failed) = result(response, out);
                let item = json!({ "call_id": id, "name": name, "is_error": failed });
                push_result(&mut messages, &item, content);
                continue;
            } else if part["functionCall"].is_object() {
                let call = &part["functionCall"];
                let id = call["id"].as_str().map_or_else(
                    || {
                        made += 1;
                        format!("call_gm_{made}")
                    },
                    String::from,
                );
                let name = call["name"].as_str().unwrap_or("").to_string();
                let input = match &call["args"] {
                    Value::Null => json!({}),
                    args => args.clone(),
                };
                open.push((id.clone(), name.clone()));
                said.push(json!({ "type": "tool_use", "id": id, "name": name, "input": input }));
                continue;
            } else if let Some(text) = part["text"].as_str() {
                if text.is_empty() {
                    continue;
                }
                if part["thought"] == true {
                    // Another model's thinking: a chat provider takes its text, Claude leaves it out.
                    if !signed {
                        said.push(json!({ "type": "thinking", "thinking": text, "signature": "" }));
                    }
                    continue;
                }
                Some(json!({ "type": "text", "text": text }))
            } else if !part["inlineData"].is_null() || !part["fileData"].is_null() {
                media(part, out)
            } else {
                if part["thoughtSignature"].is_null() {
                    refuse(
                        out,
                        "a part of this conversation cannot be sent to this model",
                    );
                }
                continue;
            };
            match block {
                Some(block) if model => said.push(block),
                Some(block) => {
                    push(&mut messages, "assistant", std::mem::take(&mut said));
                    push(&mut messages, "user", vec![block]);
                }
                None => {}
            }
        }
        push(&mut messages, "assistant", said);
    }
    messages
}

/// Gemini's `Schema` names its types in capitals; JSON Schema does not.
fn json_schema(mut schema: Value) -> Value {
    if let Some(kind) = schema["type"].as_str() {
        schema["type"] = json!(kind.to_ascii_lowercase());
    }
    for key in ["items", "additionalProperties"] {
        if let Some(inner) = schema.get_mut(key).filter(|v| v.is_object()) {
            *inner = json_schema(inner.take());
        }
    }
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        for inner in properties.values_mut() {
            *inner = json_schema(inner.take());
        }
    }
    if let Some(any) = schema.get_mut("anyOf").and_then(Value::as_array_mut) {
        for inner in any {
            *inner = json_schema(inner.take());
        }
    }
    schema
}

/// The `tools` and `tool_choice` of the Anthropic request.
fn tools(body: &Value, request: &mut Value, out: &mut Gaps) {
    let mut tools: Vec<Value> = vec![];
    let mut theirs: Vec<&str> = vec![];
    for tool in body["tools"].as_array().into_iter().flatten() {
        for (kind, value) in tool.as_object().into_iter().flatten() {
            if kind != "functionDeclarations" {
                theirs.push(kind);
                continue;
            }
            for f in value.as_array().into_iter().flatten() {
                let mut schema = match (&f["parametersJsonSchema"], &f["parameters"]) {
                    (Value::Null, Value::Null) => json!({ "properties": {} }),
                    (Value::Null, gemini) => json_schema(gemini.clone()),
                    (schema, _) => schema.clone(),
                };
                // One that is no object goes as it is: the provider says what is wrong with it.
                if let Some(schema) = schema.as_object_mut() {
                    schema.entry("type").or_insert_with(|| json!("object"));
                }
                let mut declared = json!({ "name": f["name"], "input_schema": schema });
                if let Some(d) = f["description"].as_str() {
                    declared["description"] = json!(d);
                }
                rest(
                    f,
                    &["name", "description", "parameters", "parametersJsonSchema"],
                    out,
                );
                tools.push(declared);
            }
        }
    }
    let config = &body["toolConfig"];
    rest(config, &["functionCallingConfig"], out);
    let calling = &config["functionCallingConfig"];
    rest(calling, &["mode", "allowedFunctionNames"], out);
    let mode = calling["mode"].as_str().unwrap_or("AUTO");
    if !theirs.is_empty() {
        // Tools Google runs itself (`googleSearch` and the like) have no form here.
        if tools.is_empty() && mode != "NONE" {
            refuse(
                out,
                format!(
                    "`{}` is a tool that Google runs, which mmate does not carry, and the model would be left no tool",
                    theirs.join("`, `")
                ),
            );
        }
        drop_once(out, "server tools");
    }
    if tools.is_empty() {
        return;
    }
    let allowed: Vec<&Value> = calling["allowedFunctionNames"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    if mode != "NONE" && !allowed.is_empty() && !tools.iter().any(|t| allowed.contains(&&t["name"]))
    {
        refuse(out, "`allowedFunctionNames` names no declared tool");
    }
    let choice = match (mode, allowed.as_slice()) {
        ("NONE", _) => json!({ "type": "none" }),
        ("ANY", [name]) => json!({ "type": "tool", "name": name }),
        _ => {
            if !allowed.is_empty() {
                tools.retain(|t| allowed.contains(&&t["name"]));
            }
            // `VALIDATED` holds the model to the schema, which neither API takes.
            if mode == "VALIDATED" {
                drop_once(out, "strict");
            }
            json!({ "type": if mode == "ANY" { "any" } else { "auto" } })
        }
    };
    request["tools"] = json!(tools);
    request["tool_choice"] = choice;
}

/// `generationConfig`, and the thinking the client asks for. JSON mode adds to `system`.
fn config(body: &Value, api: Api, request: &mut Value, system: &mut Vec<String>, out: &mut Gaps) {
    let config = &body["generationConfig"];
    for (from, to) in [
        ("maxOutputTokens", "max_tokens"),
        ("temperature", "temperature"),
        ("topP", "top_p"),
        ("topK", "top_k"),
        ("stopSequences", "stop_sequences"),
    ] {
        if !config[from].is_null() {
            request[to] = config[from].clone();
        }
    }
    if request["max_tokens"].is_null() {
        request["max_tokens"] = json!(32000);
    }
    if config["candidateCount"].as_u64().is_some_and(|n| n > 1) {
        refuse(out, "only one candidate (`candidateCount`) is supported");
    }
    if config["responseLogprobs"] == true || config["logprobs"].as_u64().is_some_and(|n| n > 0) {
        refuse(out, "this model gives no log probabilities");
    }
    let modalities = config["responseModalities"].as_array();
    if modalities.is_some_and(|m| m.iter().any(|m| m != "TEXT")) {
        refuse(out, "only text replies are supported");
    }
    let format = &config["responseFormat"]["text"];
    let mime = config["responseMimeType"]
        .as_str()
        .or(format["mimeType"].as_str());
    let schema = [
        &config["responseJsonSchema"],
        &format["schema"],
        &config["responseSchema"],
    ]
    .into_iter()
    .find(|s| !s.is_null());
    match mime {
        None | Some("text/plain" | "TEXT_PLAIN") => {
            if schema.is_some() {
                drop_once(out, "responseSchema");
            }
        }
        Some("application/json" | "APPLICATION_JSON") => match schema {
            Some(schema) => {
                request["output_config"]["format"] =
                    json!({ "type": "json_schema", "schema": json_schema(schema.clone()) });
            }
            None => system.push(JSON_MODE.into()),
        },
        Some(other) => refuse(out, format!("a `{other}` reply is not supported")),
    }
    let thinking = &config["thinkingConfig"];
    let level = thinking["thinkingLevel"]
        .as_str()
        .map(str::to_ascii_lowercase)
        .filter(|l| l != "thinking_level_unspecified");
    if let Some(level) = level {
        request["output_config"]["effort"] = json!(match level.as_str() {
            "minimal" => "low",
            other => other,
        });
    }
    match thinking["thinkingBudget"].as_i64() {
        Some(0) => request["output_config"]["effort"] = json!("off"),
        // -1 is "as much as the model likes", which is what happens with none.
        Some(n) if n > 0 => drop_once(out, "thinkingBudget"),
        _ => {}
    }
    // A Claude is asked for its thoughts by the router ([`crate::upstream::show_thinking`]); a Gemini is asked
    // by its translator, which only does when the request asks it to think.
    if api == Api::Gemini
        && thinking["includeThoughts"] == true
        && request["output_config"]["effort"] != "off"
    {
        request["thinking"] = json!({ "type": "adaptive" });
    }
    rest(
        thinking,
        &["includeThoughts", "thinkingBudget", "thinkingLevel"],
        out,
    );
    for (key, value) in config.as_object().into_iter().flatten() {
        let what = match key.as_str() {
            "maxOutputTokens" | "temperature" | "topP" | "topK" | "stopSequences"
            | "candidateCount" | "responseMimeType" | "responseSchema" | "responseJsonSchema"
            | "responseFormat" | "responseModalities" | "responseLogprobs" | "logprobs"
            | "thinkingConfig" => continue,
            "presencePenalty" => "presencePenalty",
            "frequencyPenalty" => "frequencyPenalty",
            "seed" => "seed",
            "mediaResolution" => "mediaResolution",
            _ => "unknown fields",
        };
        if !value.is_null() {
            drop_once(out, what);
        }
    }
}

/// The Anthropic request for a `generateContent` one that goes to a model on an `api` provider, and what it
/// cannot carry.
pub fn request(body: &Value, api: Api) -> (Value, Gaps) {
    let mut out = Gaps::default();
    for (key, value) in body.as_object().into_iter().flatten() {
        let what = match key.as_str() {
            "contents" | "systemInstruction" | "generationConfig" | "tools" | "toolConfig"
            | "model" => continue,
            "cachedContent" => {
                refuse(
                    &mut out,
                    "a `cachedContent` of Google's cannot be read here",
                );
                continue;
            }
            "safetySettings" => "safetySettings",
            "labels" => "labels",
            "serviceTier" => "service_tier",
            "store" => "store",
            _ => "unknown fields",
        };
        if !value.is_null() {
            drop_once(&mut out, what);
        }
    }
    let mut request = json!({ "messages": messages(&body["contents"], &mut out) });
    let mut system: Vec<String> = vec![];
    let instruction = &body["systemInstruction"];
    let parts = instruction["parts"].as_array();
    for part in parts.into_iter().flatten() {
        match part["text"].as_str() {
            Some(text) => system.push(text.into()),
            None => refuse(&mut out, "a system instruction takes text only"),
        }
    }
    if !instruction.is_null() && parts.is_none() {
        refuse(&mut out, "`systemInstruction` has no `parts`");
    }
    config(body, api, &mut request, &mut system, &mut out);
    if !system.is_empty() {
        request["system"] = json!(system.join("\n\n"));
    }
    tools(body, &mut request, &mut out);
    (request, out)
}

/// Whether the client asked to read the model's thoughts.
pub fn wants_thoughts(body: &Value) -> bool {
    body["generationConfig"]["thinkingConfig"]["includeThoughts"] == true
}

/// Google's error for an HTTP status, as its APIs write one.
pub fn error(status: u16, message: &str) -> Value {
    let name = match status {
        401 => "UNAUTHENTICATED",
        403 => "PERMISSION_DENIED",
        404 => "NOT_FOUND",
        429 => "RESOURCE_EXHAUSTED",
        502 | 503 | 529 => "UNAVAILABLE",
        504 => "DEADLINE_EXCEEDED",
        400..=499 => "INVALID_ARGUMENT",
        _ => "INTERNAL",
    };
    json!({ "error": { "code": status, "message": message, "status": name } })
}

fn finish_reason(stop: Option<&str>) -> &'static str {
    match stop {
        Some("max_tokens" | "model_context_window_exceeded") => "MAX_TOKENS",
        Some("refusal") => "SAFETY",
        _ => "STOP",
    }
}

/// `agy` counts how full the context is from these.
fn usage(u: &Value) -> Value {
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    let cached = n("cache_read_input_tokens");
    let prompt = n("input_tokens") + cached + n("cache_creation_input_tokens");
    let output = n("output_tokens");
    json!({ "promptTokenCount": prompt, "cachedContentTokenCount": cached,
        "candidatesTokenCount": output, "totalTokenCount": prompt + output })
}

/// `part` with the thinking that came before it, so that it goes back to the same place.
// shortcut: `agy` puts all the text of a turn in one part, so thinking between two pieces of text, or after the
// last one, goes back ahead of the text. Claude does that only with server tools, which are never sent from here
// (or when cut off). Record each block's place in the text if it ever matters.
fn signed(mut part: Value, thinking: &mut Vec<Value>) -> Value {
    if !thinking.is_empty() {
        part["thoughtSignature"] = json!(pack(&std::mem::take(thinking)));
    }
    part
}

fn call(block: &Value, thinking: &mut Vec<Value>) -> Value {
    let part = json!({ "functionCall": { "id": block["id"], "name": block["name"], "args": block["input"] } });
    signed(part, thinking)
}

fn response(id: &str, model: &str, parts: Vec<Value>, stop: Option<&str>, used: &Value) -> Value {
    let mut candidate = json!({ "content": { "role": "model", "parts": parts }, "index": 0 });
    let mut out = json!({ "modelVersion": model, "responseId": id });
    if let Some(stop) = stop {
        candidate["finishReason"] = json!(finish_reason(Some(stop)));
        out["usageMetadata"] = usage(used);
    }
    out["candidates"] = json!([candidate]);
    out
}

/// The response for a finished Anthropic message. `thoughts`: the client asked to read them.
pub fn message(m: &Value, model: &str, thoughts: bool) -> Value {
    let mut thinking: Vec<Value> = vec![];
    let mut parts: Vec<Value> = vec![];
    for block in m["content"].as_array().into_iter().flatten() {
        match block["type"].as_str().unwrap_or("") {
            "thinking" => {
                if thoughts && let Some(t) = block["thinking"].as_str().filter(|t| !t.is_empty()) {
                    parts.push(json!({ "text": t, "thought": true }));
                }
                thinking.push(block.clone());
            }
            "redacted_thinking" => thinking.push(block.clone()),
            "text" => parts.push(signed(json!({ "text": block["text"] }), &mut thinking)),
            "tool_use" => parts.push(call(block, &mut thinking)),
            _ => {}
        }
    }
    if !thinking.is_empty() {
        parts.push(signed(json!({ "text": "" }), &mut thinking));
    }
    let id = m["id"].as_str().unwrap_or("0");
    let stop = m["stop_reason"].as_str().unwrap_or("end_turn");
    response(id, model, parts, Some(stop), &m["usage"])
}

/// Anthropic SSE in, `streamGenerateContent` SSE out.
pub struct Stream {
    buffer: Vec<u8>,
    model: String,
    thoughts: bool,
    id: String,
    /// The blocks that are open, by their index in the reply.
    open: HashMap<u64, Value>,
    /// Thinking that no part has carried yet.
    thinking: Vec<Value>,
    usage: Value,
    stop: Option<String>,
    done: bool,
}

impl Stream {
    pub fn new(model: &str, thoughts: bool) -> Stream {
        Stream {
            buffer: vec![],
            model: model.into(),
            thoughts,
            id: "0".into(),
            open: HashMap::new(),
            thinking: vec![],
            usage: json!({}),
            stop: None,
            done: false,
        }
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

    /// The stream ended. One that stopped before `message_stop` was cut off, which is a failure.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = vec![];
        if !self.done {
            self.fail(&mut out, 503, "the model's stream ended before it finished");
        }
        out
    }

    fn emit(out: &mut Vec<u8>, data: &Value) {
        out.extend(format!("data: {data}\r\n\r\n").as_bytes());
    }

    fn part(&self, out: &mut Vec<u8>, part: Value) {
        let chunk = response(&self.id, &self.model, vec![part], None, &Value::Null);
        Stream::emit(out, &chunk);
    }

    fn fail(&mut self, out: &mut Vec<u8>, status: u16, message: &str) {
        self.done = true;
        Stream::emit(out, &error(status, &format!("mmate: {message}")));
    }

    fn event(&mut self, v: &Value, out: &mut Vec<u8>) {
        if self.done {
            return;
        }
        let index = v["index"].as_u64().unwrap_or(0);
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.id = v["message"]["id"].as_str().unwrap_or("0").into();
                if v["message"]["usage"].is_object() {
                    self.usage = v["message"]["usage"].clone();
                }
            }
            "content_block_start" => {
                let block = v["content_block"].clone();
                match block["type"] == "redacted_thinking" {
                    // It arrives whole, with no deltas.
                    true => self.thinking.push(block),
                    false => {
                        self.open.insert(index, block);
                    }
                }
            }
            "content_block_delta" => self.delta(index, &v["delta"], out),
            "content_block_stop" => match self.open.remove(&index) {
                Some(block) if block["type"] == "thinking" => self.thinking.push(block),
                Some(mut block) if block["type"] == "tool_use" => {
                    let args = block["json"].as_str().filter(|a| !a.trim().is_empty());
                    if let Some(args) = args {
                        let Ok(input) = serde_json::from_str(args) else {
                            let name = block["name"].as_str().unwrap_or("");
                            let why = format!("the model's arguments for `{name}` are not JSON");
                            return self.fail(out, 500, &why);
                        };
                        block["input"] = input;
                    }
                    let part = call(&block, &mut self.thinking);
                    self.part(out, part);
                }
                _ => {}
            },
            "message_delta" => {
                self.stop = v["delta"]["stop_reason"].as_str().map(String::from);
                // A translated model says 0 input in `message_start`: the real counts come here.
                for (k, n) in v["usage"].as_object().into_iter().flatten() {
                    if !n.is_null() {
                        self.usage[k] = n.clone();
                    }
                }
            }
            "message_stop" => {
                self.done = true;
                let last = signed(json!({ "text": "" }), &mut self.thinking);
                let stop = self.stop.as_deref().unwrap_or("end_turn");
                let chunk = response(&self.id, &self.model, vec![last], Some(stop), &self.usage);
                Stream::emit(out, &chunk);
            }
            "error" => {
                let status = match v["error"]["type"].as_str() {
                    Some("overloaded_error") => 503,
                    Some("rate_limit_error") => 429,
                    Some("invalid_request_error") => 400,
                    _ => 500,
                };
                let message = v["error"]["message"].as_str().unwrap_or("the model failed");
                self.fail(out, status, message);
            }
            _ => {}
        }
    }

    fn delta(&mut self, index: u64, delta: &Value, out: &mut Vec<u8>) {
        let (kind, from, to) = match delta["type"].as_str().unwrap_or("") {
            "text_delta" => {
                let part = signed(json!({ "text": delta["text"] }), &mut self.thinking);
                return self.part(out, part);
            }
            "thinking_delta" => ("thinking", "thinking", "thinking"),
            "signature_delta" => ("thinking", "signature", "signature"),
            "input_json_delta" => ("tool_use", "partial_json", "json"),
            _ => return,
        };
        let Some(block) = self.open.get_mut(&index).filter(|b| b["type"] == kind) else {
            return;
        };
        let more = delta[from].as_str().unwrap_or("");
        match &mut block[to] {
            Value::String(s) => s.push_str(more),
            empty => *empty = json!(more),
        }
        if to == "thinking" && self.thoughts && !more.is_empty() {
            let part = json!({ "text": more, "thought": true });
            self.part(out, part);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str = "iVBORw0KGgo=";

    /// What `agy` 1.6.7 sends back after a tool call, as captured: thought texts merged into one part, the
    /// signatures of the parts it merged joined byte after byte, and the result in a `model` turn.
    #[test]
    fn a_turn_of_agys_goes_back_as_claude_said_it() {
        let thought =
            |t: &str, s: &str| json!({ "type": "thinking", "thinking": t, "signature": s });
        let said = json!({ "content": [
            thought("one", "SIG_A"), { "type": "redacted_thinking", "data": "ENC" },
            { "type": "text", "text": "looking" },
            { "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": { "Path": "a" } },
            thought("two", "SIG_B"),
            { "type": "tool_use", "id": "toolu_2", "name": "read_file", "input": { "Path": "b" } } ],
            "stop_reason": "tool_use" });
        let reply = message(&said, "m", true);
        let parts = reply["candidates"][0]["content"]["parts"].clone();
        assert_eq!(reply["candidates"][0]["finishReason"], "STOP");
        assert_eq!(parts[0], json!({ "text": "one", "thought": true }));
        let echoed = json!([ { "role": "user", "parts": [{ "text": "go" }] },
            { "role": "model", "parts": [ { "text": "onetwo", "thought": true }, parts[1], parts[2], parts[4] ] },
            { "role": "model", "parts": [{ "functionResponse": { "id": "toolu_1", "name": "read_file",
                "response": { "output": "A" }, "parts": [{ "inlineData": { "mimeType": "image/png", "data": PNG },
                "mediaResolution": { "level": "MEDIA_RESOLUTION_HIGH" } }] } }] },
            { "role": "model", "parts": [{ "functionResponse": { "name": "read_file", "response": { "error": "gone" } } }] } ]);
        let (sent, gaps) = request(&json!({ "contents": echoed }), Api::Messages);
        assert_eq!(gaps.refused, None);
        assert_eq!(gaps.dropped, ["mediaResolution"]);
        let messages = sent["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3, "{messages:?}");
        assert_eq!(messages[1]["role"], "assistant");
        assert_eq!(messages[1]["content"], said["content"]);
        let results = &messages[2]["content"];
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(results[0]["tool_use_id"], "toolu_1");
        assert_eq!(results[0]["content"][0]["text"], "A");
        assert_eq!(results[0]["content"][1]["source"]["data"], PNG);
        // The one with no id answers the call of its name that has no answer yet.
        assert_eq!(
            results[1],
            json!({ "type": "tool_result", "tool_use_id": "toolu_2", "content": "gone", "is_error": true })
        );
    }

    /// A progress update is a thinking block between a text and its call: each goes back where it was.
    #[test]
    fn thinking_keeps_its_place_around_text_and_calls() {
        let thought = |s: &str| json!({ "type": "thinking", "thinking": "hm", "signature": s });
        let blocks = json!([ thought("A"), { "type": "text", "text": "Reading now." }, thought("B"),
            { "type": "tool_use", "id": "t", "name": "ls", "input": { "a": 1 } } ]);
        let mut events = vec![];
        for (i, block) in blocks.as_array().unwrap().iter().enumerate() {
            let (start, deltas) = match block["type"].as_str().unwrap() {
                "thinking" => (
                    json!({ "type": "thinking", "thinking": "" }),
                    vec![
                        json!({ "type": "thinking_delta", "thinking": "hm" }),
                        json!({ "type": "signature_delta", "signature": block["signature"] }),
                    ],
                ),
                "text" => (
                    json!({ "type": "text", "text": "" }),
                    vec![
                        json!({ "type": "text_delta", "text": "Reading " }),
                        json!({ "type": "text_delta", "text": "now." }),
                    ],
                ),
                _ => (
                    json!({ "type": "tool_use", "id": "t", "name": "ls" }),
                    vec![json!({ "type": "input_json_delta", "partial_json": "{\"a\":1}" })],
                ),
            };
            events
                .push(json!({ "type": "content_block_start", "index": i, "content_block": start }));
            events.extend(
                deltas
                    .into_iter()
                    .map(|d| json!({ "type": "content_block_delta", "index": i, "delta": d })),
            );
            events.push(json!({ "type": "content_block_stop", "index": i }));
        }
        let parts: Vec<Value> = super::tests::events(&Stream::new("m", false).feed(&said(&events)))
            .iter()
            .map(|c| c["candidates"][0]["content"]["parts"][0].clone())
            .collect();
        // `agy` joins the text into one part, which keeps the signature of the first piece.
        let mut text = parts[0].clone();
        text["text"] = json!("Reading now.");
        let echoed = json!([ { "role": "model", "parts": [text, parts[2]] } ]);
        let (sent, gaps) = request(&json!({ "contents": echoed }), Api::Messages);
        assert_eq!(gaps.dropped, [""; 0]);
        assert_eq!(sent["messages"][0]["content"], blocks);
    }

    #[test]
    fn joined_signatures_hold_every_block_and_a_strangers_is_logged() {
        let a = json!({ "type": "thinking", "thinking": "t", "signature": "A" });
        let b = json!({ "type": "redacted_thinking", "data": "B" });
        let raw = |blocks: &[Value]| BASE64.decode(pack(blocks)).unwrap();
        let one = |b: &Value| raw(std::slice::from_ref(b));
        let joined = BASE64.encode([one(&a), one(&b)].concat());
        assert_eq!(unpack(&joined), Some(vec![a, b]));
        let contents = json!([ { "role": "model", "parts": [
            { "text": "hm", "thought": true }, { "text": "x", "thoughtSignature": "c2lnbmF0dXJl" } ] } ]);
        let (sent, gaps) = request(&json!({ "contents": contents }), Api::Chat);
        assert_eq!(gaps.dropped, ["another model's thinking"]);
        assert_eq!(
            sent["messages"][0]["content"][0],
            json!({ "type": "thinking", "thinking": "hm", "signature": "" })
        );
        // The dummy `agy` puts on a call nobody signed is no thinking to lose.
        let dummy = BASE64.encode("skip_thought_signature_validator");
        let unsigned = json!([ { "role": "model", "parts": [
            { "functionCall": { "name": "f" }, "thoughtSignature": dummy } ] } ]);
        let (sent, gaps) = request(&json!({ "contents": unsigned }), Api::Chat);
        assert_eq!(gaps.dropped, [""; 0]);
        assert_eq!(sent["messages"][0]["content"][0]["type"], "tool_use");
    }

    #[test]
    fn settings_of_a_request_are_carried_or_logged() {
        let body = json!({
            "systemInstruction": { "role": "user", "parts": [{ "text": "be brief" }] },
            "contents": [{ "role": "user", "parts": [{ "text": "hi" }, { "inlineData": { "mimeType": "image/png", "data": PNG } }] }],
            "generationConfig": { "maxOutputTokens": 9, "temperature": 0.5, "topK": 4, "stopSequences": ["x"], "seed": 1,
                "thinkingConfig": { "includeThoughts": true, "thinkingLevel": "MINIMAL" },
                "responseMimeType": "application/json",
                "responseSchema": { "type": "OBJECT", "properties": { "type": { "type": "STRING" } } } },
            "tools": [{ "functionDeclarations": [
                    { "name": "a", "description": "d", "parametersJsonSchema": { "type": "object" } },
                    { "name": "b", "parameters": { "type": "OBJECT", "properties": { "n": { "type": "ARRAY", "items": { "type": "STRING" } } } } },
                    { "name": "c" } ] },
                { "googleSearch": {} }],
            "toolConfig": { "functionCallingConfig": { "mode": "ANY", "allowedFunctionNames": ["a", "c"] } },
            "safetySettings": [] });
        let (sent, gaps) = request(&body, Api::Gemini);
        assert_eq!(gaps.refused, None);
        assert_eq!(gaps.dropped, ["safetySettings", "seed", "server tools"]);
        assert_eq!(sent["system"], "be brief");
        assert_eq!(
            (&sent["max_tokens"], &sent["top_k"]),
            (&json!(9), &json!(4))
        );
        assert_eq!(
            sent["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert_eq!(sent["output_config"]["effort"], "low");
        assert_eq!(
            sent["output_config"]["format"]["schema"]["properties"]["type"]["type"],
            "string"
        );
        assert_eq!(sent["thinking"]["type"], "adaptive");
        let names: Vec<&Value> = sent["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| &t["name"])
            .collect();
        assert_eq!(names, [&json!("a"), &json!("c")]);
        assert_eq!(
            sent["tools"][1]["input_schema"],
            json!({ "type": "object", "properties": {} })
        );
        assert_eq!(sent["tool_choice"], json!({ "type": "any" }));
        let loose = json!({ "generationConfig": { "responseSchema": { "type": "STRING" } } });
        assert_eq!(request(&loose, Api::Chat).1.dropped, ["responseSchema"]);
        // A Claude is asked for its thoughts by the router, not here.
        assert_eq!(request(&body, Api::Messages).0.get("thinking"), None);
        let b = request(&json!({ "tools": [{ "functionDeclarations": body["tools"][0]["functionDeclarations"] }] }), Api::Chat).0;
        assert_eq!(
            b["tools"][1]["input_schema"]["properties"]["n"],
            json!({ "type": "array", "items": { "type": "string" } })
        );
        assert_eq!(
            request(
                &json!({ "generationConfig": { "thinkingConfig": { "thinkingBudget": 0 } } }),
                Api::Chat
            )
            .0["output_config"]["effort"],
            "off"
        );
    }

    #[test]
    fn what_cannot_be_answered_is_refused() {
        let user = |part: Value| json!({ "contents": [{ "role": "user", "parts": [part] }] });
        for (body, why) in [
            (
                json!({ "cachedContent": "cachedContents/1" }),
                "cachedContent",
            ),
            (json!({ "tools": [{ "googleSearch": {} }] }), "googleSearch"),
            (
                json!({ "tools": [{ "functionDeclarations": [{ "name": "a" }] }],
                    "toolConfig": { "functionCallingConfig": { "mode": "ANY", "allowedFunctionNames": ["z"] } } }),
                "allowedFunctionNames",
            ),
            (
                json!({ "generationConfig": { "candidateCount": 2 } }),
                "candidate",
            ),
            (
                user(json!({ "inlineData": { "mimeType": "audio/wav", "data": "AA" } })),
                "audio/wav",
            ),
            (
                user(json!({ "fileData": { "mimeType": "image/png", "fileUri": "files/abc" } })),
                "only Google",
            ),
            (
                user(json!({ "executableCode": { "code": "1" } })),
                "cannot be sent",
            ),
        ] {
            let refused = request(&body, Api::Messages).1.refused;
            assert!(
                refused.as_deref().is_some_and(|r| r.contains(why)),
                "{body}: {refused:?}"
            );
        }
    }

    /// The data of each event of a stream.
    fn events(sse: &[u8]) -> Vec<Value> {
        let sse = std::str::from_utf8(sse).unwrap();
        let data = sse
            .split("\r\n\r\n")
            .filter_map(|e| e.strip_prefix("data: "));
        data.map(|d| serde_json::from_str(d).unwrap()).collect()
    }

    fn said(events: &[Value]) -> Vec<u8> {
        let line = |e: &Value| format!("event: x\ndata: {e}\n\n");
        events.iter().map(line).collect::<String>().into_bytes()
    }

    #[test]
    fn a_stream_becomes_chunks_with_whole_calls_and_the_counts_at_the_end() {
        let mut stream = Stream::new("m", true);
        let mut out = stream.feed(&said(&[
            json!({ "type": "message_start", "message": { "id": "msg_1", "usage": { "input_tokens": 0 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hm" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "SIG" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "ok" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "t", "name": "ls", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"a\"" } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": ":1}" } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "max_tokens" }, "usage": { "input_tokens": 5, "cache_read_input_tokens": 2, "output_tokens": 7 } }),
            json!({ "type": "message_stop" }),
        ]));
        out.extend(stream.finish());
        let chunks = events(&out);
        let parts: Vec<&Value> = chunks
            .iter()
            .map(|c| &c["candidates"][0]["content"]["parts"][0])
            .collect();
        assert_eq!(*parts[0], json!({ "text": "hm", "thought": true }));
        assert_eq!(parts[1]["text"], "ok");
        assert_eq!(
            *parts[2],
            json!({ "functionCall": { "id": "t", "name": "ls", "args": { "a": 1 } } })
        );
        let thinking = unpack(parts[1]["thoughtSignature"].as_str().unwrap()).unwrap();
        assert_eq!(
            thinking,
            [json!({ "type": "thinking", "thinking": "hm", "signature": "SIG" })]
        );
        let last = chunks.last().unwrap();
        assert_eq!(last["candidates"][0]["finishReason"], "MAX_TOKENS");
        assert_eq!(
            last["usageMetadata"],
            json!({ "promptTokenCount": 7, "cachedContentTokenCount": 2, "candidatesTokenCount": 7, "totalTokenCount": 14 })
        );
        assert_eq!(chunks.len(), 4);
        // A client that did not ask for thoughts gets none, and the thinking still goes back to it.
        let mut quiet = Stream::new("m", false);
        let out = quiet.feed(&said(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hm" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_stop" }),
        ]));
        let chunks = events(&out);
        assert_eq!(chunks.len(), 1);
        assert!(chunks[0]["candidates"][0]["content"]["parts"][0]["thoughtSignature"].is_string());
    }

    /// `agy` takes a stream that only stops for a whole answer, so each way of ending early is an error.
    #[test]
    fn a_stream_that_ends_early_or_fails_says_so() {
        let mut cut = Stream::new("m", false);
        let mut out = cut.feed(&said(&[json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "par" } })]));
        out.extend(cut.finish());
        assert_eq!(events(&out)[1]["error"]["code"], 503);
        assert!(cut.finish().is_empty());
        let mut failed = Stream::new("m", false);
        let out = failed.feed(&said(&[
            json!({ "type": "error", "error": { "type": "rate_limit_error", "message": "slow down" } }),
            json!({ "type": "message_stop" }),
        ]));
        assert_eq!(events(&out), [error(429, "mmate: slow down")]);
        assert_eq!(events(&out)[0]["error"]["status"], "RESOURCE_EXHAUSTED");
        let mut garbled = Stream::new("m", false);
        let out = garbled.feed(&said(&[
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t", "name": "ls" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"a\":" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
        ]));
        assert_eq!(
            events(&out),
            [error(
                500,
                "mmate: the model's arguments for `ls` are not JSON"
            )]
        );
    }
}
