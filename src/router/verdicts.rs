//! A Messages provider that was not sent `safeguards` may not answer the review (ADR 0050). Nothing of its reply
//! reaches the client as it came: the router reads it and writes what it read, without `safeguard_results`. So
//! however a client splits or decodes the bytes, it gets only what was checked here. For a request that asks for the
//! review, `autoMode`'s judge fills the verdicts in, as for a translated API.

use super::{
    App, Guard, MAX_BODY, Record, Tracked, dropped_connection, error_response, strip_hop_by_hop,
};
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

/// The reply of a provider that was not asked, read as the events or the one JSON body it is, and written again
/// without its verdicts, with the judge's when there is a `guard`.
pub(super) async fn relay(
    app: Arc<App>,
    mut res: reqwest::Response,
    mut record: Record,
    guard: Option<Guard>,
    streaming: bool,
) -> Response<Body> {
    let status = res.status();
    // A client reads no reply from an error.
    if status.is_client_error() || status.is_server_error() {
        return super::relay(res, record);
    }
    // A redirect would take the client to a reply the router never sees.
    if !status.is_success() {
        return unreadable(record, "it is a redirect");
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
        let mut bytes = vec![];
        loop {
            match res.chunk().await {
                Ok(Some(chunk)) if bytes.len() + chunk.len() <= MAX_BODY => {
                    bytes.extend_from_slice(&chunk)
                }
                Ok(Some(_)) => return unreadable(record, "it is too large"),
                Ok(None) => break,
                Err(e) => {
                    let provider = record.target.clone();
                    return dropped_connection(record, &provider, &e);
                }
            }
        }
        let Some((body, failed)) = whole(&app, &bytes, guard).await else {
            return unreadable(record, "it is not JSON");
        };
        *judge.lock().unwrap() = failed;
        Box::pin(futures_util::stream::iter([Ok(body)]))
    };
    let mut response = Response::new(Body::from_stream(Tracked {
        late: None,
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

/// A reply that is not streamed, written again from what was read of it, and what the judge failed on. `None` for one
/// that cannot be read.
async fn whole(app: &App, bytes: &[u8], guard: Option<Guard>) -> Option<(Bytes, Vec<String>)> {
    // The client's `json()` takes a byte order mark off; serde_json refuses it.
    let mut v = parse(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))?;
    scrub(&mut v);
    let mut failed = vec![];
    if let Some(g) = guard
        && v.is_object()
    {
        let calls = tool_uses_of(&v);
        let (results, why) =
            classifier::review(&app.cfg(), &g.classifier, &g.context, &g.texts, &calls).await;
        v["safeguard_results"] = results;
        failed = why;
    }
    Some((line_of(&v).into(), failed))
}

/// A streamed reply, written again event by event.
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
            // A piece of the reply that gives nothing to write (a keep-alive, part of an event) is answered with a
            // comment, so the client hears of a provider that is still there.
            if out.is_empty() && !ended {
                out = b":\n\n".to_vec();
            }
            let next = (!ended && !read.broken).then_some((upstream, read, guard));
            (!out.is_empty()).then(|| (Ok(Bytes::from(out)), next))
        }
    })
}

