//! Anthropic Messages <-> OpenAI Responses (`/responses`), for models that only speak that API, the
//! ChatGPT subscription's Codex backend among them. The request is rebuilt; the reply stream is turned
//! into chat-completions chunks and finished by the chat translator, which already knows how to emit
//! Anthropic blocks, tool calls and the held tail for the safeguard review.

use serde_json::{Value, json};

use super::chat;

/// Marks a thinking block's signature as an encrypted reasoning item: `rs:<item id>:<encrypted content>`.
/// Claude Code sends thinking blocks back unchanged, which is how the item reaches the next request
/// (the backend keeps nothing: `store` is false).
pub(super) const SIGNED: &str = "rs:";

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

/// An image, or a document's file, as a content part. Audio goes as
/// [`input_audio`](https://developers.openai.com/api/docs/guides/audio-understanding).
fn media_part(block: &Value) -> Option<Value> {
    let src = &block["source"];
    let kind = src["type"].as_str()?;
    let url = match kind {
        "base64" => format!(
            "data:{};base64,{}",
            src["media_type"].as_str()?,
            src["data"].as_str()?
        ),
        "url" => src["url"].as_str()?.to_string(),
        _ => return None,
    };
    Some(match (block["type"].as_str(), kind) {
        (Some("document"), "url") => json!({ "type": "input_file", "file_url": url }),
        _ if super::is_audio(block) => json!({ "type": "input_audio", "audio_url": url }),
        (Some("document"), _) => {
            json!({ "type": "input_file", "filename": super::filename(block), "file_data": url })
        }
        _ => json!({ "type": "input_image", "image_url": url }),
    })
}

/// Responses request for an Anthropic one. Always streams: the ChatGPT backend does not answer otherwise,
/// and a non-streaming caller gets the finished message assembled from the stream's last event.
/// The reasoning effort is the caller's to set (`reasoning.effort`).
pub fn request(body: &Value, model: &str) -> Value {
    let mut input: Vec<Value> = vec![];
    for m in body["messages"].as_array().into_iter().flatten() {
        let assistant = m["role"] == "assistant";
        let Some(blocks) = m["content"].as_array() else {
            let text = text_of(&m["content"]);
            if !text.is_empty() {
                input.push(message(assistant, vec![text_part(assistant, &text)]));
            }
            continue;
        };
        let mut parts: Vec<Value> = vec![];
        // A message splits where a tool call or result interrupts it, so the order is kept.
        let flush = |parts: &mut Vec<Value>, input: &mut Vec<Value>| {
            if !parts.is_empty() {
                input.push(message(assistant, std::mem::take(parts)));
            }
        };
        for b in blocks {
            match b["type"].as_str().unwrap_or("") {
                "text" => parts.push(text_part(assistant, b["text"].as_str().unwrap_or(""))),
                "image" | "document" if !assistant => parts.extend(media_part(b)),
                "thinking" => {
                    if let Some((id, enc)) = b["signature"]
                        .as_str()
                        .and_then(|s| s.strip_prefix(SIGNED))
                        .and_then(|s| s.split_once(':'))
                    {
                        flush(&mut parts, &mut input);
                        input.push(json!({ "type": "reasoning", "id": id, "encrypted_content": enc, "summary": [] }));
                    }
                }
                "tool_use" => {
                    flush(&mut parts, &mut input);
                    input.push(json!({ "type": "function_call", "call_id": b["id"], "name": b["name"], "arguments": b["input"].to_string() }));
                }
                "tool_result" => {
                    flush(&mut parts, &mut input);
                    let mut output = text_of(&b["content"]);
                    if b["is_error"] == true && !output.starts_with("Error") {
                        output = format!("Error: {output}");
                    }
                    input.push(json!({ "type": "function_call_output", "call_id": b["tool_use_id"], "output": output }));
                    // The output takes text only: its images and files follow as a user message.
                    let media: Vec<Value> = b["content"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|p| super::is_media(p))
                        .filter_map(media_part)
                        .collect();
                    if !media.is_empty() {
                        let file = media.iter().any(|p| p["type"] == "input_file");
                        let (article, what) = if file { ("a", "file") } else { ("an", "image") };
                        if let Some(last) = input.iter_mut().next_back()
                            && last["output"] == ""
                        {
                            last["output"] = json!(format!(
                                "(the result is {article} {what}, in the next message)"
                            ));
                        }
                        let what = if file { "File" } else { "Image" };
                        let mut parts = vec![text_part(
                            false,
                            &format!("{what} from the tool result above:"),
                        )];
                        parts.extend(media);
                        input.push(message(false, parts));
                    }
                }
                _ => {}
            }
        }
        flush(&mut parts, &mut input);
    }
    let mut out = json!({
        "model": model,
        "instructions": text_of(&body["system"]),
        "input": input,
        "stream": true,
        // The backend keeps nothing; reasoning comes back encrypted so the next turn can carry it.
        "store": false,
        "include": ["reasoning.encrypted_content"],
        "reasoning": { "summary": "auto" },
        "parallel_tool_calls": body["tool_choice"]["disable_parallel_tool_use"] != true,
    });
    if !body["max_tokens"].is_null() {
        out["max_output_tokens"] = body["max_tokens"].clone();
    }
    let format = &body["output_config"]["format"];
    if format["type"] == "json_schema" {
        out["text"] = json!({ "format": { "type": "json_schema", "name": "reply", "schema": format["schema"], "strict": false } });
    }
    let tools: Vec<Value> = super::client_tools(body)
        .map(|t| json!({ "type": "function", "name": t["name"], "description": t["description"], "parameters": t["input_schema"], "strict": false }))
        .collect();
    if !tools.is_empty() {
        out["tools"] = Value::Array(tools);
        let choice = match body["tool_choice"]["type"].as_str() {
            Some("any") => Some(json!("required")),
            Some("none") => Some(json!("none")),
            Some("tool") => {
                Some(json!({ "type": "function", "name": body["tool_choice"]["name"] }))
            }
            Some("auto") => Some(json!("auto")),
            _ => None,
        };
        if let Some(c) = choice {
            out["tool_choice"] = c;
        }
    }
    out
}

