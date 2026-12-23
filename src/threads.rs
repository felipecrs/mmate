//! Claude Code may keep a conversation on Anthropic's side (a message thread): after the first request it sends only
//! the new messages and the id of the reply they follow, without `system` or `tools`. [`Threads`] keeps what each
//! reply stands for, so that such a request can be read whole.
//! <https://platform.claude.com/docs/en/build-with-claude/message-threads>

use serde_json::{Value, json};
use std::collections::VecDeque;

/// A reply read back from what was streamed or sent.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub id: String,
    pub content: Vec<Value>,
    pub stop_reason: Option<String>,
}

fn append(block: &mut Value, field: &str, piece: &Value) {
    let piece = piece.as_str().unwrap_or("");
    match &mut block[field] {
        Value::String(text) => text.push_str(piece),
        empty => *empty = json!(piece),
    }
}

/// The message of a reply: an event stream, or one JSON message. `None` for an error or a stream cut off.
pub fn message_of(raw: &str) -> Option<Message> {
    if let Ok(v) = serde_json::from_str::<Value>(raw) {
        return Some(Message {
            id: v["id"].as_str()?.into(),
            content: v["content"].as_array()?.clone(),
            stop_reason: v["stop_reason"].as_str().map(String::from),
        });
    }
    let (mut id, mut content, mut inputs) = (None, Vec::<Value>::new(), Vec::new());
    let (mut stop_reason, mut done) = (None, false);
    for v in raw
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
    {
        let i = v["index"].as_u64().unwrap_or(0) as usize;
        match v["type"].as_str() {
            Some("message_start") => id = v["message"]["id"].as_str().map(String::from),
            Some("content_block_start") => {
                content.push(v["content_block"].clone());
                inputs.push(String::new());
            }
            Some("content_block_delta") if i < content.len() => {
                let d = &v["delta"];
                match d["type"].as_str() {
                    Some("text_delta") => append(&mut content[i], "text", &d["text"]),
                    Some("thinking_delta") => append(&mut content[i], "thinking", &d["thinking"]),
                    Some("signature_delta") => {
                        append(&mut content[i], "signature", &d["signature"])
                    }
                    Some("input_json_delta") => {
                        inputs[i] += d["partial_json"].as_str().unwrap_or("")
                    }
                    _ => {}
                }
            }
            // A server tool's arguments arrive the same way as a tool's.
            Some("content_block_stop") if i < content.len() && !inputs[i].is_empty() => {
                content[i]["input"] =
                    serde_json::from_str(&inputs[i]).unwrap_or_else(|_| json!({}));
            }
            Some("message_delta") => {
                stop_reason = v["delta"]["stop_reason"].as_str().map(String::from)
            }
            Some("message_stop") => done = true,
            _ => {}
        }
    }
    done.then_some(())?;
    Some(Message {
        id: id?,
        content,
        stop_reason,
    })
}

struct Thread {
    /// The reply that the next request names.
    id: String,
    system: Value,
    tools: Value,
    messages: Vec<Value>,
}

/// The conversations behind the latest replies, at most `keep` of them: past that, the one that has gone longest
/// without a reply is dropped. A reply can be continued once, so each conversation is held once, and the memory
/// is `keep` context windows at the very worst.
pub struct Threads {
    keep: usize,
    /// The one replied to longest ago first.
    kept: VecDeque<Thread>,
}

impl Threads {
    pub fn new(keep: usize) -> Threads {
        Threads {
            keep,
            kept: VecDeque::new(),
        }
    }

    /// Where the conversation `request` goes on from is kept: `None` when it goes on from none, or from one not kept.
    fn continued(&self, request: &Value) -> Option<usize> {
        let id = request["thread"]["previous_message_id"].as_str()?;
        self.kept.iter().position(|t| t.id == id)
    }

    /// The request as it would be sent without a thread. `None` when it goes on from a reply that is not kept.
    pub fn whole(&self, request: &Value) -> Option<Value> {
        let mut whole = request.clone();
        if request["thread"]["type"] == "continue" {
            let thread = &self.kept[self.continued(request)?];
            let mut messages = thread.messages.clone();
            messages.extend(request["messages"].as_array()?.iter().cloned());
            for (key, kept) in [("system", &thread.system), ("tools", &thread.tools)] {
                if !kept.is_null() {
                    whole[key] = kept.clone();
                }
            }
            whole["messages"] = Value::Array(messages);
        }
        whole.as_object_mut()?.remove("thread");
        Some(whole)
    }

