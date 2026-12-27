//! OpenAI Responses as a client (Codex, the ChatGPT app) speaks it -> Anthropic Messages, and the
//! Anthropic reply back as Responses events. Anthropic is the pivot: the router already turns an
//! Anthropic request into whatever a provider speaks, so a Responses client reaches every model.
//! A provider that speaks Responses is forwarded as is instead (see the router).

use super::completions::{JSON_MODE, marked};
use super::{Gaps, drop_once, only_server_tools};
use base64::Engine;
use serde_json::{Value, json};

/// A thinking block rides in a reasoning item's `encrypted_content`, which clients send back unchanged:
/// `mm1:` + base64 of `{"t": text, "s": signature}`.
const PREFIX: &str = "mm1:";

fn pack(text: &str, signature: &str) -> String {
    let doc = json!({ "t": text, "s": signature }).to_string();
    format!(
        "{PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(doc)
    )
}

fn unpack(enc: &str) -> Option<(String, String)> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(enc.strip_prefix(PREFIX)?)
        .ok()?;
    let v: Value = serde_json::from_slice(&raw).ok()?;
    Some((v["t"].as_str()?.to_string(), v["s"].as_str()?.to_string()))
}

/// The block for a part of a message's content; `None` for one that has none.
fn block_of(p: &Value, assistant: bool) -> Option<Value> {
    match p["type"].as_str()? {
        "input_text" | "output_text" | "text" => {
            Some(marked(json!({ "type": "text", "text": p["text"] }), p))
        }
        "input_image" if !assistant => {
            let url = p["image_url"].as_str().or(p["image_url"]["url"].as_str())?;
            if let Some(rest) = url.strip_prefix("data:") {
                let (meta, data) = rest.split_once(',')?;
                let media = meta.split(';').next()?;
                Some(marked(
                    json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": data } }),
                    p,
                ))
            } else {
                Some(marked(
                    json!({ "type": "image", "source": { "type": "url", "url": url } }),
                    p,
                ))
            }
        }
        _ => None,
    }
}

fn blocks_of(content: &Value, assistant: bool) -> Vec<Value> {
    match content {
        Value::String(s) => vec![json!({ "type": "text", "text": s })],
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| block_of(p, assistant))
            .collect(),
        _ => vec![],
    }
}

pub(super) fn push(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    // Anthropic wants alternating roles: consecutive items of one role are one message.
    if let Some(last) = messages.last_mut()
        && last["role"] == role
    {
        last["content"]
            .as_array_mut()
            .expect("blocks")
            .extend(blocks);
        return;
    }
    messages.push(json!({ "role": role, "content": blocks }));
}

/// Tools OpenAI runs itself, by the start of their `type` (some are dated). Codex has only `web_search`; the others
/// are from the [Responses types](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/tool.py).
const SERVER_TOOLS: [&str; 5] = [
    "web_search",
    "file_search",
    "code_interpreter",
    "image_generation",
    "mcp",
];

/// Request fields that [`request`] or the reply carries; `prompt_cache_key` names the session, which the router
/// reads. `reasoning`, `text` and `include` are looked into.
const CARRIED: [&str; 15] = [
    "model",
    "instructions",
    "input",
    "stream",
    "max_output_tokens",
    "temperature",
    "top_p",
    "cache_control",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "prompt_cache_key",
    "reasoning",
    "text",
    "include",
];

/// Fields left out and logged by name; any other is "unknown fields".
const LEFT_OUT: [&str; 19] = [
    "access_programs",
    "background",
    "client_metadata",
    "context_management",
    "conversation",
    "max_tool_calls",
    "metadata",
    "previous_response_id",
    "prompt",
    "prompt_cache_options",
    "prompt_cache_retention",
    "request_country",
    "safety_identifier",
    "service_tier",
    "store",
    "stream_options",
    "top_logprobs",
    "truncation",
    "user",
];

/// Input items [`request`] does not read, by `type`: those of Codex 0.180.0 and `item_reference`. For the models its
/// catalog marks "lite" (gpt-5.6 and later) Codex sends every tool in `additional_tools`, and none in `tools`.
const SKIPPED_ITEMS: [&str; 13] = [
    "additional_tools",
    "agent_message",
    "compaction",
    "compaction_trigger",
    "configuration_update",
    "context_compaction",
    "custom_tool_call",
    "image_generation_call",
    "item_reference",
    "local_shell_call",
    "tool_search_call",
    "tool_search_output",
    "web_search_call",
];