fn text_part(assistant: bool, text: &str) -> Value {
    json!({ "type": if assistant { "output_text" } else { "input_text" }, "text": text })
}

fn message(assistant: bool, content: Vec<Value>) -> Value {
    json!({ "type": "message", "role": if assistant { "assistant" } else { "user" }, "content": content })
}

fn signature(item: &Value) -> Option<String> {
    let enc = item["encrypted_content"]
        .as_str()
        .filter(|e| !e.is_empty())?;
    Some(format!(
        "{SIGNED}{}:{enc}",
        item["id"].as_str().unwrap_or_default()
    ))
}

fn usage(u: &Value) -> Value {
    json!({ "prompt_tokens": u["input_tokens"], "completion_tokens": u["output_tokens"],
        "prompt_tokens_details": { "cached_tokens": u["input_tokens_details"]["cached_tokens"],
            "cache_write_tokens": u["input_tokens_details"]["cache_write_tokens"] } })
}

/// The chat `finish_reason` of a Responses object.
pub fn finish(response: &Value) -> &'static str {
    let calls = response["output"]
        .as_array()
        .is_some_and(|o| o.iter().any(|i| i["type"] == "function_call"));
    // A cut-off reply says so even when it holds a call, whose arguments may be cut too.
    if response["incomplete_details"]["reason"] == "max_output_tokens" {
        "length"
    } else if response["incomplete_details"]["reason"] == "content_filter" {
        "content_filter"
    } else if calls {
        "tool_calls"
    } else if response["status"] == "incomplete" {
        "incomplete"
    } else {
        "stop"
    }
}

