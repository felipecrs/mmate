//! A Messages provider that was not sent `safeguards` may not answer the review (ADR 0050): the `safeguard_results`
//! it sends never reach the client, on any request. For one that asks for the review, `autoMode`'s judge fills them
//! in, as for a translated API.

use super::{App, Guard, Record, Tracked, dropped_connection, error_response, strip_hop_by_hop};
use crate::harness::claude::classifier;
use crate::translate::chat::{PendingCall, tool_uses_of};
use crate::upstream::Prepared;
use axum::body::{Body, Bytes};
use axum::http::{Response, StatusCode};
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

/// Whether the provider was asked for the review: the field and its beta both reached it.
pub(super) fn asked(p: &Prepared) -> bool {
    !p.body["safeguards"].is_null()
        && p.headers
            .get_all("anthropic-beta")
            .iter()
            .any(|v| v.to_str().is_ok_and(|v| v.contains("dangerous-tool-use")))
}

/// The reply of a provider that was not asked, read as the events or the one JSON body it is, and passed on without
/// its verdicts, with the judge's when there is a `guard`.
pub(super) async fn relay(
    app: Arc<App>,
    res: reqwest::Response,
    mut record: Record,
    guard: Option<Guard>,
    streaming: bool,
) -> Response<Body> {
    let status = res.status();
    if !status.is_success() {
        return super::relay(res, record);
    }
    // reqwest decompresses nothing and the client would: what cannot be read is not passed on.
    let mut encodings = res.headers().get_all("content-encoding").iter();
    if encodings.any(|v| v != "identity") {
        return unreadable(record, "it is compressed");
    }
    let mut headers = res.headers().clone();
    strip_hop_by_hop(&mut headers);
    headers.remove("content-length");
    record.status = status.as_u16();
    let judge: Arc<Mutex<Vec<String>>> = Default::default();
    // A streamed request can be answered with a JSON body too, which has no events to look through.
    let kind = headers.get("content-type").and_then(|v| v.to_str().ok());
    let streamed = streaming && !kind.is_some_and(|k| k.contains("json"));
    let inner: Pin<Box<dyn Stream<Item = Result<Bytes, reqwest::Error>> + Send>> = if streamed {
        Box::pin(events(app, res, guard, judge.clone()))
    } else {
        let bytes = match res.bytes().await {
            Ok(bytes) => bytes,
            Err(e) => {
                let provider = record.target.clone();
                return dropped_connection(record, &provider, &e);
            }
        };
        let Some((body, failed)) = whole(&app, bytes, guard).await else {
            return unreadable(record, "it is not JSON");
        };
        *judge.lock().unwrap() = failed;
        Box::pin(futures_util::stream::iter([Ok(body)]))
    };
    let mut response = Response::new(Body::from_stream(Tracked {
        inner,
        record,
        scan: Default::default(),
        judge,
    }));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn unreadable(mut record: Record, why: &str) -> Response<Body> {
    let message = format!(
        "{} sent a reply that cannot be checked: {why}",
        record.target
    );
    record.status = 502;
    record.error = Some(message.clone());
    error_response(StatusCode::BAD_GATEWAY, &message)
}

/// A reply that is not streamed, and what the judge failed on. `None` for one that cannot be read.
async fn whole(app: &App, bytes: Bytes, guard: Option<Guard>) -> Option<(Bytes, Vec<String>)> {
    if guard.is_none() && !may_hold_verdicts(&bytes) {
        return Some((bytes, vec![]));
    }
    // The client's `json()` takes a byte order mark off; serde_json refuses it.
    let mut v = parse(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))?;
    let mut changed = scrub(&mut v);
    let mut failed = vec![];
    if let Some(g) = guard
        && v.is_object()
    {
        let calls = tool_uses_of(&v);
        let (results, why) =
            classifier::review(&app.cfg(), &g.classifier, &g.context, &g.texts, &calls).await;
        v["safeguard_results"] = results;
        (changed, failed) = (true, why);
    }
    let body = if changed { v.to_string().into() } else { bytes };
    Some((body, failed))
}

