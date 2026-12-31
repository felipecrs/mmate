//! OpenAI chat completions as a client speaks it -> Anthropic Messages, and the Anthropic reply back as a
//! chat completion. The other way round from [`chat`](super::chat), which is for chat providers: a client's
//! request for a chat provider is passed through as it is, and every other model is reached through this,
//! with Anthropic as the pivot (ADR 0037).

use super::chat::arguments_of;
use super::codex::push;
use serde_json::{Value, json};

/// Fields of a request that change cost, sampling or bookkeeping, not what is asked: left out, and logged.
const LEFT_OUT: [&str; 13] = [
    "frequency_penalty",
    "presence_penalty",
    "logit_bias",
    "seed",
    "user",
    "safety_identifier",
    "store",
    "metadata",
    "service_tier",
    "prediction",
    "verbosity",
    "web_search_options",
    "prompt_cache_retention",
];

/// Fields that are carried, or that say which session this is (`prompt_cache_key`, read by the router).
const CARRIED: [&str; 22] = [
    "model",
    "messages",
    "stream",
    "stream_options",
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "top_k",
    "stop",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "reasoning_effort",
    "response_format",
    "prompt_cache_key",
    "cache_control",
    // Each refused below when it asks for something.
    "n",
    "logprobs",
    "top_logprobs",
    "modalities",
    "audio",
];

fn leave_out(dropped: &mut Vec<&'static str>, what: &'static str) {
    if !dropped.contains(&what) {
        dropped.push(what);
    }
}

fn image(part: &Value, dropped: &mut Vec<&'static str>) -> Result<Value, String> {
    let url = part["image_url"]["url"]
        .as_str()
        .or(part["image_url"].as_str())
        .ok_or("an image_url part has no url")?;
    if !part["image_url"]["detail"].is_null() {
        leave_out(dropped, "image detail");
    }
    let Some(data) = url.strip_prefix("data:") else {
        return Ok(json!({ "type": "image", "source": { "type": "url", "url": url } }));
    };
    let (meta, data) = data.split_once(',').ok_or("a data: image has no data")?;
    let media = meta.split(';').next().unwrap_or_default();
    Ok(
        json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": data } }),
    )
}

/// The base64 of a `file_data` that holds a PDF.
pub(super) fn pdf_data(data: &str) -> Option<&str> {
    match data.strip_prefix("data:").and_then(|d| d.split_once(',')) {
        Some((meta, data)) => (meta.split(';').next() == Some("application/pdf")).then_some(data),
        // Bare base64: `JVBER` is how a PDF's `%PDF` starts.
        None => data.starts_with("JVBER").then_some(data),
    }
}

/// A `file` part as a `document`. Chat Completions takes PDFs only
/// ([file inputs](https://developers.openai.com/api/docs/guides/file-inputs)). Any other file, and a `file_id`,
/// whose file only OpenAI can read, leaves a note: the program sends it again with every turn, so a refusal would end
/// the conversation (ADR 0018).
fn file(part: &Value, dropped: &mut Vec<&'static str>) -> Value {
    let file = &part["file"];
    let data = file["file_data"].as_str().unwrap_or_default();
    let name = file["filename"].as_str().filter(|n| !n.is_empty());
    let Some(data) = pdf_data(data) else {
        leave_out(dropped, "files");
        let name = name.map_or(String::new(), |n| format!(" ({n})"));
        let note = format!("[a file was here{name}; it cannot be sent to this model]");
        return json!({ "type": "text", "text": note });
    };
    let mut block = json!({ "type": "document", "source": { "type": "base64", "media_type": "application/pdf", "data": data } });
    if let Some(name) = name {
        block["title"] = json!(name);
    }
    block
}

/// An `input_audio` part as a `document` of an `audio/` type, for `unfold_documents`: Gemini and Responses have a part
/// for it, and for Messages, which has none, it becomes a note.
fn audio(part: &Value) -> Result<Value, String> {
    let audio = &part["input_audio"];
    let (Some(data), Some(format)) = (audio["data"].as_str(), audio["format"].as_str()) else {
        return Err("an input_audio part has no data or format".into());
    };
    // `mp3` is no MIME type of its own.
    let subtype = if format == "mp3" { "mpeg" } else { format };
    Ok(
        json!({ "type": "document", "source": { "type": "base64", "media_type": format!("audio/{subtype}"), "data": data } }),
    )
}

