//! Shared by the tests that make up their own inputs.

#![allow(dead_code)]

use serde_json::{Value, json};

#[path = "../../src/testkit.rs"]
mod testkit;
pub use testkit::Rng;

pub const KEYS: &[&str] = &[
    "type",
    "role",
    "content",
    "text",
    "messages",
    "system",
    "tools",
    "tool_use_id",
    "id",
    "name",
    "input",
    "source",
    "media_type",
    "data",
    "url",
    "signature",
    "thinking",
    "is_error",
    "input_schema",
    "cache_control",
    "tool_choice",
    "max_tokens",
    "stream",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "metadata",
    "output_config",
    "effort",
    "choices",
    "delta",
    "message",
    "finish_reason",
    "usage",
    "output",
    "status",
    "summary",
    "call_id",
    "arguments",
    "function",
    "tool_calls",
    "reasoning_content",
    "encrypted_content",
    "instructions",
    "model",
    "input_tokens",
    "output_tokens",
    "prompt_tokens",
    "completion_tokens",
    "index",
    "stop_reason",
    "error",
    "reasoning",
];
pub const TYPES: &[&str] = &[
    "text",
    "image",
    "thinking",
    "redacted_thinking",
    "tool_use",
    "tool_result",
    "document",
    "server_tool_use",
    "web_search_tool_result",
    "custom",
    "base64",
    "url",
    "function_call",
    "function_call_output",
    "message",
    "reasoning",
    "input_text",
    "output_text",
    "input_image",
    "user",
    "assistant",
    "system",
    "tool",
    "function",
    "auto",
    "any",
    "enabled",
    "disabled",
    "adaptive",
    "ephemeral",
    "low",
    "high",
    "",
];

pub fn value(r: &mut Rng, depth: u32) -> Value {
    match r.below(if depth == 0 { 6 } else { 9 }) {
        0 => Value::Null,
        1 => json!(r.below(3) == 0),
        2 => json!(r.next() as i64),
        3 => json!(r.next() as f64 / 3.0),
        4 => json!(r.pick(TYPES)),
        5 => json!(
            [
                "héllo \u{1F600}",
                "{\"a\":1}",
                "[",
                "",
                "data:image/png;base64,AAAA"
            ][r.below(5)]
        ),
        6 | 7 => Value::Array((0..r.below(4)).map(|_| value(r, depth - 1)).collect()),
        _ => object(r, depth - 1),
    }
}

pub fn object(r: &mut Rng, depth: u32) -> Value {
    let mut m = serde_json::Map::new();
    for _ in 0..r.below(6) {
        let v = if r.below(3) == 0 {
            json!(r.pick(TYPES))
        } else {
            value(r, depth)
        };
        m.insert(r.pick(KEYS).to_string(), v);
    }
    Value::Object(m)
}

/// `good` three times in four, otherwise something of any type: one corrupt field in an otherwise
/// valid block is what reaches the code behind the first check.
pub fn field(r: &mut Rng, good: Value) -> Value {
    if r.below(4) == 0 { value(r, 2) } else { good }
}

pub fn text(r: &mut Rng) -> Value {
    json!(["", "hi", "héllo \u{1F600}", "Error: x", "{\"a\":1}"][r.below(5)])
}

pub fn media(r: &mut Rng) -> Value {
    let kind = r.pick(&["base64", "url", "file", ""]);
    let g1 = json!(r.pick(&["image/png", "image/jpeg", "application/pdf", ""]));
    let g2 = json!(r.pick(&["AAAA", "", "data:image/png;base64,AAAA", "https://x/y.png"]));
    let (a, b) = (field(r, g1), field(r, g2));
    json!({ "type": kind, "media_type": a, "data": b, "url": b })
}

