//! One request to a model as a harness would send it, and what came back read the way the harness reads it.
//!
//! The request is the Anthropic one `upstream::prepare` turns into the provider's own, with the model's config
//! applied, so a finding is about what Claude Code would get. A reply is turned into Anthropic events by the same
//! translators the router uses, then read into blocks. An error's own body stays in `raw`, for the limits it names.

use crate::config::{Api, Config};
use axum::http::HeaderMap;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

/// What `raw` keeps of a reply.
const RAW_LIMIT: usize = 256 * 1024;

/// A model and the config it is asked with. A fix is tried by asking again with a changed copy.
#[derive(Clone)]
pub struct Target {
    pub cfg: Config,
    pub handle: String,
    client: reqwest::Client,
    /// What a harness sent with the request, for the headers the provider passes on (`forwardHeaders`).
    pub headers: HeaderMap,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(String),
    Thinking(String),
    /// A tool call: its arguments as the provider sent them, which may not be JSON.
    Tool {
        id: String,
        name: String,
        args: String,
    },
}

impl Block {
    /// The arguments of a tool call as JSON; none is `{}`.
    pub fn input(&self) -> Option<Value> {
        match self {
            Block::Tool { args, .. } if args.trim().is_empty() => Some(json!({})),
            Block::Tool { args, .. } => serde_json::from_str(args).ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct Reply {
    /// 0: no reply came at all.
    pub status: u16,
    /// Why it failed: the provider's message, an error event of the stream, or the transport's error.
    pub error: Option<String>,
    /// The provider's body or stream as it came, cut at a size.
    pub raw: String,
    pub blocks: Vec<Block>,
    /// Anthropic's `stop_reason`.
    pub stop: Option<String>,
    /// The prompt as the provider counted it, cached tokens included.
    pub prompt_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    /// Until the first token and the end.
    pub first_ms: Option<u64>,
    pub total_ms: u64,
    /// When each piece of text, thinking or tool arguments arrived.
    pub deltas: Vec<u64>,
}

impl Reply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status) && self.error.is_none()
    }

    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn thinking(&self) -> String {
        self.blocks
            .iter()
            .filter_map(|b| match b {
                Block::Thinking(t) => Some(t.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn calls(&self) -> Vec<&Block> {
        self.blocks
            .iter()
            .filter(|b| matches!(b, Block::Tool { .. }))
            .collect()
    }

    /// Why it failed, for a person: the message, or what is known about the reply.
    pub fn why(&self) -> String {
        let text = self.error.clone().unwrap_or_else(|| {
            if self.status == 0 {
                "no reply".into()
            } else {
                format!("status {}", self.status)
            }
        });
        let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text: String = text.chars().take(300).collect();
        if (400..600).contains(&self.status) {
            format!("{}: {text}", self.status)
        } else {
            text
        }
    }

    /// Tokens per second while the model writes, after its first token.
    pub fn tokens_per_sec(&self) -> Option<f64> {
        let (out, first) = (self.output_tokens?, self.first_ms?);
        let seconds = self.total_ms.saturating_sub(first) as f64 / 1000.0;
        (out >= 8 && seconds > 0.2).then_some(out as f64 / seconds)
    }
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

impl Target {
    pub fn new(cfg: Config, handle: String) -> Target {
        Target {
            cfg,
            handle,
            // As the router does: a redirect would carry a key header to another host.
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("http client"),
            headers: HeaderMap::new(),
        }
    }

    /// The same target with another config.
    pub fn with(&self, cfg: Config) -> Target {
        Target {
            cfg,
            handle: self.handle.clone(),
            client: self.client.clone(),
            headers: self.headers.clone(),
        }
    }

    fn prepare(&self, anthropic: &Value) -> Option<crate::upstream::Prepared> {
        let r = self.cfg.handle(&self.handle)?;
        Some(crate::upstream::prepare(
            &r,
            anthropic,
            &self.headers,
            &env,
            &crate::auth::api_key,
            false,
        ))
    }

    /// `GET <baseUrl>/<path>` with the provider's headers.
    pub async fn get(&self, path: &str, limit: Duration) -> Result<(u16, String), String> {
        let r = self.cfg.handle(&self.handle).ok_or("no such model")?;
        let probe = json!({ "max_tokens": 1, "messages": [{ "role": "user", "content": "hi" }] });
        let p = self.prepare(&probe).ok_or("no such model")?;
        let url = match r.provider.api {
            Api::Messages => r.provider.url(&format!("/v1/{path}")),
            // Google lists 50 unless asked for more.
            Api::Gemini if path == "models" => r.provider.url("/models?pageSize=1000"),
            _ => r.provider.url(&format!("/{path}")),
        };
        let mut req = self.client.get(url).timeout(limit);
        for (k, v) in &p.headers {
            req = req.header(k, v);
        }
        let res = req.send().await.map_err(|e| crate::upstream::why(&e))?;
        let status = res.status().as_u16();
        let text = res.text().await.map_err(|e| crate::upstream::why(&e))?;
        Ok((status, text))
    }

    /// A request to the server's own endpoints (`/props`, `/api/show`), which live at the root, not under `baseUrl`.
    pub async fn root(
        &self,
        path: &str,
        post: Option<Value>,
        limit: Duration,
    ) -> Result<(u16, String), String> {
        let r = self.cfg.handle(&self.handle).ok_or("no such model")?;
        let base = &r.provider.base_url;
        let authority_end = base
            .find("://")
            .map(|i| i + 3)
            .and_then(|i| base[i..].find('/').map(|j| i + j))
            .unwrap_or(base.len());
        let url = format!("{}{path}", &base[..authority_end]);
        let probe = json!({ "max_tokens": 1, "messages": [{ "role": "user", "content": "hi" }] });
        let p = self.prepare(&probe).ok_or("no such model")?;
        let mut req = match post {
            Some(body) => self
                .client
                .post(url)
                .header("content-type", "application/json")
                .body(body.to_string()),
            None => self.client.get(url),
        }
        .timeout(limit);
        for (k, v) in &p.headers {
            req = req.header(k, v);
        }
        let res = req.send().await.map_err(|e| crate::upstream::why(&e))?;
        let status = res.status().as_u16();
        let text = res.text().await.map_err(|e| crate::upstream::why(&e))?;
        Ok((status, text.chars().take(RAW_LIMIT).collect()))
    }

    /// Sends the request, streamed or not, and reads the reply. A provider that rate limits is waited for, since the
    /// probe is not what it is measuring.
    pub async fn ask(&self, anthropic: &Value, stream: bool, limit: Duration) -> Reply {
        let mut waited = 0;
        loop {
            let mut reply = self.ask_once(anthropic, stream, limit).await;
            if reply.status != 429 || waited >= 3 {
                // A chat provider was told long tool names shortened.
                let tools = crate::translate::callable_tools(anthropic);
                for b in &mut reply.blocks {
                    if let Block::Tool { name, .. } = b {
                        *name = crate::translate::long_name(name, &tools).to_string();
                    }
                }
                return reply;
            }
            waited += 1;
            tokio::time::sleep(Duration::from_secs(5 * waited)).await;
        }
    }

    async fn ask_once(&self, anthropic: &Value, stream: bool, limit: Duration) -> Reply {
        let mut anthropic = anthropic.clone();
        anthropic["stream"] = json!(stream);
        let Some(p) = self.prepare(&anthropic) else {
            return Reply {
                error: Some(format!("no model {}", self.handle)),
                ..Reply::default()
            };
        };
        let id = self
            .cfg
            .handle(&self.handle)
            .map(|r| r.model.id.clone())
            .unwrap_or_default();
        // The provider's own headers replace these, as in the router: a second `anthropic-version` would be refused.
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("content-type", "application/json".parse().expect("header"));
        headers.insert("anthropic-version", "2023-06-01".parse().expect("header"));
        headers.extend(p.headers.clone());
        let req = self.client.post(&p.url).timeout(limit).headers(headers);
        let started = Instant::now();
        let ms = |s: &Instant| s.elapsed().as_millis() as u64;
        let mut res = match req.body(p.body.to_string()).send().await {
            Ok(r) => r,
            Err(e) => {
                return Reply {
                    error: Some(crate::upstream::why(&e)),
                    total_ms: ms(&started),
                    ..Reply::default()
                };
            }
        };
        let mut reply = Reply {
            status: res.status().as_u16(),
            ..Reply::default()
        };
        if !res.status().is_success() {
            let body = res.bytes().await.unwrap_or_default();
            reply.error = Some(
                crate::translate::chat::error(reply.status, &body)["error"]["message"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            );
            reply.raw = String::from_utf8_lossy(&body[..body.len().min(RAW_LIMIT)]).into_owned();
            reply.total_ms = ms(&started);
            return reply;
        }
        if !stream {
            let body = match res.bytes().await {
                Ok(b) => b,
                Err(e) => {
                    reply.error = Some(crate::upstream::why(&e));
                    reply.total_ms = ms(&started);
                    return reply;
                }
            };
            reply.total_ms = ms(&started);
            reply.raw = String::from_utf8_lossy(&body[..body.len().min(RAW_LIMIT)]).into_owned();
            read_message(&mut reply, &body, p.api, &id);
            return reply;
        }
        let mut translator = Translator::new(p.api, &id);
        let mut events = Events::default();
        loop {
            match res.chunk().await {
                Ok(Some(chunk)) => {
                    if reply.raw.len() < RAW_LIMIT {
                        reply.raw.push_str(&String::from_utf8_lossy(&chunk));
                    }
                    let now = ms(&started);
                    events.feed(&translator.feed(&chunk), now);
                }
                Ok(None) => break,
                Err(e) => {
                    reply.error = Some(crate::upstream::why(&e));
                    break;
                }
            }
        }
        reply.total_ms = ms(&started);
        let tail = translator.finish();
        events.feed(&tail, reply.total_ms);
        events.into_reply(&mut reply);
        reply
    }
}

/// The provider's stream, turned into Anthropic's events by the translator of its API.
enum Translator {
    Chat(crate::translate::chat::Stream),
    Responses(crate::translate::responses::Stream),
    Gemini(crate::translate::gemini::Stream),
    Messages,
}

impl Translator {
    fn new(api: Api, model: &str) -> Translator {
        match api {
            Api::Chat => Translator::Chat(crate::translate::chat::Stream::new(model, false)),
            Api::Responses => {
                Translator::Responses(crate::translate::responses::Stream::new(model, false))
            }
            Api::Gemini => Translator::Gemini(crate::translate::gemini::Stream::new(model, false)),
            Api::Messages => Translator::Messages,
        }
    }
    fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Translator::Chat(s) => s.feed(bytes),
            Translator::Responses(s) => s.feed(bytes),
            Translator::Gemini(s) => s.feed(bytes),
            Translator::Messages => bytes.to_vec(),
        }
    }
    fn finish(&mut self) -> Vec<u8> {
        match self {
            Translator::Chat(s) => s.finish(),
            Translator::Responses(s) => s.finish(),
            Translator::Gemini(s) => s.finish(),
            Translator::Messages => vec![],
        }
    }
}

/// Anthropic's events, read as they come.
#[derive(Default)]
struct Events {
    buffer: Vec<u8>,
    blocks: Vec<Block>,
    stop: Option<String>,
    prompt: Option<u64>,
    cached: Option<u64>,
    output: Option<u64>,
    error: Option<String>,
    first: Option<u64>,
    deltas: Vec<u64>,
}

impl Events {
    fn feed(&mut self, bytes: &[u8], now: u64) {
        // A server may end its lines with CRLF.
        self.buffer
            .extend(bytes.iter().copied().filter(|b| *b != b'\r'));
        while let Some(end) = self.buffer.windows(2).position(|w| w == b"\n\n") {
            let event: Vec<u8> = self.buffer.drain(..end + 2).collect();
            let text = String::from_utf8_lossy(&event);
            let data = text
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(str::trim)
                .collect::<String>();
            if let Ok(v) = serde_json::from_str::<Value>(&data) {
                self.event(&v, now);
            }
        }
    }

    fn event(&mut self, v: &Value, now: u64) {
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                let u = &v["message"]["usage"];
                self.usage(u);
            }
            "content_block_start" => {
                let b = &v["content_block"];
                self.blocks.push(match b["type"].as_str().unwrap_or("") {
                    "thinking" => Block::Thinking(b["thinking"].as_str().unwrap_or("").into()),
                    "tool_use" => Block::Tool {
                        id: b["id"].as_str().unwrap_or("").into(),
                        name: b["name"].as_str().unwrap_or("").into(),
                        args: String::new(),
                    },
                    _ => Block::Text(b["text"].as_str().unwrap_or("").into()),
                });
            }
            "content_block_delta" => {
                let d = &v["delta"];
                let piece = d["text"]
                    .as_str()
                    .or(d["thinking"].as_str())
                    .or(d["partial_json"].as_str());
                if let Some(piece) = piece {
                    if !piece.is_empty() {
                        self.first.get_or_insert(now);
                        self.deltas.push(now);
                    }
                    match (self.blocks.last_mut(), d["type"].as_str()) {
                        (Some(Block::Text(t)), Some("text_delta")) => t.push_str(piece),
                        (Some(Block::Thinking(t)), Some("thinking_delta")) => t.push_str(piece),
                        (Some(Block::Tool { args, .. }), Some("input_json_delta")) => {
                            args.push_str(piece)
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(s) = v["delta"]["stop_reason"].as_str() {
                    self.stop = Some(s.into());
                }
                self.usage(&v["usage"]);
            }
            "error" => {
                self.error = Some(
                    v["error"]["message"]
                        .as_str()
                        .unwrap_or("the stream failed")
                        .into(),
                )
            }
            _ => {}
        }
    }

    fn usage(&mut self, u: &Value) {
        let (input, cached) = (
            u["input_tokens"].as_u64(),
            u["cache_read_input_tokens"].as_u64(),
        );
        if let Some(input) = input.filter(|i| *i > 0) {
            let written = u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
            self.prompt = Some(input + cached.unwrap_or(0) + written);
        }
        if let Some(c) = cached {
            self.cached = Some(c);
        }
        if let Some(o) = u["output_tokens"].as_u64().filter(|o| *o > 0) {
            self.output = Some(o);
        }
    }

    fn into_reply(self, reply: &mut Reply) {
        reply.blocks = self.blocks;
        reply.stop = self.stop;
        reply.prompt_tokens = self.prompt;
        reply.cached_tokens = self.cached;
        reply.output_tokens = self.output;
        reply.first_ms = self.first;
        reply.deltas = self.deltas;
        if reply.error.is_none() {
            reply.error = self.error;
        }
    }
}

/// A reply that was not streamed: the provider's body turned into the Anthropic message.
fn read_message(reply: &mut Reply, body: &[u8], api: Api, model: &str) {
    let v = match serde_json::from_slice::<Value>(body) {
        Ok(v) => v,
        // A Responses provider may answer in events even when it was not asked to stream.
        Err(_) if api == Api::Responses => {
            match crate::translate::responses::completed(&String::from_utf8_lossy(body)) {
                Ok(v) => v,
                Err(e) => {
                    reply.error = e["error"]["message"].as_str().map(str::to_string);
                    return;
                }
            }
        }
        Err(_) => {
            let text = String::from_utf8_lossy(&body[..body.len().min(200)]).into_owned();
            reply.error = Some(if text.trim_start().starts_with('<') {
                "the reply is a web page, not the API's JSON".into()
            } else {
                format!("the reply is not JSON: {}", text.trim())
            });
            return;
        }
    };
    if let Some(e) = crate::translate::chat::failure(&v) {
        reply.error = e["error"]["message"].as_str().map(str::to_string);
        return;
    }
    let message = match api {
        Api::Chat => crate::translate::chat::response(&v, model),
        Api::Responses => crate::translate::responses::response(&v, model),
        Api::Gemini => match crate::translate::gemini::response(&v, model) {
            Ok((message, _)) => message,
            Err(e) => {
                reply.error = e["error"]["message"].as_str().map(str::to_string);
                return;
            }
        },
        Api::Messages => v,
    };
    for b in message["content"].as_array().into_iter().flatten() {
        reply.blocks.push(match b["type"].as_str().unwrap_or("") {
            "thinking" => Block::Thinking(b["thinking"].as_str().unwrap_or("").into()),
            "tool_use" => Block::Tool {
                id: b["id"].as_str().unwrap_or("").into(),
                name: b["name"].as_str().unwrap_or("").into(),
                args: match &b["input"] {
                    Value::Null => String::new(),
                    // A translator keeps arguments that are not JSON as text.
                    input if api != Api::Messages => crate::translate::chat::arguments_of(input),
                    input => input.to_string(),
                },
            },
            _ => Block::Text(b["text"].as_str().unwrap_or("").into()),
        });
    }
    reply.stop = message["stop_reason"].as_str().map(str::to_string);
    let u = &message["usage"];
    let cached = u["cache_read_input_tokens"].as_u64();
    reply.cached_tokens = cached;
    reply.prompt_tokens = u["input_tokens"]
        .as_u64()
        .filter(|i| *i > 0)
        .map(|i| i + cached.unwrap_or(0) + u["cache_creation_input_tokens"].as_u64().unwrap_or(0));
    reply.output_tokens = u["output_tokens"].as_u64().filter(|o| *o > 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_translated_reply_with_broken_arguments_has_no_input() {
        let body = br#"{"choices":[{"message":{"tool_calls":[{"id":"c","function":{"name":"ls","arguments":"{\"a\""}}]},"finish_reason":"tool_calls"}]}"#;
        let mut reply = Reply::default();
        read_message(&mut reply, body, Api::Chat, "m");
        let call = &reply.blocks[0];
        assert!(call.input().is_none(), "{call:?}");
    }
}