/// The fields, input items and content parts of a Responses request that [`request`] leaves out.
fn left_out(body: &Value, target: &str, out: &mut Gaps) {
    for (key, value) in body.as_object().into_iter().flatten() {
        // Values that ask for what happens anyway.
        let default = matches!(
            (key.as_str(), value.as_str()),
            ("truncation", Some("disabled")) | ("service_tier", Some("auto"))
        );
        let empty = value.as_object().is_some_and(serde_json::Map::is_empty);
        if value.is_null() || *value == false || default || empty || CARRIED.contains(&key.as_str())
        {
            continue;
        }
        let name = LEFT_OUT.iter().find(|k| **k == key.as_str());
        drop_once(out, name.copied().unwrap_or("unknown fields"));
    }
    // The reply's reasoning items carry `encrypted_content`, asked for or not.
    let include = body["include"].as_array().into_iter().flatten();
    if include
        .into_iter()
        .any(|v| *v != "reasoning.encrypted_content")
    {
        drop_once(out, "include");
    }
    if body["tool_choice"].is_object() && body["tool_choice"]["name"].is_null() {
        drop_once(out, "tool_choice");
    }
    for (key, value) in body["reasoning"].as_object().into_iter().flatten() {
        let what = match key.as_str() {
            "effort" if value.is_string() => continue,
            "effort" => "reasoning effort",
            // The thinking a provider returns is the summary these ask for.
            // shortcut: Claude 4.7 and later return none unless asked for it (`display`), which is not done.
            "summary" | "generate_summary" if *value == "auto" || *value == "detailed" => continue,
            "summary" | "generate_summary" => "reasoning summary",
            // Every reasoning item this router packed goes back.
            "context" if *value == "all_turns" => continue,
            "context" => "reasoning context",
            _ => "unknown fields",
        };
        if !value.is_null() {
            drop_once(out, what);
        }
    }
    for (key, value) in body["text"].as_object().into_iter().flatten() {
        match key.as_str() {
            _ if value.is_null() => {}
            "format" => {
                if value["description"].is_string() {
                    drop_once(out, "description");
                }
                // The Messages API has no `strict`: a chat provider is asked to follow the schema, not made to.
                if target == "chat" && value["strict"] == true {
                    drop_once(out, "strict");
                }
            }
            "verbosity" => drop_once(out, "verbosity"),
            _ => drop_once(out, "unknown fields"),
        }
    }
    let tools = body["tools"].as_array().into_iter().flatten();
    if tools
        .into_iter()
        .any(|t| t["type"] == "function" && t["strict"] == true)
    {
        drop_once(out, "strict");
    }
    for item in body["input"].as_array().into_iter().flatten() {
        match item["type"].as_str().unwrap_or("message") {
            "message" => {
                let role = item["role"].as_str().unwrap_or("user");
                let system = role == "system" || role == "developer";
                for p in item["content"].as_array().into_iter().flatten() {
                    // A system message keeps its text only.
                    if block_of(p, role == "assistant")
                        .is_some_and(|b| !system || b["type"] == "text")
                    {
                        if !p["detail"].is_null() || !p["image_url"]["detail"].is_null() {
                            drop_once(out, "image detail");
                        }
                        continue;
                    }
                    let what = match p["type"].as_str() {
                        Some("input_image") if p["file_id"].is_string() => "file images",
                        Some("input_image") if system => "system images",
                        Some("input_file") => "input_file",
                        Some("input_audio") => "input_audio",
                        _ => "unknown content parts",
                    };
                    drop_once(out, what);
                }
            }
            // Only thinking this router packed can go back.
            "reasoning" => {
                if item["encrypted_content"]
                    .as_str()
                    .and_then(unpack)
                    .is_none()
                {
                    drop_once(out, "reasoning");
                }
            }
            // The call goes without its group, and arguments that are not JSON go as none.
            "function_call" => {
                if !item["namespace"].is_null() {
                    drop_once(out, "namespace");
                }
                let arguments = item["arguments"].as_str();
                if arguments
                    .is_some_and(|a| serde_json::from_str::<serde::de::IgnoredAny>(a).is_err())
                {
                    drop_once(out, "invalid arguments");
                }
            }
            // A list goes as its JSON text: an image in it is base64 that the model cannot see.
            "function_call_output" | "custom_tool_call_output" => {
                for p in item["output"].as_array().into_iter().flatten() {
                    match p["type"].as_str() {
                        Some("input_text") => {}
                        Some("input_image") => drop_once(out, "tool output images"),
                        _ => drop_once(out, "unknown content parts"),
                    }
                }
            }
            kind => {
                let name = SKIPPED_ITEMS.iter().find(|k| **k == kind);
                drop_once(out, name.copied().unwrap_or("unknown input items"));
            }
        }
    }
}

