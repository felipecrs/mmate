//! The translators sit between every harness and every provider, and a release build aborts on a
//! panic, so one odd request or stream would take the router down for everyone. These tests feed
//! them garbage and split streams at every byte, and check what comes out.

use mmate::config::Api;
use mmate::translate::{self, chat, codex, responses};
use serde_json::json;
use std::panic::{AssertUnwindSafe, catch_unwind};

mod common;
use common::{Rng, TYPES, object, request, value};

fn survives(what: &str, seed: u64, f: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(f)).is_err() {
        panic!("{what} panicked (seed {seed})");
    }
}

#[test]
fn no_request_or_response_shape_makes_a_translator_panic() {
    for seed in 1..=3000u64 {
        let mut r = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let body = request(&mut r);
        let other = value(&mut r, 4);
        survives("chat::request", seed, || {
            chat::request(&body, "m", seed % 2 == 0);
        });
        survives("responses::request", seed, || {
            responses::request(&body, "m");
        });
        survives("codex::request", seed, || {
            codex::request(&body);
        });
        survives("translate::gaps", seed, || {
            for api in [Api::Messages, Api::Chat, Api::Responses] {
                translate::gaps(&body, api, seed % 2 == 0);
            }
        });
        survives("the response translators", seed, || {
            chat::response(&body, "m");
            chat::response(&other, "m");
            responses::response(&body, "m");
            responses::response(&other, "m");
            codex::message(&body, &Default::default());
            codex::message(&other, &Default::default());
            chat::tool_uses_of(&body);
            chat::tool_uses_of(&other);
        });
    }
}

#[test]
fn error_bodies_of_any_shape_become_an_error() {
    let mut r = Rng(7);
    for status in [0u16, 200, 400, 401, 429, 500, 529, 999] {
        for _ in 0..200 {
            let mut bytes = serde_json::to_vec(&value(&mut r, 3)).unwrap();
            if r.below(3) == 0 {
                bytes.truncate(r.below(bytes.len() + 1));
            }
            if r.below(5) == 0 {
                bytes = (0..r.below(40)).map(|_| r.next() as u8).collect();
            }
            let e = chat::error(status, &bytes);
            assert_eq!(e["type"], "error", "{e}");
            assert!(e["error"]["message"].is_string(), "{e}");
        }
    }
}

#[test]
fn a_completed_body_of_any_shape_never_panics() {
    let mut r = Rng(11);
    for _ in 0..500 {
        let body = format!(
            "{}\n\ndata: {}\n\ndata: {}",
            ["event: x", "", "data: [DONE]", "data:"][r.below(4)],
            value(&mut r, 3),
            json!({ "type": r.pick(&["response.completed", "response.failed", "error"]), "response": value(&mut r, 3) })
        );
        let _ = responses::completed(&body);
    }
}

// ---- streams ----

fn chat_stream() -> Vec<u8> {
    let chunks = [
        json!({ "id": "c1", "choices": [{ "delta": { "role": "assistant", "reasoning_content": "think é" } }] }),
        json!({ "id": "c1", "choices": [{ "delta": { "content": "Hel" } }] }),
        json!({ "id": "c1", "choices": [{ "delta": { "content": "lo \u{1F600} wörld" } }] }),
        json!({ "id": "c1", "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "call_a", "function": { "name": "ls", "arguments": "" } }] } }] }),
        json!({ "id": "c1", "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": "{\"path\":" } }] } }] }),
        json!({ "id": "c1", "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": "\"é\"}" } }] } }] }),
        json!({ "id": "c1", "choices": [{ "delta": { "tool_calls": [{ "index": 1, "id": "call_b", "function": { "name": "cat", "arguments": "{}" } }] } }] }),
        json!({ "id": "c1", "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
        json!({ "id": "c1", "choices": [], "usage": { "prompt_tokens": 5, "completion_tokens": 7 } }),
    ];
    let mut s: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    s.push_str("data: [DONE]\n\n");
    s.into_bytes()
}

fn responses_stream() -> Vec<u8> {
    let events = [
        json!({ "type": "response.created", "response": {} }),
        json!({ "type": "response.reasoning_summary_part.added", "summary_index": 0 }),
        json!({ "type": "response.reasoning_summary_text.delta", "delta": "hm é" }),
        json!({ "type": "response.reasoning_summary_part.added", "summary_index": 1 }),
        json!({ "type": "response.reasoning_summary_text.delta", "delta": "more" }),
        json!({ "type": "response.output_item.done", "item": { "type": "reasoning", "id": "rs", "encrypted_content": "enc" } }),
        json!({ "type": "response.output_text.delta", "delta": "Hi \u{1F600}" }),
        json!({ "type": "response.output_item.added", "item": { "type": "function_call", "id": "fc1", "call_id": "call_1", "name": "ls" } }),
        json!({ "type": "response.function_call_arguments.delta", "item_id": "fc1", "delta": "{\"a\"" }),
        json!({ "type": "response.function_call_arguments.delta", "item_id": "fc1", "delta": ":1}" }),
        json!({ "type": "response.completed", "response": { "status": "completed", "output": [{ "type": "function_call" }], "usage": { "input_tokens": 3, "output_tokens": 4 } } }),
    ];
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect::<String>()
        .into_bytes()
}