/// The Anthropic message for a finished Responses object (the `response` of `response.completed`).
pub fn response(r: &Value, model: &str) -> Value {
    let mut content = vec![];
    for item in r["output"].as_array().into_iter().flatten() {
        match item["type"].as_str().unwrap_or("") {
            "reasoning" => {
                let text: Vec<&str> = item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s["text"].as_str())
                    .collect();
                let sig = signature(item);
                if !text.is_empty() || sig.is_some() {
                    content.push(json!({ "type": "thinking", "thinking": text.join("\n\n"), "signature": sig.unwrap_or_default() }));
                }
            }
            "message" => {
                for part in item["content"].as_array().into_iter().flatten() {
                    if let Some(t) = part["text"].as_str().filter(|t| !t.is_empty()) {
                        content.push(json!({ "type": "text", "text": t }));
                    }
                }
            }
            "function_call" => {
                let input = chat::input_of(&item["arguments"]);
                content.push(json!({ "type": "tool_use", "id": item["call_id"], "name": item["name"], "input": input }));
            }
            _ => {}
        }
    }
    let stop = match finish(r) {
        "tool_calls" => "tool_use",
        "length" => "max_tokens",
        "content_filter" => "refusal",
        _ => "end_turn",
    };
    json!({ "id": format!("msg_{}", r["id"].as_str().unwrap_or("0").trim_start_matches("resp_")), "type": "message", "role": "assistant",
        "model": model, "content": content, "stop_reason": stop, "stop_sequence": null,
        "usage": chat::usage(&usage(&r["usage"])) })
}

/// The `response` object of the last `response.completed` (or `.incomplete`) event of a whole SSE body.
pub fn completed(sse: &str) -> Result<Value, Value> {
    let mut found = None;
    let mut items = vec![];
    for data in sse.lines().filter_map(|l| l.strip_prefix("data:")) {
        let Ok(v) = serde_json::from_str::<Value>(data.trim()) else {
            continue;
        };
        match v["type"].as_str() {
            Some("response.output_item.done") => items.push(v["item"].clone()),
            Some("response.completed" | "response.incomplete") => {
                found = Some(v["response"].clone())
            }
            Some("response.failed" | "error") => return Err(failure(&v)),
            _ => {}
        }
    }
    let mut response = found.ok_or_else(|| json!({ "type": "error", "error": { "type": "api_error", "message": "the stream ended without a response" } }))?;
    // The ChatGPT backend (`codex/` models) may end with no `output`: Codex, too, reads the items one by one.
    if let Some(fields) = response.as_object_mut()
        && fields
            .get("output")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
    {
        fields.insert("output".into(), json!(items));
    }
    Ok(response)
}

fn failure(v: &Value) -> Value {
    let e = if v["type"] == "error" {
        &v["error"]
    } else {
        &v["response"]["error"]
    };
    let message = e["message"]
        .as_str()
        .or(v["message"].as_str())
        .unwrap_or("the model failed");
    json!({ "type": "error", "error": { "type": "api_error", "message": message } })
}

/// Responses SSE in, Anthropic SSE out.
pub struct Stream {
    chat: chat::Stream,
    buffer: Vec<u8>,
    /// Item ids of the tool calls so far: a call's chat index is its place here.
    calls: Vec<String>,
    /// The response's own id, for the message's and for those of calls made from its text.
    id: Option<String>,
    failed: bool,
}