/// What [`request`] leaves out of a Responses request, for a model on a `target` provider: refused when it has server
/// tools and that leaves it no tool (it carries `function` tools only).
pub fn gaps(body: &Value, target: &str) -> Gaps {
    let mut out = Gaps::default();
    let (server, other): (Vec<&Value>, Vec<&Value>) = body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .partition(|t| {
            t["type"]
                .as_str()
                .is_some_and(|k| SERVER_TOOLS.iter().any(|s| k.starts_with(s)))
        });
    for t in &other {
        let what = match t["type"].as_str() {
            Some("function") => continue,
            // Codex groups tools in these (`goals`, `multi_agent_v1`).
            Some("namespace") => "namespace tools",
            Some("custom") => "custom tools",
            _ => "other tools",
        };
        drop_once(&mut out, what);
    }
    left_out(body, target, &mut out);
    if !server.is_empty() {
        if !other.iter().any(|t| t["type"] == "function") && body["tool_choice"] != "none" {
            out.refused = Some(only_server_tools(&server, target, "responses"));
        } else {
            out.dropped.push("server tools");
        }
    }
    out
}

/// Anthropic request for a Responses one.
pub fn request(body: &Value) -> Value {
    let mut system = body["instructions"].as_str().unwrap_or("").to_string();
    // Instructions and system messages become one string: a marker on any part of them marks all of it.
    let mut system_mark = Value::Null;
    let mut messages: Vec<Value> = vec![];
    let input = match &body["input"] {
        Value::String(s) => vec![json!({ "type": "message", "role": "user", "content": s })],
        Value::Array(a) => a.clone(),
        _ => vec![],
    };
    for item in &input {
        match item["type"].as_str().unwrap_or("message") {
            "message" => {
                let role = item["role"].as_str().unwrap_or("user");
                let assistant = role == "assistant";
                let mut blocks = blocks_of(&item["content"], assistant);
                if let Some(last) = blocks.last_mut() {
                    *last = marked(last.take(), item);
                }
                if role == "system" || role == "developer" {
                    for b in &blocks {
                        system.push_str(&format!("\n\n{}", b["text"].as_str().unwrap_or("")));
                        if !b["cache_control"].is_null() {
                            system_mark = b["cache_control"].clone();
                        }
                    }
                } else {
                    push(
                        &mut messages,
                        if assistant { "assistant" } else { "user" },
                        blocks,
                    );
                }
            }
            "reasoning" => {
                if let Some((text, signature)) = item["encrypted_content"].as_str().and_then(unpack)
                {
                    push(
                        &mut messages,
                        "assistant",
                        vec![
                            json!({ "type": "thinking", "thinking": text, "signature": signature }),
                        ],
                    );
                }
            }
            "function_call" => {
                let input = serde_json::from_str(item["arguments"].as_str().unwrap_or("{}"))
                    .unwrap_or_else(|_| json!({}));
                push(
                    &mut messages,
                    "assistant",
                    vec![marked(
                        json!({ "type": "tool_use", "id": item["call_id"], "name": item["name"], "input": input }),
                        item,
                    )],
                );
            }
            "function_call_output" | "custom_tool_call_output" => {
                let output = match &item["output"] {
                    Value::String(s) => s.clone(),
                    other => other["content"]
                        .as_str()
                        .map_or_else(|| other.to_string(), String::from),
                };
                push(
                    &mut messages,
                    "user",
                    vec![marked(
                        json!({ "type": "tool_result", "tool_use_id": item["call_id"], "content": output }),
                        item,
                    )],
                );
            }
            _ => {}
        }
    }
    if body["text"]["format"]["type"] == "json_object" {
        system.push_str("\n\n");
        system.push_str(JSON_MODE);
    }
    let mut out = json!({ "messages": messages, "stream": body["stream"] == true });
    let system = system.trim();
    if !system.is_empty() {
        out["system"] = if system_mark.is_null() {
            json!(system)
        } else {
            json!([{ "type": "text", "text": system, "cache_control": system_mark }])
        };
    }
    out["max_tokens"] = body["max_output_tokens"].clone();
    if out["max_tokens"].is_null() {
        out["max_tokens"] = json!(32000);
    }
    if let Some(m) = body["model"].as_str() {
        out["model"] = json!(m);
    }
    for k in ["temperature", "top_p", "cache_control"] {
        if !body[k].is_null() {
            out[k] = body[k].clone();
        }
    }
    // The client's effort becomes the Claude-style one, which the model's own setup maps onward.
    if let Some(e) = body["reasoning"]["effort"].as_str() {
        out["output_config"] = json!({ "effort": match e { "minimal" => "low", other => other } });
    }
    let format = &body["text"]["format"];
    if format["type"] == "json_schema" {
        out["output_config"]["format"] =
            json!({ "type": "json_schema", "schema": format["schema"] });
    }
    let tools: Vec<Value> = body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "function")
        .map(|t| marked(json!({ "name": t["name"], "description": t["description"], "input_schema": if t["parameters"].is_null() { json!({ "type": "object", "properties": {} }) } else { t["parameters"].clone() } }), t))
        .collect();
    if !tools.is_empty() {
        out["tools"] = json!(tools);
        out["tool_choice"] = match &body["tool_choice"] {
            Value::String(s) if s == "required" => json!({ "type": "any" }),
            Value::String(s) if s == "none" => json!({ "type": "none" }),
            Value::Object(o) if o.get("name").is_some() => {
                json!({ "type": "tool", "name": o["name"] })
            }
            _ => json!({ "type": "auto" }),
        };
        if body["parallel_tool_calls"] == false {
            out["tool_choice"]["disable_parallel_tool_use"] = json!(true);
        }
    }
    out
}