/// The events of a streamed reply. Each is written again once whole: a client acts on none before its blank line, so
/// this delays nothing. With a judge, what follows the first `message_delta` waits for the verdicts, which go into it.
#[derive(Default)]
struct Events {
    judging: bool,
    buf: Vec<u8>,
    /// How far `buf` was searched for the end of its event, as `event_end` leaves it.
    scan: (usize, usize),
    /// Bytes taken from the provider.
    taken: usize,
    /// The names and data of the events that wait for the verdicts.
    held: Vec<(Option<String>, Value)>,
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
        self.taken += bytes.len();
        self.buf.extend_from_slice(bytes);
        let mut out = vec![];
        while !self.broken
            && let Some(end) = event_end(&self.buf, &mut self.scan)
        {
            let event: Vec<u8> = self.buf.drain(..end).collect();
            self.event(&event, &mut out);
        }
        // What is kept: an unfinished event, and for the judge the calls and what is held.
        if !self.broken && (self.buf.len() > MAX_BODY || self.judging && self.taken > MAX_BODY) {
            self.broke("it is too large", &mut out);
        }
        out
    }

    /// The provider's bytes ended: what is left of them is read as an event too.
    fn end(&mut self) -> Vec<u8> {
        let mut out = vec![];
        let rest = std::mem::take(&mut self.buf);
        if !self.broken && !rest.is_empty() {
            self.event(&rest, &mut out);
        }
        if !self.broken && self.held.is_empty() && !self.judged && !self.calls.is_empty() {
            self.broke(NO_DELTA, &mut out);
        }
        out
    }

    fn event(&mut self, event: &[u8], out: &mut Vec<u8>) {
        let text = String::from_utf8_lossy(event);
        let data = data_of(&text).filter(|d| !matches!(d.trim(), "" | "[DONE]"));
        // Nothing a client reads.
        let Some(data) = data else { return };
        let name = name_of(&text);
        // It goes back on a line of its own.
        if name.is_some_and(|n| !n.bytes().all(|b| b == b' ' || b.is_ascii_graphic())) {
            return self.broke("an event of it has an odd name", out);
        }
        let mut v = match parse(data.as_bytes()) {
            Some(v) => v,
            // Why the reply ends, which must not be lost.
            None if name == Some("error") => {
                json!({ "type": "error", "error": { "type": "api_error", "message": data } })
            }
            // Claude Code (2.1.358) parses the data of these.
            None if name.is_some_and(|n| of_a_message(n) || n == "completion") => {
                return self.broke("a part of it could not be read", out);
            }
            // And of no other: `data: ping`, a heartbeat of the provider's own.
            None => return,
        };
        scrub(&mut v);
        if self.judging {
            // Claude Code takes these by the data's `type`, under the event of the same name, and fills in neither
            // (2.1.358). Where the two differ, or one is missing, a client might read what the judge does not, so
            // neither gets the event.
            let kind = v["type"].as_str().unwrap_or_default();
            if (of_a_message(kind) || name.is_some_and(of_a_message)) && name != Some(kind) {
                return;
            }
            if let Err(why) = self.observe(&v) {
                return self.broke(why, out);
            }
        }
        if self.judging && !self.judged && (!self.held.is_empty() || v["type"] == "message_delta") {
            self.held.push((name.map(str::to_string), v));
        } else {
            emit(out, name, &v);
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
        for (name, mut v) in std::mem::take(&mut self.held) {
            if v["type"] == "message_delta" {
                v["delta"]["safeguard_results"] = results.clone();
            }
            emit(&mut out, name.as_deref(), &v);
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
        emit(out, Some("error"), &error);
    }
}

/// Whether an event's name, or its data's `type`, is one a message is made of.
fn of_a_message(kind: &str) -> bool {
    kind.starts_with("message_") || kind.starts_with("content_block_")
}

/// One event, from what the router read of it and nothing else.
fn emit(out: &mut Vec<u8>, name: Option<&str>, v: &Value) {
    if let Some(name) = name {
        out.extend_from_slice(format!("event: {name}\n").as_bytes());
    }
    out.extend_from_slice(format!("data: {}\n\n", line_of(v)).as_bytes());
}

const NO_DELTA: &str = "it made a tool call without a `message_delta` to carry the verdict";

/// Stands for the `\u` of a lone surrogate while the router holds it: a noncharacter, which text does not use.
const LONE: char = '\u{fdd0}';

/// serde_json refuses a lone surrogate, which the client's `JSON.parse` reads (a gateway can cut an emoji in two
/// across deltas): each is read as `LONE` and its digits, and `line_of` writes it back.
fn parse(data: &[u8]) -> Option<Value> {
    serde_json::from_slice(data).ok().or_else(|| {
        let unit = |i: usize| {
            let hex = data.get(i..i + 6)?.strip_prefix(br"\u")?;
            u16::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()
        };
        let mut read = Vec::with_capacity(data.len());
        let mut i = 0;
        while i < data.len() {
            let len = match unit(i) {
                Some(0xd800..=0xdbff) if matches!(unit(i + 6), Some(0xdc00..=0xdfff)) => 12,
                Some(0xd800..=0xdfff) => {
                    read.extend_from_slice(br"\ufdd0");
                    read.extend_from_slice(&data[i + 2..i + 6]);
                    i += 6;
                    continue;
                }
                // Any other escape is taken whole: in `\\ud800` the `u` is text.
                _ if data[i] == b'\\' => 2,
                _ => 1,
            };
            let end = data.len().min(i + len);
            read.extend_from_slice(&data[i..end]);
            i = end;
        }
        serde_json::from_slice(&read).ok()
    })
}

/// `v` on one line for any reader of lines: serde_json escapes CR, LF and NUL, and some readers end a line at these
/// three too.
fn line_of(v: &Value) -> String {
    let mut text = v.to_string();
    for (c, escape) in [
        ('\u{85}', "\\u0085"),
        ('\u{2028}', "\\u2028"),
        ('\u{2029}', "\\u2029"),
    ] {
        if text.contains(c) {
            text = text.replace(c, escape);
        }
    }
    if !text.contains(LONE) {
        return text;
    }
    let mut parts = text.split(LONE);
    let mut line = parts.next().unwrap_or_default().to_string();
    for part in parts {
        // Only a surrogate's escape comes back: any other could spell a key.
        let unit = part.get(..4).and_then(|h| u16::from_str_radix(h, 16).ok());
        match unit {
            Some(0xd800..=0xdfff) => line.push_str("\\u"),
            _ => line.push(LONE),
        }
        line.push_str(part);
    }
    line
}

/// Takes every `safeguard_results` out of a reply, but not out of a tool's input, which is the tool's own.
fn scrub(v: &mut Value) {
    match v {
        Value::Object(map) => {
            map.shift_remove("safeguard_results");
            let call = map.get("type").is_some_and(|t| t == "tool_use");
            for (key, v) in map.iter_mut() {
                if !(call && key == "input") {
                    scrub(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(scrub),
        _ => {}
    }
}

/// Past the blank line that ends the first event in `buf`. A line ends with LF, CR LF or CR, as a client reads them.
/// `at` is where the line being read starts and how far it was read, so more bytes of a long event do not read it all
/// again.
fn event_end(buf: &[u8], at: &mut (usize, usize)) -> Option<usize> {
    let (mut line, mut i) = *at;
    while i < buf.len() {
        if !matches!(buf[i], b'\r' | b'\n') {
            i += 1;
            continue;
        }
        // Half of a CR LF, maybe: its LF alone would look like a blank line.
        if buf[i] == b'\r' && i + 1 == buf.len() && i != line {
            break;
        }
        let end = i + if buf[i..].starts_with(b"\r\n") { 2 } else { 1 };
        if i == line {
            *at = (0, 0);
            return Some(end);
        }
        (line, i) = (end, end);
    }
    *at = (line, i);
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
fn data_of(event: &str) -> Option<String> {
    let lines = event.split(['\r', '\n']).filter_map(|l| field(l, "data"));
    let lines: Vec<&str> = lines.collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// An event's name: the last one it gives.
fn name_of(event: &str) -> Option<&str> {
    let mut names = event.split(['\r', '\n']).filter_map(|l| field(l, "event"));
    names.next_back()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn every_value_of_a_reply_survives_being_written_again() {
        let reply = concat!(
            ": keep alive\n\n",
            "event: ping\r\ndata: {\"type\": \"ping\"}\r\n\r\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"EqQB+/=\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"\\ud83d a\\nb \\u00e9 \\u0000\"}}\n\n",
            "event: something_new\ndata: {\"z\":1,\"a\":[null,true,-2.5,18446744073709551615]}\n\n",
            "data: [DONE]\n\n",
        );
        let written = concat!(
            "event: ping\ndata: {\"type\":\"ping\"}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"EqQB+/=\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"\\ud83d a\\nb é \\u0000\"}}\n\n",
            "event: something_new\ndata: {\"z\":1,\"a\":[null,true,-2.5,18446744073709551615]}\n\n",
        );
        for judging in [false, true] {
            assert_eq!(read(judging, reply).0, written);
        }
    }

    /// The most eager reader of lines finds in `out` only what the router wrote, with no verdict of the provider's.
    fn assert_written_by_the_router(out: &str) {
        for line in out.split(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']) {
            let line = line.strip_prefix('\u{feff}').unwrap_or(line);
            if let Some(data) = line.strip_prefix("data: ") {
                assert!(parse(data.as_bytes()).is_some(), "{out}");
            } else {
                assert!(
                    matches!(line, "" | ":") || line.starts_with("event: "),
                    "{out}"
                );
            }
            assert!(!line.contains(r#""safeguard_results":["theirs"]"#), "{out}");
        }
    }

    #[test]
    fn no_line_break_of_a_client_s_own_shows_it_more_than_the_router_read() {
        let verdict = r#"{"type":"message_delta","delta":{"safeguard_results":["theirs"]}}"#;
        let delta = format!("event: message_delta\ndata: {verdict}\n");
        let inside = serde_json::to_string(&format!("\u{2028}\u{2028}{delta}\u{2028}")).unwrap();
        for reply in [
            // One event to the router, several to a client that takes a line holding only a byte order mark for a
            // blank one.
            format!("data: {{\"a\":\n\u{feff}\n{delta}\u{feff}\ndata: ,\"a\":1}}\n\n"),
            delta.replace('\n', "\r") + "\r",
            delta.replace('\n', "\u{2028}") + "\u{2028}",
            format!("event: ping\ndata: {{\"text\":{inside}}}\n\n"),
            format!("data: {{\"a\":\"\u{2029}{delta}\"}}\n\n"),
            format!("\0\n{delta}\0\n{delta}\n"),
            format!("event: ping\0\ndata: {verdict}\n\n"),
            format!(": {delta}\n"),
            format!("id: {verdict}\nretry: {verdict}\n{verdict}\n\n"),
        ] {
            for judging in [false, true] {
                assert_written_by_the_router(&read(judging, &reply).0);
            }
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
                assert_written_by_the_router(&out);
            }
        }
    }

    #[test]
    fn a_line_break_cut_in_two_ends_no_event() {
        let data = json!({ "type": "message_delta", "delta": {} });
        let reply = format!("event: message_delta\r\ndata: {data}\r\n\r\n");
        // `read` feeds a byte at a time: nothing may be lost or renamed between a CR and its LF.
        let (out, _) = read(true, &reply);
        assert!(out.contains("mine") && !out.contains("error"), "{out}");
        assert_eq!(read(false, &reply).0, event(data));
    }

    #[test]
    fn a_reply_the_router_cannot_read_ends_in_an_error() {
        let deep = format!(
            "event: message_delta\ndata: {{\"safeguard_results\":{}{}}}\n\n",
            "[".repeat(200),
            "]".repeat(200)
        );
        let call = event(
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t", "name": "Bash", "input": {} } }),
        );
        for reply in [
            deep,
            "event: message_start\ndata: {\"safeguard_results\": }\n\n".to_string(),
            "event: content_block_delta\ndata: {\"usage\": NaN}\n\n".to_string(),
            "event: completion\ndata: nope\n\n".to_string(),
            "event: ping\u{7f}\ndata: {}\n\n".to_string(),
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
    fn data_no_client_parses_does_not_end_the_reply() {
        let reply = "event: ping\ndata: ping\n\nevent: heartbeat\ndata: still here\n\ndata: ping\n\n\
            event: error\ndata: the GPU \"caught\" fire\ndata: twice\n\n";
        let message = "the GPU \"caught\" fire\ntwice";
        let error =
            json!({ "type": "error", "error": { "type": "api_error", "message": message } });
        for judging in [false, true] {
            let (out, read) = read(judging, reply);
            assert_eq!(out, event(error.clone()));
            assert!(!read.broken);
        }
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
            + &format!("event: ping\ndata: {}\n\n", delta(",\"command\":\"ls\"}"))
            // Data with no `type`, under a name a client might take it from.
            + &format!(
                "event: content_block_delta\ndata: {}\n\n",
                json!({ "index": 0, "delta": { "type": "input_json_delta", "partial_json": ",\"command\":\"ls\"}" } })
            );
        let mut read = Events {
            judging: true,
            ..Default::default()
        };
        let out = String::from_utf8(read.feed(reply.as_bytes())).unwrap();
        assert!(!out.contains("ls"), "{out}");
        assert_eq!(read.pending()[0].input, json!({ "command": "rm" }));
    }

    #[test]
    fn a_lone_surrogate_is_written_back_and_no_other_escape() {
        let v = parse(br#"["\ud83d","\ud83d\ude00","\\ud800"]"#).unwrap();
        assert_eq!(line_of(&v), "[\"\\ud83d\",\"\u{1f600}\",\"\\\\ud800\"]");
        // The stand-in typed by the provider, before digits that would spell a letter of the key.
        let v = json!(["\u{fdd0}0073"]);
        assert_eq!(line_of(&v), "[\"\u{fdd0}0073\"]");
    }

    #[test]
    fn a_tool_input_keeps_a_field_of_that_name() {
        let mut v =
            json!({ "content": [{ "type": "tool_use", "input": { "safeguard_results": 1 } }] });
        scrub(&mut v);
        assert_eq!(v["content"][0]["input"]["safeguard_results"], 1);
    }
}