impl Stream {
    pub fn new(model: &str, hold_tail: bool) -> Stream {
        Stream {
            chat: chat::Stream::new(model, hold_tail),
            buffer: vec![],
            calls: vec![],
            id: None,
            failed: false,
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

    /// Hands the chat translator one chunk: `delta` and `finish`, with `usage` at the end.
    fn chunk(
        &mut self,
        out: &mut Vec<u8>,
        delta: Value,
        finish: Option<&str>,
        usage: Option<Value>,
    ) {
        let id = self.id.as_deref().unwrap_or("resp");
        let mut c = json!({ "id": id, "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] });
        if let Some(u) = usage {
            c["usage"] = u;
        }
        out.extend(self.chat.feed(format!("data: {c}\n").as_bytes()));
    }

    fn event(&mut self, v: &Value, out: &mut Vec<u8>) {
        if self.failed {
            return;
        }
        match v["type"].as_str().unwrap_or("") {
            "response.created" => {
                let id = v["response"]["id"].as_str();
                self.id = id.map(|i| i.trim_start_matches("resp_").to_string());
            }
            "response.reasoning_summary_text.delta" => {
                self.chunk(out, json!({ "reasoning_content": v["delta"] }), None, None)
            }
            "response.reasoning_summary_part.added" => {
                // Summary parts after the first are separate paragraphs.
                if v["summary_index"].as_u64().unwrap_or(0) > 0 {
                    self.chunk(out, json!({ "reasoning_content": "\n\n" }), None, None);
                }
            }
            "response.output_text.delta" => {
                self.chunk(out, json!({ "content": v["delta"] }), None, None)
            }
            "response.refusal.delta" => {
                self.chunk(out, json!({ "content": v["delta"] }), None, None)
            }
            "response.output_item.added" if v["item"]["type"] == "function_call" => {
                let n = self.calls.len();
                self.calls
                    .push(v["item"]["id"].as_str().unwrap_or_default().to_string());
                let delta = json!({ "tool_calls": [{ "index": n, "id": v["item"]["call_id"], "function": { "name": v["item"]["name"], "arguments": "" } }] });
                self.chunk(out, delta, None, None);
            }
            "response.function_call_arguments.delta" => {
                if let Some(n) = self.calls.iter().position(|id| v["item_id"] == id.as_str()) {
                    self.chunk(out, json!({ "tool_calls": [{ "index": n, "function": { "arguments": v["delta"] } }] }), None, None);
                }
            }
            "response.output_item.done" if v["item"]["type"] == "reasoning" => {
                if let Some(sig) = signature(&v["item"]) {
                    self.chunk(out, json!({ "reasoning_signature": sig }), None, None);
                }
            }
            "response.completed" | "response.incomplete" => {
                let r = &v["response"];
                self.chunk(out, json!({}), Some(finish(r)), Some(usage(&r["usage"])));
                out.extend(self.chat.feed(b"data: [DONE]\n"));
            }
            "response.failed" | "error" => {
                self.failed = true;
                let e = failure(v);
                out.extend(format!("event: error\ndata: {e}\n\n").as_bytes());
            }
            _ => {}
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

    #[test]
    fn a_json_schema_and_one_tool_call_at_a_time_reach_the_responses_api() {
        let schema = json!({ "type": "object" });
        let body = json!({ "messages": [{ "role": "user", "content": "hi" }],
            "output_config": { "format": { "type": "json_schema", "schema": schema } },
            "tools": [{ "name": "a", "input_schema": {} }],
            "tool_choice": { "type": "auto", "disable_parallel_tool_use": true } });
        let out = request(&body, "m");
        assert_eq!(out["text"]["format"]["schema"], schema);
        assert_eq!(out["parallel_tool_calls"], false);
        let plain = request(&json!({ "messages": [] }), "m");
        assert_eq!(plain["parallel_tool_calls"], true);
    }

    fn sse(events: &[Value]) -> Vec<u8> {
        events
            .iter()
            .map(|e| format!("event: x\ndata: {e}\n\n"))
            .collect::<String>()
            .into_bytes()
    }

    #[test]
    fn a_conversation_becomes_input_items_in_order() {
        let body = json!({ "system": [{ "type": "text", "text": "be brief" }], "max_tokens": 100,
            "tools": [{ "name": "ls", "description": "d", "input_schema": { "type": "object" } }], "tool_choice": { "type": "any" },
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": [
                    { "type": "thinking", "thinking": "t", "signature": "rs:rs_1:ENC" },
                    { "type": "thinking", "thinking": "from elsewhere", "signature": "sig" },
                    { "type": "text", "text": "checking" },
                    { "type": "tool_use", "id": "call_1", "name": "ls", "input": { "p": "." } } ] },
                { "role": "user", "content": [
                    { "type": "tool_result", "tool_use_id": "call_1", "content": "a.txt", "is_error": true },
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "AA" } },
                    { "type": "text", "text": "next" } ] } ] });
        let r = request(&body, "gpt-x");
        assert_eq!(r["instructions"], "be brief");
        assert_eq!(r["stream"], true);
        assert_eq!(r["store"], false);
        assert_eq!(r["include"][0], "reasoning.encrypted_content");
        assert_eq!(r["max_output_tokens"], 100);
        assert_eq!(r["tool_choice"], "required");
        assert_eq!(r["tools"][0]["name"], "ls");
        let kinds: Vec<&str> = r["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "message",
                "reasoning",
                "message",
                "function_call",
                "function_call_output",
                "message"
            ]
        );
        assert_eq!(r["input"][1]["id"], "rs_1");
        assert_eq!(r["input"][1]["encrypted_content"], "ENC");
        assert_eq!(r["input"][2]["content"][0]["type"], "output_text");
        assert_eq!(r["input"][3]["arguments"], "{\"p\":\".\"}");
        assert_eq!(r["input"][4]["output"], "Error: a.txt");
        assert_eq!(r["input"][5]["content"][0]["type"], "input_image");
        assert_eq!(r["input"][5]["content"][1]["type"], "input_text");
    }