fn usage(u: &Value) -> Value {
    let cached = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
    let input = u["input_tokens"].as_u64().unwrap_or(0)
        + cached
        + u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
    let output = u["output_tokens"].as_u64().unwrap_or(0);
    json!({ "input_tokens": input, "output_tokens": output, "total_tokens": input + output,
        "input_tokens_details": { "cached_tokens": cached }, "output_tokens_details": { "reasoning_tokens": 0 } })
}

fn item_of(block: &Value, n: usize) -> Option<Value> {
    Some(match block["type"].as_str()? {
        "thinking" => {
            json!({ "type": "reasoning", "id": format!("rs_{n}"), "summary": [{ "type": "summary_text", "text": block["thinking"] }],
            "encrypted_content": pack(block["thinking"].as_str().unwrap_or(""), block["signature"].as_str().unwrap_or("")) })
        }
        "text" => {
            json!({ "type": "message", "id": format!("msg_{n}"), "status": "completed", "role": "assistant",
            "content": [{ "type": "output_text", "text": block["text"], "annotations": [] }] })
        }
        "tool_use" => {
            json!({ "type": "function_call", "id": format!("fc_{n}"), "status": "completed", "call_id": block["id"],
            "name": block["name"], "arguments": block["input"].to_string() })
        }
        _ => return None,
    })
}

fn response_object(id: &str, model: &str, status: &str, output: Vec<Value>, usage: Value) -> Value {
    json!({ "id": id, "object": "response", "status": status, "model": model, "output": output, "usage": usage })
}

/// The Responses object for a finished Anthropic message.
pub fn message(m: &Value) -> Value {
    let output: Vec<Value> = m["content"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(n, b)| item_of(b, n))
        .collect();
    let status = if m["stop_reason"] == "max_tokens" {
        "incomplete"
    } else {
        "completed"
    };
    let id = format!(
        "resp_{}",
        m["id"].as_str().unwrap_or("0").trim_start_matches("msg_")
    );
    response_object(
        &id,
        m["model"].as_str().unwrap_or(""),
        status,
        output,
        usage(&m["usage"]),
    )
}

/// A content block of the Anthropic stream that is open, and what it has gathered.
struct Open {
    index: u64,
    kind: Kind,
    /// Position among the Responses output items.
    slot: u64,
    id: String,
    text: String,
    signature: String,
    call: String,
    name: String,
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Text,
    Thinking,
    Tool,
}

/// Anthropic SSE in, Responses SSE out.
pub struct Stream {
    buffer: Vec<u8>,
    model: String,
    id: String,
    seq: u64,
    open: Vec<Open>,
    output: Vec<Value>,
    usage: Value,
    stop: Option<String>,
    done: bool,
}