/// A content block of the Anthropic API, of the Responses API (`inputs`), or a chat message part.
pub fn block(r: &mut Rng, depth: u32) -> Value {
    let kind = r.pick(&[
        "text",
        "text",
        "image",
        "thinking",
        "redacted_thinking",
        "tool_use",
        "tool_use",
        "tool_result",
        "tool_result",
        "document",
        "server_tool_use",
        "input_text",
        "output_text",
        "input_image",
        "function_call",
        "function_call_output",
        "reasoning",
        "message",
        "",
    ]);
    let mut b = json!({ "type": field(r, json!(kind)) });
    macro_rules! set {
        ($k:expr, $good:expr) => {{
            let g = $good;
            b[$k] = field(r, g);
        }};
    }
    let t = text(r);
    set!("text", t.clone());
    set!("thinking", t.clone());
    set!("signature", json!(r.pick(&["", "sig", "mmate1:x:y", "::"])));
    set!("id", json!(r.pick(&["t1", "", "call_1", "fc_1"])));
    set!("tool_use_id", json!(r.pick(&["t1", "", "call_1"])));
    set!("call_id", json!(r.pick(&["call_1", "", "t1"])));
    set!("name", json!(r.pick(&["ls", "", "a b"])));
    set!("is_error", json!(r.below(2) == 0));
    set!("input", json!({ "a": 1 }));
    set!(
        "arguments",
        json!(r.pick(&["{}", "", "{\"a\":", "[1]", "null"]))
    );
    set!("output", t.clone());
    set!("encrypted_content", json!(r.pick(&["enc", "", "mmate1:x"])));
    set!("summary", json!([{ "type": "summary_text", "text": "s" }]));
    set!("source", media(r));
    let url = json!(r.pick(&["data:image/png;base64,AAAA", "https://x/y.png", ""]));
    set!("image_url", url);
    if r.below(3) == 0 {
        b["cache_control"] = field(r, json!({ "type": "ephemeral" }));
    }
    let inner = if depth > 0 {
        match r.below(3) {
            0 => json!(text(r)),
            _ => Value::Array((0..r.below(3)).map(|_| block(r, depth - 1)).collect()),
        }
    } else {
        text(r)
    };
    b["content"] = field(r, inner);
    b
}

pub fn content(r: &mut Rng) -> Value {
    match r.below(6) {
        0 => text(r),
        1 => value(r, 2),
        _ => Value::Array((0..r.below(5)).map(|_| block(r, 2)).collect()),
    }
}

pub fn message(r: &mut Rng) -> Value {
    let role = json!(r.pick(&[
        "user",
        "assistant",
        "assistant",
        "system",
        "tool",
        "developer",
        ""
    ]));
    json!({ "role": field(r, role), "content": content(r) })
}

/// A request of each API in one object, with its fields sometimes of the wrong type.
pub fn request(r: &mut Rng) -> Value {
    let mut body = if r.below(4) == 0 {
        object(r, 3)
    } else {
        json!({})
    };
    if r.below(5) > 0 {
        body["messages"] = Value::Array((0..r.below(6)).map(|_| message(r)).collect());
    }
    if r.below(2) == 0 {
        body["input"] = Value::Array((0..r.below(6)).map(|_| block(r, 1)).collect());
    }
    if r.below(2) == 0 {
        body["system"] = content(r);
    }
    if r.below(2) == 0 {
        body["instructions"] = text(r);
    }
    if r.below(2) == 0 {
        let tool = |r: &mut Rng| {
            let mut t = json!({ "name": field(r, json!("ls")), "description": text(r), "input_schema": field(r, json!({ "type": "object" })) });
            if r.below(4) == 0 {
                t["type"] = json!(r.pick(&["custom", "web_search_20250305", "function"]));
            }
            t
        };
        body["tools"] = Value::Array((0..r.below(4)).map(|_| tool(r)).collect());
        let kind = r.pick(&["auto", "any", "tool", "none"]);
        body["tool_choice"] = field(r, json!({ "type": kind, "name": "ls" }));
    }
    for k in [
        "max_tokens",
        "temperature",
        "top_p",
        "top_k",
        "stream",
        "stop_sequences",
        "thinking",
        "output_config",
        "metadata",
        "reasoning",
    ] {
        if r.below(3) == 0 {
            body[k] = value(r, 2);
        }
    }
    body
}