/// A streamed reply, passed on event by event.
fn events(
    app: Arc<App>,
    res: reqwest::Response,
    guard: Option<Guard>,
    judge: Arc<Mutex<Vec<String>>>,
) -> impl Stream<Item = Result<Bytes, reqwest::Error>> + Send {
    let read = Events {
        judging: guard.is_some(),
        ..Default::default()
    };
    let state = Some((Box::pin(res.bytes_stream()), read, guard));
    futures_util::stream::unfold(state, move |state| {
        let (app, judge) = (app.clone(), judge.clone());
        async move {
            let (mut upstream, mut read, guard) = state?;
            loop {
                let (mut out, ended) = match upstream.next().await {
                    Some(Ok(chunk)) => (read.feed(&chunk), false),
                    Some(Err(e)) => return Some((Err(e), None)),
                    None => (read.end(), true),
                };
                if let Some(g) = &guard
                    && !read.held.is_empty()
                    && (read.stopped || ended)
                {
                    let calls = read.pending();
                    let (results, failed) =
                        classifier::review(&app.cfg(), &g.classifier, &g.context, &g.texts, &calls)
                            .await;
                    *judge.lock().unwrap() = failed;
                    out.extend(read.release(&results));
                }
                let over = ended || read.broken;
                if !out.is_empty() {
                    let next = (!over).then_some((upstream, read, guard));
                    return Some((Ok(Bytes::from(out)), next));
                }
                if over {
                    return None;
                }
            }
        }
    })
}

/// The events of a streamed reply. Each goes on as it came, once whole: a client acts on none before its blank line,
/// so this delays nothing. With a judge, what follows the first `message_delta` waits for the verdicts, which go
/// into it.
#[derive(Default)]
struct Events {
    judging: bool,
    buf: Vec<u8>,
    held: Vec<Vec<u8>>,
    calls: Vec<Call>,
    /// The block open at each index: a tool call's place in `calls`, or not a tool call.
    blocks: HashMap<u64, Option<usize>>,
    /// `message_stop` came: the calls are all there.
    stopped: bool,
    judged: bool,
    /// The reply ended in an error event.
    broken: bool,
}

struct Call {
    id: String,
    name: String,
    /// The input the block started with.
    start: Value,
    /// The input its deltas spell out.
    json: String,
}