impl Stream {
    pub fn new(model: &str) -> Stream {
        Stream {
            buffer: vec![],
            model: model.into(),
            id: "resp_0".into(),
            seq: 0,
            open: vec![],
            output: vec![],
            usage: json!({}),
            stop: None,
            done: false,
        }
    }

    fn emit(&mut self, out: &mut Vec<u8>, kind: &str, mut data: Value) {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(self.seq);
        self.seq += 1;
        out.extend(format!("event: {kind}\ndata: {data}\n\n").as_bytes());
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

    fn response(&self, status: &str, output: Vec<Value>, usage: Value) -> Value {
        response_object(&self.id, &self.model, status, output, usage)
    }

    fn event(&mut self, v: &Value, out: &mut Vec<u8>) {
        if self.done {
            return;
        }
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.id = format!(
                    "resp_{}",
                    v["message"]["id"]
                        .as_str()
                        .unwrap_or("0")
                        .trim_start_matches("msg_")
                );
                self.usage = v["message"]["usage"].clone();
                let r = self.response("in_progress", vec![], Value::Null);
                self.emit(out, "response.created", json!({ "response": r }));
            }
            "content_block_start" => self.start(v, out),
            "content_block_delta" => self.delta(v, out),
            "content_block_stop" => {
                if let Some(at) = self
                    .open
                    .iter()
                    .position(|o| Some(o.index) == v["index"].as_u64())
                {
                    let block = self.open.remove(at);
                    self.finish_block(block, out);
                }
            }
            "message_delta" => {
                self.stop = v["delta"]["stop_reason"].as_str().map(String::from);
                if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                    self.usage["output_tokens"] = json!(n);
                }
            }
            "message_stop" => self.complete(out),
            "error" => self.fail(
                out,
                v["error"]["message"].as_str().unwrap_or("the model failed"),
            ),
            _ => {}
        }
    }

    fn fail(&mut self, out: &mut Vec<u8>, message: &str) {
        self.done = true;
        let mut r = self.response("failed", vec![], Value::Null);
        r["error"] = json!({ "code": "server_error", "message": message });
        self.emit(out, "response.failed", json!({ "response": r }));
    }

    fn start(&mut self, v: &Value, out: &mut Vec<u8>) {
        let b = &v["content_block"];
        let kind = match b["type"].as_str().unwrap_or("") {
            "text" => Kind::Text,
            "thinking" => Kind::Thinking,
            "tool_use" => Kind::Tool,
            _ => return,
        };
        let slot = (self.output.len() + self.open.len()) as u64;
        let prefix = match kind {
            Kind::Text => "msg",
            Kind::Thinking => "rs",
            Kind::Tool => "fc",
        };
        let block = Open {
            index: v["index"].as_u64().unwrap_or(0),
            kind,
            slot,
            id: format!("{prefix}_{slot}"),
            text: String::new(),
            signature: String::new(),
            call: b["id"].as_str().unwrap_or("").into(),
            name: b["name"].as_str().unwrap_or("").into(),
        };
        let id = block.id.clone();
        match kind {
            Kind::Text => {
                self.emit(out, "response.output_item.added", json!({ "output_index": slot, "item": { "type": "message", "id": id, "status": "in_progress", "role": "assistant", "content": [] } }));
                self.emit(out, "response.content_part.added", json!({ "item_id": id, "output_index": slot, "content_index": 0, "part": { "type": "output_text", "text": "", "annotations": [] } }));
            }
            Kind::Thinking => {
                self.emit(out, "response.output_item.added", json!({ "output_index": slot, "item": { "type": "reasoning", "id": id, "summary": [] } }));
                self.emit(out, "response.reasoning_summary_part.added", json!({ "item_id": id, "output_index": slot, "summary_index": 0, "part": { "type": "summary_text", "text": "" } }));
            }
            Kind::Tool => {
                self.emit(out, "response.output_item.added", json!({ "output_index": slot, "item": { "type": "function_call", "id": id, "status": "in_progress", "call_id": block.call, "name": block.name, "arguments": "" } }));
            }
        }
        self.open.push(block);
    }

    fn delta(&mut self, v: &Value, out: &mut Vec<u8>) {
        let Some(at) = self
            .open
            .iter()
            .position(|o| Some(o.index) == v["index"].as_u64())
        else {
            return;
        };
        let d = &v["delta"];
        let (id, slot, kind) = (
            self.open[at].id.clone(),
            self.open[at].slot,
            self.open[at].kind,
        );
        match d["type"].as_str().unwrap_or("") {
            "text_delta" if kind == Kind::Text => {
                let t = d["text"].as_str().unwrap_or("");
                self.open[at].text.push_str(t);
                self.emit(
                    out,
                    "response.output_text.delta",
                    json!({ "item_id": id, "output_index": slot, "content_index": 0, "delta": t }),
                );
            }
            "thinking_delta" if kind == Kind::Thinking => {
                let t = d["thinking"].as_str().unwrap_or("");
                self.open[at].text.push_str(t);
                self.emit(
                    out,
                    "response.reasoning_summary_text.delta",
                    json!({ "item_id": id, "output_index": slot, "summary_index": 0, "delta": t }),
                );
            }
            "signature_delta" if kind == Kind::Thinking => {
                self.open[at]
                    .signature
                    .push_str(d["signature"].as_str().unwrap_or(""));
            }
            "input_json_delta" if kind == Kind::Tool => {
                let t = d["partial_json"].as_str().unwrap_or("");
                self.open[at].text.push_str(t);
                self.emit(
                    out,
                    "response.function_call_arguments.delta",
                    json!({ "item_id": id, "output_index": slot, "delta": t }),
                );
            }
            _ => {}
        }
    }

    fn finish_block(&mut self, b: Open, out: &mut Vec<u8>) {
        let item = match b.kind {
            Kind::Text => {
                self.emit(out, "response.output_text.done", json!({ "item_id": b.id, "output_index": b.slot, "content_index": 0, "text": b.text }));
                self.emit(out, "response.content_part.done", json!({ "item_id": b.id, "output_index": b.slot, "content_index": 0, "part": { "type": "output_text", "text": b.text, "annotations": [] } }));
                json!({ "type": "message", "id": b.id, "status": "completed", "role": "assistant", "content": [{ "type": "output_text", "text": b.text, "annotations": [] }] })
            }
            Kind::Thinking => {
                self.emit(out, "response.reasoning_summary_text.done", json!({ "item_id": b.id, "output_index": b.slot, "summary_index": 0, "text": b.text }));
                self.emit(out, "response.reasoning_summary_part.done", json!({ "item_id": b.id, "output_index": b.slot, "summary_index": 0, "part": { "type": "summary_text", "text": b.text } }));
                json!({ "type": "reasoning", "id": b.id, "summary": [{ "type": "summary_text", "text": b.text }], "encrypted_content": pack(&b.text, &b.signature) })
            }
            Kind::Tool => {
                let args = if b.text.is_empty() {
                    "{}".to_string()
                } else {
                    b.text.clone()
                };
                self.emit(
                    out,
                    "response.function_call_arguments.done",
                    json!({ "item_id": b.id, "output_index": b.slot, "arguments": args }),
                );
                json!({ "type": "function_call", "id": b.id, "status": "completed", "call_id": b.call, "name": b.name, "arguments": args })
            }
        };
        self.emit(
            out,
            "response.output_item.done",
            json!({ "output_index": b.slot, "item": item }),
        );
        self.output.push(item);
    }

    fn complete(&mut self, out: &mut Vec<u8>) {
        if self.done {
            return;
        }
        self.done = true;
        let status = if self.stop.as_deref() == Some("max_tokens") {
            "incomplete"
        } else {
            "completed"
        };
        let r = self.response(status, self.output.clone(), usage(&self.usage));
        self.emit(
            out,
            if status == "completed" {
                "response.completed"
            } else {
                "response.incomplete"
            },
            json!({ "response": r }),
        );
    }

    /// The stream ended. One that stopped before `message_stop` was cut off: Codex is told it failed
    /// (and retries), not that a half answer, with its open blocks lost, is complete.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = vec![];
        if !self.done {
            self.fail(&mut out, "the model's stream ended before it finished");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_codex_conversation_becomes_an_anthropic_request() {
        let body = json!({ "model": "m", "instructions": "be brief", "stream": true, "reasoning": { "effort": "high" }, "parallel_tool_calls": false,
            "text": { "format": { "type": "json_schema", "name": "codex_output_schema", "strict": true, "schema": { "type": "object" } } },
            "tools": [{ "type": "function", "name": "ls", "description": "d", "parameters": { "type": "object" } }, { "type": "web_search" }],
            "tool_choice": "auto",
            "input": [
                { "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "dev note" }] },
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }, { "type": "input_image", "image_url": "data:image/png;base64,AA" }] },
                { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": pack("hm", "sig") },
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "checking" }] },
                { "type": "function_call", "call_id": "c1", "name": "ls", "arguments": "{\"p\":\".\"}" },
                { "type": "function_call_output", "call_id": "c1", "output": "a.txt" } ] });
        let r = request(&body);
        assert_eq!(r["system"], "be brief\n\ndev note");
        assert_eq!(r["output_config"]["effort"], "high");
        assert_eq!(
            r["output_config"]["format"]["schema"],
            json!({ "type": "object" })
        );
        assert_eq!(r["tools"].as_array().unwrap().len(), 1);
        assert_eq!(r["tool_choice"]["disable_parallel_tool_use"], true);
        let roles: Vec<&str> = r["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        let a = &r["messages"][1]["content"];
        assert_eq!(a[0]["type"], "thinking");
        assert_eq!(a[0]["signature"], "sig");
        assert_eq!(a[1]["text"], "checking");
        assert_eq!(a[2]["input"]["p"], ".");
        assert_eq!(
            r["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert_eq!(r["messages"][2]["content"][0]["tool_use_id"], "c1");
    }

    #[test]
    fn what_the_translation_leaves_out_is_logged() {
        // What Codex 0.180.0 sends that is carried or emulated, and the fields that ask for nothing.
        let fine = json!({ "model": "m", "instructions": "x", "stream": true, "store": false, "tool_choice": "auto",
            "parallel_tool_calls": true, "prompt_cache_key": "s", "include": ["reasoning.encrypted_content"],
            "reasoning": { "effort": "low", "summary": "auto", "context": "all_turns" }, "background": false, "truncation": "disabled", "service_tier": "auto", "metadata": {},
            "text": { "format": { "type": "json_schema", "name": "a", "schema": {} } },
            "tools": [{ "type": "function", "name": "ls", "strict": false }],
            "input": [
                { "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "x" }] },
                { "role": "user", "content": "hi" },
                { "type": "message", "role": "user", "content": [{ "type": "input_image", "image_url": "http://x/a.png" }] },
                { "type": "reasoning", "encrypted_content": pack("t", "s") },
                { "type": "function_call", "call_id": "1", "name": "ls", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "1", "output": [{ "type": "input_text", "text": "a" }] } ] });
        assert_eq!(gaps(&fine, "chat").dropped, Vec::<&str>::new());

        let lost = json!({ "client_metadata": { "session_id": "s" }, "previous_response_id": "r", "store": true, "new_field": 1,
            "include": ["web_search_call.results"], "tool_choice": { "type": "allowed_tools" },
            "reasoning": { "summary": "concise", "context": "current_turn", "effort": 3 },
            "text": { "verbosity": "low", "format": { "type": "json_schema", "strict": true, "description": "d" } },
            "tools": [{ "type": "function", "name": "ls", "strict": true }],
            "input": [
                { "type": "message", "role": "developer", "content": [{ "type": "input_image", "image_url": "http://x/a.png" }] },
                { "type": "message", "role": "user", "content": [{ "type": "input_file", "file_id": "f" },
                    { "type": "input_image", "file_id": "f" }, { "type": "input_audio" }] },
                { "type": "reasoning", "encrypted_content": "gAAAA" },
                { "type": "custom_tool_call", "call_id": "1", "name": "apply_patch", "input": "x" },
                { "type": "function_call_output", "call_id": "1", "output": [{ "type": "input_image", "image_url": "data:image/png;base64,AA" }] },
                { "type": "item_reference", "id": "i" },
                { "type": "brand_new_item" },
                { "type": "message", "role": "user", "content": [{ "type": "input_image", "image_url": "http://x/a.png", "detail": "high" }] },
                { "type": "function_call", "call_id": "2", "name": "get_goal", "namespace": "goals", "arguments": "{" } ] });
        let want = [
            "previous_response_id",
            "client_metadata",
            "unknown fields",
            "store",
            "include",
            "tool_choice",
            "reasoning summary",
            "reasoning context",
            "verbosity",
            "reasoning effort",
            "image detail",
            "namespace",
            "invalid arguments",
            "description",
            "strict",
            "system images",
            "input_file",
            "file images",
            "input_audio",
            "reasoning",
            "custom_tool_call",
            "tool output images",
            "item_reference",
            "unknown input items",
        ];
        let sorted = |mut v: Vec<&'static str>| {
            v.sort_unstable();
            v
        };
        assert_eq!(sorted(gaps(&lost, "chat").dropped), sorted(want.to_vec()));
        // `strict` of the reply's format is a chat provider's to honor or not; no provider gets a tool's.
        let format = json!({ "text": { "format": { "type": "json_schema", "strict": true } } });
        assert_eq!(gaps(&format, "chat").dropped, ["strict"]);
        assert!(gaps(&format, "messages").dropped.is_empty());
        let tool = json!({ "tools": [{ "type": "function", "name": "ls", "strict": true }] });
        assert_eq!(gaps(&tool, "messages").dropped, ["strict"]);
    }

    #[test]
    fn a_server_tool_is_left_out_beside_the_clients_and_refused_alone() {
        let search = json!({ "type": "web_search_preview_2025_03_11" });
        let mixed = json!({ "tools": [{ "type": "function", "name": "ls" }, search] });
        assert_eq!(gaps(&mixed, "chat").dropped, ["server tools"]);
        // A `custom` tool is not carried either: the model would have none.
        let mut alone = json!({ "tools": [{ "type": "custom", "name": "apply_patch" }, search] });
        assert!(
            gaps(&alone, "chat")
                .refused
                .unwrap()
                .contains("web_search_preview")
        );
        alone["tool_choice"] = json!("none");
        assert_eq!(gaps(&alone, "chat").refused, None);
        let lite =
            json!({ "input": [{ "type": "additional_tools", "role": "developer", "tools": [] }] });
        assert_eq!(gaps(&lite, "chat").dropped, ["additional_tools"]);
    }

    #[test]
    fn an_anthropic_stream_becomes_responses_events_that_round_trip_the_thinking() {
        let sse = |events: &[Value]| {
            events
                .iter()
                .map(|e| format!("event: x\ndata: {e}\n\n"))
                .collect::<String>()
                .into_bytes()
        };
        let mut s = Stream::new("m");
        let mut out = s.feed(&sse(&[
            json!({ "type": "message_start", "message": { "id": "msg_9", "usage": { "input_tokens": 5, "cache_read_input_tokens": 2 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hm" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "SIG" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "hello" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "ls", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"a\":1}" } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 7 } }),
            json!({ "type": "message_stop" }),
        ]));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        for needle in [
            "response.created",
            "response.reasoning_summary_text.delta",
            "response.output_text.delta",
            "response.function_call_arguments.done",
            "\"call_id\":\"toolu_1\"",
            "response.completed",
            "\"cached_tokens\":2",
            "\"input_tokens\":7",
            "\"output_tokens\":7",
        ] {
            assert!(text.contains(needle), "{needle} missing in {text}");
        }
        // The reasoning item the client sends back holds the thinking and its signature.
        let done: Vec<Value> = text
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str(d).ok())
            .collect();
        let reasoning = done
            .iter()
            .find(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == "reasoning")
            .unwrap();
        assert_eq!(
            unpack(reasoning["item"]["encrypted_content"].as_str().unwrap()),
            Some(("hm".into(), "SIG".into()))
        );
    }

    #[test]
    fn a_stream_cut_off_before_message_stop_is_a_failure_not_a_completed_response() {
        let mut s = Stream::new("m");
        let mut out =
            s.feed(b"data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\"}}\n\n");
        out.extend(s.feed(b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n"));
        out.extend(s.feed(b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"par\"}}\n\n"));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("event: response.failed") && text.contains("ended before it finished"),
            "{text}"
        );
        assert!(!text.contains("response.completed"), "{text}");
        assert!(s.finish().is_empty(), "nothing follows a failure");
    }

    #[test]
    fn a_whole_message_becomes_a_response() {
        let m = json!({ "id": "msg_1", "model": "m", "stop_reason": "end_turn", "usage": { "input_tokens": 3, "output_tokens": 2 },
            "content": [{ "type": "text", "text": "ok" }, { "type": "tool_use", "id": "t", "name": "ls", "input": { "a": 1 } }] });
        let r = message(&m);
        assert_eq!(r["status"], "completed");
        assert_eq!(r["output"][0]["content"][0]["text"], "ok");
        assert_eq!(r["output"][1]["arguments"], "{\"a\":1}");
        assert_eq!(r["usage"]["total_tokens"], 5);
    }
}