/// JSON mode as an instruction: the Messages API has none without a schema.
pub(super) const JSON_MODE: &str = "Reply with one JSON object and nothing else.";

/// `block` with the `cache_control` marker the client put on `from`. A provider that takes none has it logged.
pub(super) fn marked(mut block: Value, from: &Value) -> Value {
    if !from["cache_control"].is_null() {
        block["cache_control"] = from["cache_control"].clone();
    }
    block
}

/// The blocks of a message's content: a string, or text, image, file and audio parts.
fn blocks(content: &Value, dropped: &mut Vec<&'static str>) -> Result<Vec<Value>, String> {
    let text = |t: &str| json!({ "type": "text", "text": t });
    match content {
        Value::Null => Ok(vec![]),
        // Anthropic refuses an empty text block.
        Value::String(s) => Ok(if s.is_empty() { vec![] } else { vec![text(s)] }),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p["type"].as_str().unwrap_or_default() {
                "text" => p["text"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .map(|t| Ok(marked(text(t), p))),
                "refusal" => p["refusal"].as_str().map(|t| Ok(marked(text(t), p))),
                "image_url" => Some(image(p, dropped).map(|b| marked(b, p))),
                "file" => Some(Ok(marked(file(p, dropped), p))),
                "input_audio" => Some(audio(p).map(|b| marked(b, p))),
                other => Some(Err(format!(
                    "a \"{other}\" content part cannot be sent to this model"
                ))),
            })
            .collect(),
        _ => Err("a message's content is neither text nor a list of parts".into()),
    }
}

/// One of the assistant's tool calls as a `tool_use` block.
fn tool_use(call: &Value) -> Result<Value, String> {
    let function = &call["function"];
    if function["name"].as_str().is_none() {
        return Err("only function tool calls are supported".into());
    }
    // Arguments a model got wrong are part of the conversation too.
    let input = super::object_input(&function["arguments"]);
    Ok(json!({ "type": "tool_use", "id": call["id"], "name": function["name"], "input": input }))
}

/// The `name` of a tool a chat request defines or names.
fn function_name(tool: &Value) -> Result<&str, String> {
    tool["function"]["name"]
        .as_str()
        .filter(|_| tool["type"] == "function")
        .ok_or_else(|| "only function tools are supported".into())
}