impl Events {
    fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.buf.extend_from_slice(bytes);
        let mut out = vec![];
        while !self.broken
            && let Some(end) = event_end(&self.buf)
        {
            let event = self.buf.drain(..end).collect();
            self.event(event, &mut out);
        }
        out
    }

    /// The provider's bytes ended: what is left of them is read as an event too.
    fn end(&mut self) -> Vec<u8> {
        let mut out = vec![];
        let mut rest = std::mem::take(&mut self.buf);
        if !self.broken && !rest.is_empty() {
            if self.judging {
                // Closed, so that the client dispatches what the judge reads.
                rest.extend_from_slice(b"\n\n");
            }
            self.event(rest, &mut out);
        }
        if !self.broken && self.held.is_empty() && !self.judged && !self.calls.is_empty() {
            self.broke(NO_DELTA, &mut out);
        }
        out
    }

    fn event(&mut self, event: Vec<u8>, out: &mut Vec<u8>) {
        if !self.judging && !may_hold_verdicts(&event) {
            return out.extend(event);
        }
        let data = data_of(&event).filter(|d| !matches!(d.trim(), "" | "[DONE]"));
        let mut v = match data.map(|d| parse(d.as_bytes())) {
            None => Value::Null,
            Some(Some(v)) => v,
            Some(None) => return self.broke("a part of it could not be read", out),
        };
        if self.judging {
            // Claude Code acts on these only under their own name (2.1.358). Under another, or none, it would read
            // another reply than the judge does, so neither gets the event.
            let kind = v["type"].as_str().unwrap_or_default();
            if (kind.starts_with("message_") || kind.starts_with("content_block_"))
                && name_of(&event).as_deref() != Some(kind)
            {
                return;
            }
            if let Err(why) = self.observe(&v) {
                return self.broke(why, out);
            }
        }
        if self.judging && !self.judged && (!self.held.is_empty() || v["type"] == "message_delta") {
            self.held.push(event);
        } else if scrub(&mut v) {
            out.extend(rewritten(&event, &v));
        } else {
            out.extend(event);
        }
    }

    /// Notes the reply's tool calls for the judge. An error is a reply whose calls cannot be told for sure.
    fn observe(&mut self, v: &Value) -> Result<(), &'static str> {
        let kind = v["type"].as_str().unwrap_or_default();
        const CONTENT: [&str; 4] = [
            "message_start",
            "content_block_start",
            "content_block_delta",
            "message_delta",
        ];
        if self.judged && CONTENT.contains(&kind) {
            return Err("it went on after it ended");
        }
        const NO_INDEX: &str = "a block of it has no usable index";
        match kind {
            "message_start" => {
                for block in v["message"]["content"].as_array().into_iter().flatten() {
                    self.call(block);
                }
            }
            "content_block_start" => {
                let index = v["index"].as_u64().ok_or(NO_INDEX)?;
                let call = self.call(&v["content_block"]);
                self.blocks.insert(index, call);
            }
            // The client runs what it had by now: a later part would be read by the judge alone.
            "content_block_stop" => {
                self.blocks.remove(&v["index"].as_u64().ok_or(NO_INDEX)?);
            }
            "content_block_delta" if v["delta"]["type"] == "input_json_delta" => {
                let index = v["index"].as_u64().ok_or(NO_INDEX)?;
                if let Some(call) = *self.blocks.get(&index).ok_or(NO_INDEX)? {
                    let part = v["delta"]["partial_json"].as_str();
                    self.calls[call]
                        .json
                        .push_str(part.ok_or("a tool call's input is not text")?);
                }
            }
            "message_delta" if !v["delta"].is_object() => return Err(NO_DELTA),
            "message_stop" => {
                if self.held.is_empty() && !self.judged && !self.calls.is_empty() {
                    return Err(NO_DELTA);
                }
                self.stopped = true;
            }
            _ => {}
        }
        Ok(())
    }

    fn call(&mut self, block: &Value) -> Option<usize> {
        (block["type"] == "tool_use").then(|| {
            self.calls.push(Call {
                id: block["id"].as_str().unwrap_or_default().into(),
                name: block["name"].as_str().unwrap_or_default().into(),
                start: block["input"].clone(),
                json: String::new(),
            });
            self.calls.len() - 1
        })
    }

    /// The calls with the input the client will run: what the deltas spell out (`Null` when that is not JSON, which
    /// is never approved). An input a block started with is judged too: a client may take that one.
    fn pending(&self) -> Vec<PendingCall> {
        let mut calls = vec![];
        for c in &self.calls {
            let call = |input| PendingCall {
                id: c.id.clone(),
                name: c.name.clone(),
                input,
            };
            let spelled = !c.json.trim().is_empty();
            if spelled {
                calls.push(call(serde_json::from_str(&c.json).unwrap_or_default()));
            }
            if !spelled || c.start.as_object().is_some_and(|o| !o.is_empty()) {
                let start = c.start.clone();
                calls.push(call(if start.is_null() { json!({}) } else { start }));
            }
        }
        calls
    }

    /// What was held, with the verdicts in its `message_delta`.
    fn release(&mut self, results: &Value) -> Vec<u8> {
        self.judged = true;
        let mut out = vec![];
        for event in std::mem::take(&mut self.held) {
            let Some(mut v) = data_of(&event).and_then(|d| parse(d.as_bytes())) else {
                out.extend(event);
                continue;
            };
            let mut changed = scrub(&mut v);
            if v["type"] == "message_delta" {
                v["delta"]["safeguard_results"] = results.clone();
                changed = true;
            }
            out.extend(if changed {
                rewritten(&event, &v)
            } else {
                event
            });
        }
        out
    }

    /// Ends the reply with an error: one whose calls cannot be told is not passed on (ADR 0021).
    fn broke(&mut self, why: &str, out: &mut Vec<u8>) {
        self.broken = true;
        self.held.clear();
        let message = format!("mmate: the provider's reply was stopped, {why}");
        let error =
            json!({ "type": "error", "error": { "type": "api_error", "message": message } });
        out.extend(format!("event: error\ndata: {error}\n\n").into_bytes());
    }
}