    /// Keeps the conversation up to `reply`, the answer to `request` (as it was sent). A request with no `thread`
    /// cannot be continued, so it is not kept.
    pub fn remember(&mut self, request: &Value, reply: Message) {
        if !request["thread"].is_object() {
            return;
        }
        let Some(mut new) = request["messages"].as_array().cloned() else {
            return;
        };
        new.push(json!({ "role": "assistant", "content": reply.content }));
        // A thread replayed later must not carry its old cache markers: a request takes four at most.
        for block in new
            .iter_mut()
            .filter_map(|m| m["content"].as_array_mut())
            .flatten()
        {
            if let Some(map) = block.as_object_mut() {
                map.remove("cache_control");
            }
        }
        let thread = if request["thread"]["type"] == "continue" {
            let Some(mut thread) = self.continued(request).and_then(|i| self.kept.remove(i)) else {
                return;
            };
            thread.id = reply.id;
            thread.messages.append(&mut new);
            thread
        } else {
            Thread {
                id: reply.id,
                system: request["system"].clone(),
                tools: request["tools"].clone(),
                messages: new,
            }
        };
        self.kept.push_back(thread);
        while self.kept.len() > self.keep {
            self.kept.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(id: &str) -> Message {
        Message {
            id: id.into(),
            content: vec![json!({ "type": "text", "text": id })],
            stop_reason: None,
        }
    }

    fn create(text: &str) -> Value {
        json!({ "system": "s", "tools": [1], "thread": { "type": "create" },
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": text, "cache_control": {} }] }] })
    }

    fn after(id: &str) -> Value {
        json!({ "thread": { "type": "continue", "previous_message_id": id },
            "messages": [{ "role": "user", "content": [{ "type": "text", "text": "more", "cache_control": {} }] }] })
    }

    #[test]
    fn a_continued_request_is_read_whole() {
        let mut threads = Threads::new(2);
        threads.remember(&create("go"), reply("a"));
        let whole = threads.whole(&after("a")).unwrap();
        assert_eq!(
            (whole["system"].as_str(), whole["tools"][0].as_i64()),
            (Some("s"), Some(1))
        );
        assert!(whole.get("thread").is_none());
        let messages = whole["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1]["content"][0]["text"], "a");
        // Only the new messages keep their cache markers.
        assert!(messages[0]["content"][0].get("cache_control").is_none());
        assert!(messages[2]["content"][0].get("cache_control").is_some());

        // The next reply takes the place of the one it continues.
        threads.remember(&after("a"), reply("b"));
        assert!(threads.whole(&after("a")).is_none());
        assert_eq!(
            threads.whole(&after("b")).unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
    }

    #[test]
    fn past_the_limit_the_oldest_conversation_is_dropped() {
        let mut threads = Threads::new(2);
        for id in ["a", "b"] {
            threads.remember(&create(id), reply(id));
        }
        // `a` gets another reply, so `b` is now the oldest.
        threads.remember(&after("a"), reply("a2"));
        threads.remember(&create("c"), reply("c"));
        assert!(threads.whole(&after("b")).is_none());
        assert!(threads.whole(&after("a2")).is_some() && threads.whole(&after("c")).is_some());
    }

    #[test]
    fn a_request_with_no_thread_is_whole_already_and_not_kept() {
        let mut threads = Threads::new(2);
        let request = json!({ "messages": [] });
        assert_eq!(threads.whole(&request), Some(request.clone()));
        threads.remember(&request, reply("a"));
        assert!(threads.whole(&after("a")).is_none());
    }

    #[test]
    fn a_reply_is_read_from_its_stream_and_only_when_whole() {
        let stream = [
            json!({ "type": "message_start", "message": { "id": "msg_1" } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t1", "name": "Read", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"file_path\":" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "\"a\"}" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" } }),
            json!({ "type": "message_stop" }),
        ]
        .map(|e| format!("event: x\ndata: {e}\n\n"));
        let m = message_of(&stream.concat()).unwrap();
        assert_eq!(
            (m.id.as_str(), m.stop_reason.as_deref()),
            ("msg_1", Some("tool_use"))
        );
        assert_eq!(m.content[0]["input"]["file_path"], "a");
        assert!(message_of(&stream[..6].concat()).is_none());
        assert!(message_of(r#"{"type":"error","error":{}}"#).is_none());
    }
}