    #[test]
    fn a_written_call_is_made_with_an_id_of_its_own_reply() {
        let id_of = |response: &str| {
            let tool = json!({ "name": "ls", "input_schema": { "type": "object" } });
            let mut s = Stream::new("m", false).offering(vec![tool]);
            let out = s.feed(&sse(&[
                json!({ "type": "response.created", "response": { "id": response } }),
                json!({ "type": "response.output_text.delta", "delta": "<invoke name=\"ls\">\n</invoke>" }),
                json!({ "type": "response.completed", "response": { "status": "completed" } }),
            ]));
            let reply = crate::threads::message_of(&String::from_utf8(out).unwrap()).unwrap();
            assert_eq!(reply.stop_reason.as_deref(), Some("tool_use"));
            reply.content[0]["id"].as_str().unwrap().to_string()
        };
        assert_eq!(id_of("resp_a"), "toolu_a_0");
        assert_eq!(id_of("resp_b"), "toolu_b_0");
    }

    #[test]
    fn a_response_cut_short_for_any_reason_is_not_a_finished_one() {
        let r =
            json!({ "status": "incomplete", "incomplete_details": { "reason": "something_new" } });
        assert!(!super::super::textcall::ran_to_its_end(Some(finish(&r))));
        assert_eq!(finish(&json!({ "status": "completed" })), "stop");
    }

    #[test]
    fn a_finished_response_becomes_a_message() {
        let r = json!({ "id": "resp_9", "usage": { "input_tokens": 100, "output_tokens": 7, "input_tokens_details": { "cached_tokens": 60 } },
            "output": [
                { "type": "reasoning", "id": "rs_1", "summary": [{ "text": "hm" }], "encrypted_content": "ENC" },
                { "type": "message", "content": [{ "type": "output_text", "text": "ok" }] },
                { "type": "function_call", "call_id": "c1", "name": "ls", "arguments": "{\"a\":1}" } ] });
        let m = response(&r, "gpt-x");
        assert_eq!(m["content"][0]["signature"], "rs:rs_1:ENC");
        assert_eq!(m["content"][1]["text"], "ok");
        assert_eq!(m["content"][2]["input"]["a"], 1);
        assert_eq!(m["stop_reason"], "tool_use");
        assert_eq!(m["usage"]["input_tokens"], 40);
        assert_eq!(m["usage"]["cache_read_input_tokens"], 60);
    }