const NO_DELTA: &str = "it made a tool call without a `message_delta` to carry the verdict";

/// Whether these bytes can spell a `safeguard_results` key: each of its characters is itself or a `\u00XX` escape.
/// What cannot is passed on without being parsed.
fn may_hold_verdicts(bytes: &[u8]) -> bool {
    let has = |s: &[u8]| bytes.windows(s.len()).any(|w| w == s);
    has(b"safeguard_results") || has(br"\u00")
}

/// serde_json refuses a lone surrogate, which the client's `JSON.parse` reads (a gateway can cut an emoji in two
/// across deltas): each is then read as U+FFFD. Only what the router reads; what it passes on unchanged keeps them.
fn parse(data: &[u8]) -> Option<Value> {
    serde_json::from_slice(data).ok().or_else(|| {
        let mut data = data.to_vec();
        let unit = |data: &[u8], i: usize| {
            let hex = data.get(i..i + 6)?.strip_prefix(br"\u")?;
            u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
        };
        let mut i = 0;
        while i < data.len() {
            i += match unit(&data, i) {
                Some(0xd800..=0xdbff) if matches!(unit(&data, i + 6), Some(0xdc00..=0xdfff)) => 12,
                Some(0xd800..=0xdfff) => {
                    data[i + 2..i + 6].copy_from_slice(b"fffd");
                    6
                }
                // Any other escape is skipped whole: in `\\ud800` the `u` is text.
                _ if data[i] == b'\\' => 2,
                _ => 1,
            };
        }
        serde_json::from_slice(&data).ok()
    })
}

/// Takes every `safeguard_results` out of a reply, but not out of a tool's input, which is the tool's own. Whether
/// there was one.
fn scrub(v: &mut Value) -> bool {
    match v {
        Value::Object(map) => {
            let mut found = map.remove("safeguard_results").is_some();
            let call = map.get("type").is_some_and(|t| t == "tool_use");
            for (key, v) in map.iter_mut() {
                if !(call && key == "input") {
                    found |= scrub(v);
                }
            }
            found
        }
        Value::Array(items) => items.iter_mut().fold(false, |found, v| scrub(v) | found),
        _ => false,
    }
}

/// Past the blank line that ends the first event in `buf`. A line ends with LF, CR LF or CR, as a client reads them.
fn event_end(buf: &[u8]) -> Option<usize> {
    let (mut line, mut i) = (0, 0);
    while i < buf.len() {
        if !matches!(buf[i], b'\r' | b'\n') {
            i += 1;
            continue;
        }
        // Half of a CR LF, maybe: its LF alone would look like a blank line.
        if buf[i] == b'\r' && i + 1 == buf.len() && i != line {
            return None;
        }
        let end = i + if buf[i..].starts_with(b"\r\n") { 2 } else { 1 };
        if i == line {
            return Some(end);
        }
        (line, i) = (end, end);
    }
    None
}

/// The value of a `name` line of an event, `None` for any other line.
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    // One byte order mark: the client's decoder takes one off each line (2.1.358).
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let rest = line.strip_prefix(name)?;
    if rest.is_empty() {
        return Some("");
    }
    let value = rest.strip_prefix(':')?;
    Some(value.strip_prefix(' ').unwrap_or(value))
}