/// `tools` and `tool_choice` of the Anthropic request.
fn tools(body: &Value, out: &mut Value, dropped: &mut Vec<&'static str>) -> Result<(), String> {
    let mut tools = vec![];
    for tool in body["tools"].as_array().into_iter().flatten() {
        let name = function_name(tool)?;
        let function = &tool["function"];
        if function["strict"] == true {
            leave_out(dropped, "strict");
        }
        let mut schema = match &function["parameters"] {
            Value::Object(map) => Value::Object(map.clone()),
            _ => json!({ "properties": {} }),
        };
        if schema["type"].is_null() {
            schema["type"] = json!("object");
        }
        let mut t = json!({ "name": name, "input_schema": schema });
        if let Some(d) = function["description"].as_str() {
            t["description"] = json!(d);
        }
        tools.push(marked(marked(t, function), tool));
    }
    let choice = &body["tool_choice"];
    let mut choice = match (choice.as_str(), choice["type"].as_str()) {
        (Some("none"), _) => json!({ "type": "none" }),
        (Some("required"), _) => json!({ "type": "any" }),
        (Some("auto"), _) => json!({ "type": "auto" }),
        (_, Some("function")) => {
            json!({ "type": "tool", "name": function_name(&body["tool_choice"])? })
        }
        // Emulated: the other tools are not offered at all.
        (_, Some("allowed_tools")) => {
            let allowed = &body["tool_choice"]["allowed_tools"];
            let names = allowed["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .map(function_name)
                .collect::<Result<Vec<_>, _>>()?;
            tools.retain(|t| t["name"].as_str().is_some_and(|n| names.contains(&n)));
            json!({ "type": if allowed["mode"] == "required" { "any" } else { "auto" } })
        }
        _ if choice.is_null() => json!({ "type": "auto" }),
        _ => return Err("this tool_choice is not supported".into()),
    };
    if tools.is_empty() {
        return match choice["type"].as_str() {
            Some("any" | "tool") => Err("tool_choice asks for a tool, but there is none".into()),
            _ => Ok(()),
        };
    }
    if body["parallel_tool_calls"] == false && choice["type"] != "none" {
        choice["disable_parallel_tool_use"] = json!(true);
    }
    out["tools"] = Value::Array(tools);
    out["tool_choice"] = choice;
    Ok(())
}

/// An Anthropic request for a chat one, and the names of the fields it could not carry. An error is why
/// the request is refused: answering without what it asks for would change its meaning.
pub fn request(body: &Value) -> Result<(Value, Vec<&'static str>), String> {
    let mut dropped = vec![];
    for (key, value) in body.as_object().into_iter().flatten() {
        if value.is_null() || CARRIED.contains(&key.as_str()) {
            continue;
        }
        match LEFT_OUT.iter().find(|k| **k == key.as_str()) {
            Some(name) => leave_out(&mut dropped, name),
            None if key == "functions" || key == "function_call" => {
                return Err(format!(
                    "`{key}` is the old form of `tools`: send `tools` instead"
                ));
            }
            None => leave_out(&mut dropped, "unknown fields"),
        }
    }
    if body["n"].as_u64().is_some_and(|n| n > 1) {
        return Err("only one choice (`n`) is supported".into());
    }
    if body["logprobs"] == true || body["top_logprobs"].as_u64().is_some_and(|n| n > 0) {
        return Err("this model gives no log probabilities".into());
    }
    if !body["audio"].is_null()
        || body["modalities"]
            .as_array()
            .is_some_and(|m| m.iter().any(|m| m != "text"))
    {
        return Err("only text replies are supported".into());
    }
    // OpenAI's web search, run on its side. With no tool of the client's, the request is the search.
    if !body["web_search_options"].is_null() && body["tools"].as_array().is_none_or(Vec::is_empty) {
        return Err("`web_search_options` cannot be carried to this model, so it could only make the results up; use a model on a `chat` provider that searches".into());
    }

    let mut system: Vec<Value> = vec![];
    let mut messages: Vec<Value> = vec![];
    for m in body["messages"]
        .as_array()
        .ok_or("the request has no `messages`")?
    {
        if !m["name"].is_null() {
            leave_out(&mut dropped, "message name");
        }
        match m["role"].as_str().unwrap_or_default() {
            "system" | "developer" => {
                let said = blocks(&m["content"], &mut dropped)?;
                if said.iter().any(|b| b["type"] != "text") {
                    return Err("a system message takes text only".into());
                }
                system.extend(said);
            }
            "user" => push(&mut messages, "user", blocks(&m["content"], &mut dropped)?),
            "assistant" => {
                if !m["function_call"].is_null() {
                    return Err(
                        "`function_call` is the old form of `tool_calls`: send `tool_calls` instead"
                            .into(),
                    );
                }
                if !m["audio"].is_null() {
                    return Err("only text replies are supported".into());
                }
                // Reasoning a client sends back carries no signature, which Anthropic would need.
                if ["reasoning_content", "reasoning", "reasoning_details"]
                    .iter()
                    .any(|k| !m[k].is_null())
                {
                    leave_out(&mut dropped, "reasoning_content");
                }
                let mut said = blocks(&m["content"], &mut dropped)?;
                if let Some(refusal) = m["refusal"].as_str() {
                    said.push(json!({ "type": "text", "text": refusal }));
                }
                for call in m["tool_calls"].as_array().into_iter().flatten() {
                    said.push(tool_use(call)?);
                }
                push(&mut messages, "assistant", said);
            }
            "tool" => {
                let content = match &m["content"] {
                    Value::String(s) => json!(s),
                    other => Value::Array(blocks(other, &mut dropped)?),
                };
                push(
                    &mut messages,
                    "user",
                    vec![
                        json!({ "type": "tool_result", "tool_use_id": m["tool_call_id"], "content": content }),
                    ],
                );
            }
            other => return Err(format!("messages of role \"{other}\" are not supported")),
        }
        // Some clients (LiteLLM) mark the message, not a part of it: that is its last block.
        if !m["cache_control"].is_null() {
            let block = if matches!(m["role"].as_str(), Some("system" | "developer")) {
                system.last_mut()
            } else {
                messages
                    .last_mut()
                    .and_then(|m| m["content"].as_array_mut()?.last_mut())
            };
            if let Some(block) = block {
                block["cache_control"] = m["cache_control"].clone();
            }
        }
    }

    let max = [&body["max_completion_tokens"], &body["max_tokens"]]
        .into_iter()
        .find_map(Value::as_u64);
    // The Messages API needs a limit.
    let mut out = json!({ "messages": messages, "max_tokens": max.unwrap_or(32000) });
    for k in ["temperature", "top_p", "top_k", "cache_control"] {
        if !body[k].is_null() {
            out[k] = body[k].clone();
        }
    }
    match &body["stop"] {
        Value::String(s) => out["stop_sequences"] = json!([s]),
        Value::Array(a) => out["stop_sequences"] = json!(a),
        _ => {}
    }
    // The client's effort becomes the Claude-style one, which the model's own setup maps onward.
    if let Some(e) = body["reasoning_effort"].as_str() {
        out["output_config"]["effort"] = json!(match e {
            "minimal" => "low",
            "none" => "off",
            other => other,
        });
    }
    let format = &body["response_format"];
    let asked = &format["json_schema"];
    if asked["strict"] == true {
        leave_out(&mut dropped, "strict");
    }
    match format["type"].as_str() {
        None | Some("text") => {}
        Some("json_schema") if !asked["schema"].is_null() => {
            let mut schema = asked["schema"].clone();
            // The Messages API has no field for the description: it goes in the schema, which the model reads.
            if let Some(d) = asked["description"].as_str() {
                if schema.is_object() && schema["description"].is_null() {
                    schema["description"] = json!(d);
                } else {
                    leave_out(&mut dropped, "description");
                }
            }
            out["output_config"]["format"] = json!({ "type": "json_schema", "schema": schema });
        }
        // Emulated.
        Some("json_object" | "json_schema") => {
            let mut text = JSON_MODE.to_string();
            if let Some(d) = asked["description"].as_str() {
                text = format!("{text} {d}");
            }
            system.push(json!({ "type": "text", "text": text }));
        }
        Some(other) => return Err(format!("response_format \"{other}\" is not supported")),
    }
    if !system.is_empty() {
        out["system"] = Value::Array(system);
    }
    tools(body, &mut out, &mut dropped)?;
    Ok((out, dropped))
}

fn finish_reason(stop: Option<&str>) -> &'static str {
    match stop {
        Some("tool_use") => "tool_calls",
        Some("max_tokens" | "model_context_window_exceeded") => "length",
        Some("refusal") => "content_filter",
        _ => "stop",
    }
}