fn anthropic_stream() -> Vec<u8> {
    let events = [
        json!({ "type": "message_start", "message": { "id": "msg_1", "usage": { "input_tokens": 3 } } }),
        json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hm é" } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "sig" } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "Hi \u{1F600}" } }),
        json!({ "type": "content_block_stop", "index": 1 }),
        json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "t1", "name": "ls", "input": {} } }),
        json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"a\":" } }),
        json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "1}" } }),
        json!({ "type": "content_block_stop", "index": 2 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 9 } }),
        json!({ "type": "message_stop" }),
    ];
    events
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect::<String>()
        .into_bytes()
}

/// What a stream translator produces, as a closure so every translator is driven the same way.
fn run(
    feed: &mut dyn FnMut(&[u8]) -> Vec<u8>,
    finish: &mut dyn FnMut() -> Vec<u8>,
    input: &[u8],
    cuts: &[usize],
) -> Vec<u8> {
    let mut out = vec![];
    let mut at = 0;
    for &c in cuts.iter().chain(std::iter::once(&input.len())) {
        let c = c.clamp(at, input.len());
        out.extend(feed(&input[at..c]));
        at = c;
    }
    out.extend(finish());
    out
}

fn chat_out(input: &[u8], cuts: &[usize]) -> Vec<u8> {
    let s = std::cell::RefCell::new(chat::Stream::new("m", false));
    run(
        &mut |b| s.borrow_mut().feed(b),
        &mut || s.borrow_mut().finish(),
        input,
        cuts,
    )
}
fn responses_out(input: &[u8], cuts: &[usize]) -> Vec<u8> {
    let s = std::cell::RefCell::new(responses::Stream::new("m", false));
    run(
        &mut |b| s.borrow_mut().feed(b),
        &mut || s.borrow_mut().finish(),
        input,
        cuts,
    )
}
fn codex_out(input: &[u8], cuts: &[usize]) -> Vec<u8> {
    let s = std::cell::RefCell::new(codex::Stream::new("m", Default::default()));
    run(
        &mut |b| s.borrow_mut().feed(b),
        &mut || s.borrow_mut().finish(),
        input,
        cuts,
    )
}

type Out = fn(&[u8], &[usize]) -> Vec<u8>;

#[test]
fn a_stream_is_translated_the_same_however_the_network_cuts_it() {
    let cases: [(&str, Out, Vec<u8>); 3] = [
        ("chat", chat_out, chat_stream()),
        ("responses", responses_out, responses_stream()),
        ("codex", codex_out, anthropic_stream()),
    ];
    for (name, out, input) in cases {
        let whole = out(&input, &[]);
        assert!(!whole.is_empty(), "{name}: nothing came out");
        // Every single cut point, mid-line and mid-character included.
        for cut in 0..=input.len() {
            assert_eq!(out(&input, &[cut]), whole, "{name}: cut at byte {cut}");
        }
        // One byte at a time.
        let bytes: Vec<usize> = (1..input.len()).collect();
        assert_eq!(out(&input, &bytes), whole, "{name}: byte by byte");
        let mut r = Rng(99);
        for _ in 0..200 {
            let mut cuts: Vec<usize> = (0..r.below(12)).map(|_| r.below(input.len() + 1)).collect();
            cuts.sort_unstable();
            assert_eq!(out(&input, &cuts), whole, "{name}: cuts {cuts:?}");
        }
        // CRLF line ends are what some proxies send.
        let crlf = String::from_utf8(input.clone())
            .unwrap()
            .replace('\n', "\r\n")
            .into_bytes();
        assert_eq!(out(&crlf, &[]), whole, "{name}: CRLF");
    }
}

#[test]
fn a_stream_of_garbage_neither_panics_nor_loops() {
    let outs: [(&str, Out); 3] = [
        ("chat", chat_out),
        ("responses", responses_out),
        ("codex", codex_out),
    ];
    for (name, out) in outs {
        let mut r = Rng(5);
        for seed in 0..400u64 {
            let mut input: Vec<u8> = vec![];
            for _ in 0..r.below(12) {
                match r.below(5) {
                    0 => input.extend(format!("data: {}\n\n", value(&mut r, 3)).bytes()),
                    1 => input.extend(format!("data: {}\n", object(&mut r, 3)).bytes()),
                    2 => input.extend((0..r.below(30)).map(|_| r.next() as u8)),
                    3 => input.extend(b"data: [DONE]\n"),
                    _ => input.extend(format!("event: {}\n", r.pick(TYPES)).bytes()),
                }
            }
            survives(name, seed, || {
                out(&input, &[r.below(input.len() + 1)]);
            });
        }
    }
}