/// An event's data, its lines joined as a client joins them.
fn data_of(event: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(event);
    let lines = text.split(['\r', '\n']).filter_map(|l| field(l, "data"));
    let lines: Vec<&str> = lines.collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// An event's name: the last one it gives.
fn name_of(event: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(event);
    let mut names = text.split(['\r', '\n']).filter_map(|l| field(l, "event"));
    names.next_back().map(str::to_string)
}

/// The event with `v` for its data.
fn rewritten(event: &[u8], v: &Value) -> Vec<u8> {
    let mut out = String::new();
    for line in String::from_utf8_lossy(event).split(['\r', '\n']) {
        if !line.is_empty() && field(line, "data").is_none() {
            out += line;
            out.push('\n');
        }
    }
    out += &format!("data: {v}\n\n");
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "event: content_block_delta\r\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"\\ud83d\"}}\r\n\r\n: keep alive\n\n";

    fn event(v: Value) -> String {
        format!(
            "event: {}\ndata: {v}\n\n",
            v["type"].as_str().unwrap_or("?")
        )
    }

    /// Feeds `reply` a byte at a time, judging when the router would.
    fn read(judging: bool, reply: &str) -> (String, Events) {
        let mut read = Events {
            judging,
            ..Default::default()
        };
        let mut out = vec![];
        let judged = |read: &mut Events, out: &mut Vec<u8>, ended: bool| {
            if !read.held.is_empty() && (read.stopped || ended) {
                out.extend(read.release(&json!(["mine"])));
            }
        };
        for byte in reply.as_bytes() {
            out.extend(read.feed(&[*byte]));
            judged(&mut read, &mut out, false);
        }
        out.extend(read.end());
        judged(&mut read, &mut out, true);
        (String::from_utf8(out).unwrap(), read)
    }

    #[test]
    fn what_holds_no_verdict_passes_byte_for_byte() {
        for judging in [false, true] {
            let (out, _) = read(judging, TEXT);
            assert_eq!(out, TEXT);
        }
    }

    #[test]
    fn a_provider_verdict_is_taken_out_however_it_is_written() {
        for reply in [
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"safeguard\\u005fresults\":[\"theirs\"]}}\n\n",
            "event: message_delta\r\ndata: {\"type\":\"message_delta\",\r\ndata:\"delta\":{},\"safeguard_results\":[\"theirs\"]}\r\n\r\n",
            "event:message_start\rdata: {\"type\":\"message_start\",\"message\":{\"safeguard_results\":[\"theirs\"]}}\r\r",
            "\u{feff}event: message_delta\n\u{feff}data:{\"type\":\"message_delta\",\"delta\":{\"safeguard_results\":[\"theirs\"],\"a\":\"\\ud800\"}}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"\\u0073afeguard_results\":[\"theirs\"]}}\n\n",
            // Cut off before its blank line.
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"safeguard_results\":[\"theirs\"]}}",
        ] {
            for judging in [false, true] {
                let (out, _) = read(judging, reply);
                assert!(!out.contains("theirs"), "{reply}: {out}");
                let delta = reply.contains("message_delta");
                assert_eq!(out.contains("mine"), judging && delta, "{reply}: {out}");
            }
        }
    }

    #[test]
    fn without_a_judge_only_what_can_spell_the_key_is_read() {
        // Not JSON, and no verdicts in it: passed on as it came, as before there was anything to take out.
        let reply = "event: message_delta\ndata: {\"usage\": NaN}\n\n";
        assert_eq!(read(false, reply).0, reply);
    }

    #[test]
    fn a_line_break_cut_in_two_ends_no_event() {
        let data = json!({ "type": "message_delta", "delta": {} });
        let reply = format!("event: message_delta\r\ndata: {data}\r\n\r\n");
        // `read` feeds a byte at a time: nothing may be lost or renamed between a CR and its LF.
        let (out, _) = read(true, &reply);
        assert!(out.contains("mine") && !out.contains("error"), "{out}");
        assert_eq!(read(false, &reply).0, reply);
    }

    #[test]
    fn a_reply_the_router_cannot_read_ends_in_an_error() {
        let deep = format!(
            "data: {{\"safeguard_results\":{}{}}}\n\n",
            "[".repeat(200),
            "]".repeat(200)
        );
        let call = event(
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t", "name": "Bash", "input": {} } }),
        );
        for reply in [
            deep,
            "data: {\"safeguard_results\": }\n\n".to_string(),
            call.clone() + &event(json!({ "type": "message_stop" })),
            call.clone(),
            event(
                json!({ "type": "content_block_delta", "index": "0", "delta": { "type": "input_json_delta", "partial_json": "{}" } }),
            ),
            call.clone()
                + &event(json!({ "type": "content_block_stop", "index": 0 }))
                + &event(
                    json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{}" } }),
                ),
        ] {
            let (out, read) = read(true, &reply);
            assert!(out.contains("event: error"), "{reply}: {out}");
            assert!(!out.contains("safeguard_results"), "{out}");
            assert!(read.broken);
        }
        // What comes after the verdicts went out has none.
        let delta = event(json!({ "type": "message_delta", "delta": {} }));
        let reply = delta + &event(json!({ "type": "message_stop" })) + &call;
        let (out, _) = read(true, &reply);
        assert!(out.contains("event: error"), "{out}");
    }

    #[test]
    fn the_judge_is_given_what_the_client_runs() {
        let block = |index: u64, id: &str, input: Value| {
            event(
                json!({ "type": "content_block_start", "index": index, "content_block": { "type": "tool_use", "id": id, "name": "Bash", "input": input } }),
            )
        };
        let part = |index: u64, part: &str| {
            event(
                json!({ "type": "content_block_delta", "index": index, "delta": { "type": "input_json_delta", "partial_json": part } }),
            )
        };
        let reply = block(0, "spelled", json!({}))
            + &part(0, "{\"command\":")
            + &part(0, "\"ls\"}")
            + &block(1, "both", json!({ "command": "rm" }))
            + &part(1, "{}")
            + &block(2, "cut", json!({}))
            + &part(2, "{\"command\":")
            + &block(3, "none", Value::Null);
        let mut read = Events {
            judging: true,
            ..Default::default()
        };
        read.feed(reply.as_bytes());
        let calls: Vec<(String, Value)> = read
            .pending()
            .into_iter()
            .map(|c| (c.id, c.input))
            .collect();
        let expected = [
            ("spelled", json!({ "command": "ls" })),
            ("both", json!({})),
            ("both", json!({ "command": "rm" })),
            ("cut", Value::Null),
            ("none", json!({})),
        ];
        assert_eq!(calls, expected.map(|(id, input)| (id.to_string(), input)));
    }

    #[test]
    fn the_judge_reads_no_event_the_client_does_not() {
        let start = event(
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t", "name": "Bash", "input": {} } }),
        );
        let delta = |part: &str| json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": part } });
        // Read together, the three deltas are `{"command":{"command":"rm"},"command":"ls"}`, which says `ls`.
        let reply = start
            + &format!("data: {}\n\n", delta("{\"command\":"))
            + &event(delta("{\"command\":\"rm\"}"))
            + &format!("event: ping\ndata: {}\n\n", delta(",\"command\":\"ls\"}"));
        let mut read = Events {
            judging: true,
            ..Default::default()
        };
        let out = String::from_utf8(read.feed(reply.as_bytes())).unwrap();
        assert!(!out.contains("ls"), "{out}");
        assert_eq!(read.pending()[0].input, json!({ "command": "rm" }));
    }

    #[test]
    fn only_a_lone_surrogate_is_replaced_to_read_a_reply() {
        let v = parse(br#"["\ud83d","\ud83d\ude00","\\ud800"]"#).unwrap();
        assert_eq!(v, json!(["\u{fffd}", "\u{1f600}", "\\ud800"]));
    }

    #[test]
    fn a_tool_input_keeps_a_field_of_that_name() {
        let mut v =
            json!({ "content": [{ "type": "tool_use", "input": { "safeguard_results": 1 } }] });
        assert!(!scrub(&mut v));
        assert_eq!(v["content"][0]["input"]["safeguard_results"], 1);
    }
}