    #[test]
    fn a_stream_becomes_anthropic_events() {
        let mut s = Stream::new("gpt-x", false);
        let mut out = s.feed(&sse(&[
            json!({ "type": "response.reasoning_summary_text.delta", "delta": "think" }),
            json!({ "type": "response.output_item.done", "item": { "type": "reasoning", "id": "rs_1", "encrypted_content": "ENC" } }),
            json!({ "type": "response.output_text.delta", "delta": "hello" }),
            json!({ "type": "response.output_item.added", "item": { "type": "function_call", "id": "fc_1", "call_id": "c1", "name": "ls" } }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": "{\"a\"" }),
            json!({ "type": "response.function_call_arguments.delta", "item_id": "fc_1", "delta": ":1}" }),
            json!({ "type": "response.completed", "response": { "output": [{ "type": "function_call" }],
                "usage": { "input_tokens": 10, "output_tokens": 3, "input_tokens_details": { "cached_tokens": 4 } } } }),
        ]));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        for needle in [
            "thinking_delta",
            "signature_delta",
            "rs:rs_1:ENC",
            "text_delta",
            "hello",
            "\"tool_use\"",
            "input_json_delta",
            "\"stop_reason\":\"tool_use\"",
            "\"cache_read_input_tokens\":4",
            "message_stop",
        ] {
            assert!(text.contains(needle), "{needle} missing in {text}");
        }
        assert_eq!(s.pending()[0].input, json!({ "a": 1 }));
    }

    #[test]
    fn a_failure_ends_the_stream_with_an_error_event() {
        let mut s = Stream::new("gpt-x", false);
        let mut out = s.feed(&sse(&[
            json!({ "type": "response.failed", "response": { "error": { "message": "quota" } } }),
        ]));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("event: error"));
        assert!(text.contains("quota") && !text.contains("message_stop"));
    }

    #[test]
    fn a_filtered_or_truncated_response_says_so() {
        let incomplete = |reason: &str| json!({ "status": "incomplete", "incomplete_details": { "reason": reason }, "output": [] });
        assert_eq!(
            response(&incomplete("content_filter"), "m")["stop_reason"],
            "refusal"
        );
        assert_eq!(
            response(&incomplete("max_output_tokens"), "m")["stop_reason"],
            "max_tokens"
        );
        // A stream that never reaches `response.completed` was cut off.
        let mut s = Stream::new("m", false);
        let mut out = s.feed(&sse(&[
            json!({ "type": "response.output_text.delta", "delta": "par" }),
        ]));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("event: error") && !text.contains("message_stop"),
            "{text}"
        );
    }

    #[test]
    fn a_whole_stream_body_gives_its_last_response() {
        let body = String::from_utf8(sse(&[
            json!({ "type": "response.created" }),
            json!({ "type": "response.completed", "response": { "id": "resp_1" } }),
        ]))
        .unwrap();
        assert_eq!(completed(&body).unwrap()["id"], "resp_1");
        assert!(completed("data: {\"type\":\"error\",\"message\":\"no\"}\n").is_err());
    }

    #[test]
    fn a_whole_reply_keeps_items_the_last_event_leaves_out_and_a_cut_call_says_so() {
        let body = String::from_utf8(sse(&[
            json!({ "type": "response.output_item.done", "item": { "type": "function_call", "call_id": "c1", "name": "ls", "arguments": "{\"p\"" } }),
            json!({ "type": "response.incomplete", "response": { "id": "resp_1", "output": [], "status": "incomplete",
                "incomplete_details": { "reason": "max_output_tokens" } } }),
        ]))
        .unwrap();
        let m = response(&completed(&body).unwrap(), "m");
        assert_eq!(m["content"][0]["name"], "ls");
        assert_eq!(m["stop_reason"], "max_tokens");
    }

    #[test]
    fn arguments_that_are_not_json_stay_the_text_they_are() {
        let r = response(
            &json!({ "output": [{ "type": "function_call", "call_id": "c1", "name": "ls", "arguments": "{\"p\"" }] }),
            "m",
        );
        assert_eq!(r["content"][0]["input"], "{\"p\"");
    }

    #[test]
    fn a_function_call_whose_arguments_are_null_gets_an_empty_object() {
        let r = response(
            &json!({ "output": [{ "type": "function_call", "call_id": "c1", "name": "get_time", "arguments": "null" }] }),
            "m",
        );
        assert_eq!(r["content"][0]["input"], json!({}));
    }
}