fn usage(u: &Value) -> Value {
    let cached = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
    let written = u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
    let input = u["input_tokens"].as_u64().unwrap_or(0) + cached + written;
    let output = u["output_tokens"].as_u64().unwrap_or(0);
    json!({ "prompt_tokens": input, "completion_tokens": output, "total_tokens": input + output,
        "prompt_tokens_details": { "cached_tokens": cached, "cache_write_tokens": written } })
}

fn completion_id(message_id: &Value) -> String {
    format!(
        "chatcmpl-{}",
        message_id
            .as_str()
            .unwrap_or("0")
            .trim_start_matches("msg_")
    )
}

/// The chat completion for a finished Anthropic message. `created` is in seconds.
pub fn message(m: &Value, model: &str, created: u64) -> Value {
    let (mut text, mut thinking, mut calls) = (String::new(), String::new(), vec![]);
    for b in m["content"].as_array().into_iter().flatten() {
        match b["type"].as_str().unwrap_or_default() {
            "text" => text.push_str(b["text"].as_str().unwrap_or_default()),
            "thinking" => thinking.push_str(b["thinking"].as_str().unwrap_or_default()),
            "tool_use" => calls.push(json!({ "id": b["id"], "type": "function",
                "function": { "name": b["name"], "arguments": arguments_of(&b["input"]) } })),
            _ => {}
        }
    }
    let content = if text.is_empty() && !calls.is_empty() {
        Value::Null
    } else {
        json!(text)
    };
    let mut reply = json!({ "role": "assistant", "content": content, "refusal": null });
    if !thinking.is_empty() {
        reply["reasoning_content"] = json!(thinking);
    }
    if !calls.is_empty() {
        reply["tool_calls"] = Value::Array(calls);
    }
    json!({ "id": completion_id(&m["id"]), "object": "chat.completion", "created": created, "model": model,
        "choices": [{ "index": 0, "message": reply, "logprobs": null,
            "finish_reason": finish_reason(m["stop_reason"].as_str()) }],
        "usage": usage(&m["usage"]) })
}

/// Anthropic SSE in, chat completion chunks out.
pub struct Stream {
    buffer: Vec<u8>,
    model: String,
    created: u64,
    id: String,
    /// `stream_options.include_usage`: a last chunk carries the usage.
    include_usage: bool,
    /// The tool calls so far, in chat's order: the Anthropic block of each, and whether it has arguments.
    calls: Vec<(u64, bool)>,
    usage: Value,
    stop: Option<String>,
    done: bool,
}

impl Stream {
    pub fn new(model: &str, created: u64, include_usage: bool) -> Stream {
        Stream {
            buffer: vec![],
            model: model.into(),
            created,
            id: "chatcmpl-0".into(),
            include_usage,
            calls: vec![],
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

    /// The stream ended. One that stopped before `message_stop` was cut off: the client is told it failed,
    /// not that half an answer is complete.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = vec![];
        if !self.done {
            self.fail(&mut out, "the model's stream ended before it finished");
        }
        out
    }

    fn write(out: &mut Vec<u8>, data: &Value) {
        out.extend(format!("data: {data}\n\n").as_bytes());
    }

    fn chunk(&self, choices: Value) -> Value {
        let mut chunk = json!({ "id": self.id, "object": "chat.completion.chunk", "created": self.created,
            "model": self.model, "choices": choices });
        if self.include_usage {
            chunk["usage"] = Value::Null;
        }
        chunk
    }

    fn delta(&self, out: &mut Vec<u8>, delta: Value, finish: Option<&str>) {
        let choices =
            json!([{ "index": 0, "delta": delta, "logprobs": null, "finish_reason": finish }]);
        Self::write(out, &self.chunk(choices));
    }

    fn fail(&mut self, out: &mut Vec<u8>, message: &str) {
        self.done = true;
        Self::write(
            out,
            &json!({ "error": { "message": message, "type": "server_error", "code": null } }),
        );
    }

    fn event(&mut self, v: &Value, out: &mut Vec<u8>) {
        if self.done {
            return;
        }
        match v["type"].as_str().unwrap_or_default() {
            "message_start" => {
                self.id = completion_id(&v["message"]["id"]);
                self.usage = v["message"]["usage"].clone();
                self.delta(out, json!({ "role": "assistant", "content": "" }), None);
            }
            "content_block_start" if v["content_block"]["type"] == "tool_use" => {
                let b = &v["content_block"];
                let index = self.calls.len();
                self.calls
                    .push((v["index"].as_u64().unwrap_or_default(), false));
                let call = json!({ "index": index, "id": b["id"], "type": "function",
                    "function": { "name": b["name"], "arguments": "" } });
                self.delta(out, json!({ "tool_calls": [call] }), None);
            }
            "content_block_delta" => self.block_delta(v, out),
            "content_block_stop" => {
                // A call with no arguments streams none, and "" is not JSON.
                if let Some(index) = self.call_of(v)
                    && !self.calls[index].1
                {
                    self.arguments(out, index, "{}");
                }
            }
            "message_delta" => {
                self.stop = v["delta"]["stop_reason"].as_str().map(String::from);
                for (k, n) in v["usage"].as_object().into_iter().flatten() {
                    if n.is_u64() {
                        self.usage[k] = n.clone();
                    }
                }
            }
            "message_stop" => {
                self.done = true;
                self.delta(out, json!({}), Some(finish_reason(self.stop.as_deref())));
                if self.include_usage {
                    let mut chunk = self.chunk(json!([]));
                    chunk["usage"] = usage(&self.usage);
                    Self::write(out, &chunk);
                }
                out.extend(b"data: [DONE]\n\n");
            }
            "error" => self.fail(
                out,
                v["error"]["message"].as_str().unwrap_or("the model failed"),
            ),
            _ => {}
        }
    }

    fn call_of(&self, v: &Value) -> Option<usize> {
        let block = v["index"].as_u64()?;
        self.calls.iter().position(|c| c.0 == block)
    }

    fn arguments(&mut self, out: &mut Vec<u8>, index: usize, text: &str) {
        self.calls[index].1 = true;
        let call = json!({ "index": index, "function": { "arguments": text } });
        self.delta(out, json!({ "tool_calls": [call] }), None);
    }

    fn block_delta(&mut self, v: &Value, out: &mut Vec<u8>) {
        let d = &v["delta"];
        let text = |key: &str| d[key].as_str().filter(|t| !t.is_empty());
        match d["type"].as_str().unwrap_or_default() {
            "text_delta" => {
                if let Some(t) = text("text") {
                    self.delta(out, json!({ "content": t }), None);
                }
            }
            "thinking_delta" => {
                if let Some(t) = text("thinking") {
                    self.delta(out, json!({ "reasoning_content": t }), None);
                }
            }
            "input_json_delta" => {
                if let (Some(t), Some(index)) = (text("partial_json"), self.call_of(v)) {
                    self.arguments(out, index, t);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_conversation_with_tools_and_images_becomes_an_anthropic_request() {
        let body = json!({ "model": "m", "max_completion_tokens": 100, "stop": "END", "reasoning_effort": "minimal",
            "parallel_tool_calls": false, "seed": 1, "made_up": true, "temperature": null,
            "tools": [{ "type": "function", "function": { "name": "ls", "strict": true, "parameters": { "properties": {} } } }],
            "messages": [
                { "role": "system", "content": "be brief" },
                { "role": "developer", "content": [{ "type": "text", "text": "dev note" }] },
                { "role": "user", "content": [{ "type": "text", "text": "hi" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AA", "detail": "low" } }] },
                { "role": "assistant", "content": null, "reasoning_content": "hm", "tool_calls": [
                    { "id": "c1", "type": "function", "function": { "name": "ls", "arguments": "{\"p\":\".\"}" } },
                    { "id": "c2", "type": "function", "function": { "name": "ls", "arguments": "{oops" } },
                    { "id": "c3", "type": "function", "function": { "name": "ls", "arguments": { "p": ".." } } }] },
                { "role": "tool", "tool_call_id": "c1", "content": "a.txt" },
                { "role": "tool", "tool_call_id": "c2", "content": [{ "type": "text", "text": "no" }] },
                { "role": "user", "content": "and?" } ] });
        let (r, dropped) = request(&body).unwrap();
        assert_eq!(
            (&r["system"][0]["text"], &r["system"][1]["text"]),
            (&json!("be brief"), &json!("dev note"))
        );
        assert_eq!(r["max_tokens"], 100);
        assert_eq!(r["stop_sequences"], json!(["END"]));
        assert_eq!(r["output_config"]["effort"], "low");
        assert!(r.get("temperature").is_none());
        assert_eq!(
            r["tools"],
            json!([{ "name": "ls", "input_schema": { "type": "object", "properties": {} } }])
        );
        assert_eq!(
            r["tool_choice"],
            json!({ "type": "auto", "disable_parallel_tool_use": true })
        );
        let roles: Vec<&str> = r["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        assert_eq!(
            r["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert_eq!(r["messages"][1]["content"][0]["input"]["p"], ".");
        assert_eq!(
            r["messages"][1]["content"][1]["input"]["invalid_arguments"],
            "{oops"
        );
        assert_eq!(r["messages"][1]["content"][2]["input"]["p"], "..");
        // Both results and the next words are one user message, results first.
        let after = &r["messages"][2]["content"];
        assert_eq!(after[0]["tool_use_id"], "c1");
        assert_eq!(after[1]["content"][0]["text"], "no");
        assert_eq!(after[2]["text"], "and?");
        for name in [
            "seed",
            "unknown fields",
            "strict",
            "image detail",
            "reasoning_content",
        ] {
            assert!(dropped.contains(&name), "{name} missing in {dropped:?}");
        }
    }

    #[test]
    fn a_response_format_and_a_tool_choice_are_carried_or_emulated() {
        let ask = |extra: Value| {
            let mut body = json!({ "messages": [{ "role": "user", "content": "hi" }],
                "tools": [{ "type": "function", "function": { "name": "a" } }, { "type": "function", "function": { "name": "b" } }] });
            for (k, v) in extra.as_object().unwrap() {
                body[k] = v.clone();
            }
            request(&body)
        };
        let (r, _) = ask(json!({ "response_format": { "type": "json_schema", "json_schema": { "name": "n", "schema": { "type": "object" } } },
            "tool_choice": { "type": "function", "function": { "name": "b" } } }))
        .unwrap();
        assert_eq!(
            r["output_config"]["format"],
            json!({ "type": "json_schema", "schema": { "type": "object" } })
        );
        assert_eq!(r["tool_choice"], json!({ "type": "tool", "name": "b" }));
        let (r, _) = ask(json!({ "response_format": { "type": "json_object" },
            "tool_choice": { "type": "allowed_tools", "allowed_tools": { "mode": "required", "tools": [{ "type": "function", "function": { "name": "b" } }] } } }))
        .unwrap();
        assert!(r["system"][0]["text"].as_str().unwrap().contains("JSON"));
        assert_eq!(r["tool_choice"]["type"], "any");
        assert_eq!(r["tools"].as_array().unwrap().len(), 1);
        // Without a schema, the description is all that says what shape is wanted.
        let (r, dropped) = ask(json!({ "response_format": { "type": "json_schema",
            "json_schema": { "name": "n", "description": "a list of cities", "strict": true } } }))
        .unwrap();
        assert!(
            r["system"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("a list of cities")
        );
        assert_eq!(dropped, ["strict"]);
    }

    #[test]
    fn markers_and_descriptions_are_carried_and_strict_is_named() {
        let cache = json!({ "type": "ephemeral" });
        let body = json!({ "messages": [{ "role": "system", "content": [{ "type": "text", "text": "s", "cache_control": cache }] },
            { "role": "user", "content": [{ "type": "text", "text": "hi", "cache_control": cache }] }],
            "tools": [{ "type": "function", "function": { "name": "a" }, "cache_control": cache }],
            "response_format": { "type": "json_schema", "json_schema": { "name": "n", "description": "d", "strict": true, "schema": { "type": "object" } } } });
        let (r, dropped) = request(&body).unwrap();
        assert_eq!(r["system"][0]["cache_control"], cache);
        assert_eq!(r["messages"][0]["content"][0]["cache_control"], cache);
        assert_eq!(r["tools"][0]["cache_control"], cache);
        assert_eq!(r["output_config"]["format"]["schema"]["description"], "d");
        assert_eq!(dropped, ["strict"]);
        // A schema that describes itself keeps its own words, and the other is named as left out.
        let (r, dropped) = request(&json!({ "messages": [{ "role": "user", "content": "hi" }], "response_format": { "type": "json_schema",
            "json_schema": { "name": "n", "description": "d", "schema": { "type": "object", "description": "own" } } } }))
        .unwrap();
        assert_eq!(r["output_config"]["format"]["schema"]["description"], "own");
        assert_eq!(dropped, ["description"]);
    }

    #[test]
    fn web_search_options_beside_a_tool_of_the_clients_is_left_out() {
        let (_, dropped) = request(&json!({ "messages": [{ "role": "user", "content": "hi" }],
            "web_search_options": {}, "tools": [{ "type": "function", "function": { "name": "a" } }] }))
        .unwrap();
        assert_eq!(dropped, ["web_search_options"]);
    }

    #[test]
    fn what_would_change_the_meaning_is_refused() {
        let user = json!([{ "role": "user", "content": "hi" }]);
        for (extra, why) in [
            (json!({ "n": 2 }), "one choice"),
            (json!({ "logprobs": true }), "log probabilities"),
            (json!({ "functions": [] }), "send `tools`"),
            (json!({ "modalities": ["text", "audio"] }), "text replies"),
            (json!({ "web_search_options": {} }), "make the results up"),
            (json!({ "tools": [{ "type": "custom" }] }), "function tools"),
            (json!({ "tool_choice": "required" }), "there is none"),
            (
                json!({ "messages": [{ "role": "user", "content": [{ "type": "input_audio" }] }] }),
                "input_audio",
            ),
            (
                json!({ "messages": [{ "role": "system", "content": [{ "type": "image_url", "image_url": { "url": "http://x/y.png" } }] }] }),
                "text only",
            ),
            (
                json!({ "messages": [{ "role": "assistant", "function_call": { "name": "a" } }] }),
                "send `tool_calls`",
            ),
        ] {
            let mut body = json!({ "messages": user });
            for (k, v) in extra.as_object().unwrap() {
                body[k] = v.clone();
            }
            let error = request(&body).unwrap_err();
            assert!(error.contains(why), "{why}: {error}");
        }
    }

    #[test]
    fn a_whole_message_becomes_a_chat_completion() {
        let m = json!({ "id": "msg_1", "stop_reason": "tool_use", "usage": { "input_tokens": 3, "cache_read_input_tokens": 4, "output_tokens": 2 },
            "content": [{ "type": "thinking", "thinking": "hm" }, { "type": "tool_use", "id": "t", "name": "ls", "input": { "a": 1 } }] });
        let r = message(&m, "handle", 7);
        assert_eq!(
            (r["id"].as_str(), &r["model"]),
            (Some("chatcmpl-1"), &json!("handle"))
        );
        let choice = &r["choices"][0];
        assert_eq!(choice["finish_reason"], "tool_calls");
        assert_eq!(choice["message"]["content"], Value::Null);
        assert_eq!(choice["message"]["reasoning_content"], "hm");
        assert_eq!(
            choice["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"a\":1}"
        );
        assert_eq!(r["usage"]["prompt_tokens"], 7);
        assert_eq!(r["usage"]["total_tokens"], 9);
        assert_eq!(r["usage"]["prompt_tokens_details"]["cached_tokens"], 4);
    }

    fn sse(events: &[Value]) -> Vec<u8> {
        events
            .iter()
            .map(|e| format!("event: x\ndata: {e}\n\n"))
            .collect::<String>()
            .into_bytes()
    }

    fn chunks(out: &[u8]) -> Vec<Value> {
        String::from_utf8_lossy(out)
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str(d).ok())
            .collect()
    }

    #[test]
    fn an_anthropic_stream_becomes_chat_chunks() {
        let mut s = Stream::new("m", 1, true);
        let mut out = s.feed(&sse(&[
            json!({ "type": "message_start", "message": { "id": "msg_9", "usage": { "input_tokens": 5 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "hello" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "t1", "name": "ls", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"a\":1}" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "t2", "name": "now", "input": {} } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 7 } }),
            json!({ "type": "message_stop" }),
        ]));
        out.extend(s.finish());
        assert!(out.ends_with(b"data: [DONE]\n\n"));
        let all = chunks(&out);
        assert!(all.iter().all(|c| c["id"] == "chatcmpl-9"));
        assert_eq!(all[0]["choices"][0]["delta"]["role"], "assistant");
        let joined = |index: usize| -> String {
            all.iter()
                .flat_map(|c| c["choices"][0]["delta"]["tool_calls"].as_array().cloned())
                .flatten()
                .filter(|c| c["index"] == index)
                .filter_map(|c| c["function"]["arguments"].as_str().map(String::from))
                .collect()
        };
        assert_eq!((joined(0), joined(1)), ("{\"a\":1}".into(), "{}".into()));
        let last = &all[all.len() - 2];
        assert_eq!(last["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(all[all.len() - 1]["usage"]["total_tokens"], 12);
    }

    #[test]
    fn a_whole_reply_keeps_arguments_that_are_not_json_as_they_are() {
        let m = json!({ "content": [{ "type": "tool_use", "id": "t", "name": "ls", "input": "{\"a\"" }] });
        let reply = message(&m, "m", 1);
        let call = &reply["choices"][0]["message"]["tool_calls"][0];
        assert_eq!(call["function"]["arguments"], "{\"a\"");
    }

    #[test]
    fn a_pdf_part_is_carried_and_any_other_file_leaves_a_note() {
        let parts = |file: Value| json!({ "messages": [{ "role": "user", "content": [{ "type": "file", "file": file }] }] });
        for data in ["data:application/pdf;base64,JVBERi0x", "JVBERi0x"] {
            let (r, dropped) =
                request(&parts(json!({ "filename": "a.pdf", "file_data": data }))).unwrap();
            assert_eq!(
                r["messages"][0]["content"][0],
                json!({ "type": "document", "title": "a.pdf", "source": { "type": "base64", "media_type": "application/pdf", "data": "JVBERi0x" } })
            );
            assert!(dropped.is_empty());
        }
        for file in [
            json!({ "file_id": "file-1" }),
            json!({ "filename": "a.txt", "file_data": "data:text/plain;base64,aGk=" }),
            json!({ "file_data": "aGk=" }),
        ] {
            let (r, dropped) = request(&parts(file)).unwrap();
            let text = r["messages"][0]["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("cannot be sent"), "{text}");
            assert_eq!(dropped, ["files"]);
        }
    }

    #[test]
    fn a_stream_cut_off_is_an_error_and_not_a_finished_answer() {
        let mut s = Stream::new("m", 1, false);
        let mut out = s.feed(&sse(&[
            json!({ "type": "message_start", "message": { "id": "msg_1" } }),
        ]));
        out.extend(s.finish());
        let all = chunks(&out);
        assert!(
            all.last().unwrap()["error"]["message"]
                .as_str()
                .unwrap()
                .contains("ended before it finished")
        );
        assert!(!String::from_utf8_lossy(&out).contains("[DONE]"));
        assert!(all[0].get("usage").is_none());
    }
}
