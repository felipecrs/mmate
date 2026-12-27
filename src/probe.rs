//! Measurements against the configured upstreams, straight to them (no router in between), so a
//! question about a gateway ("does this effort level change anything?") has the same repeatable
//! answer next month. Nothing about a gateway lives here: models, endpoints and headers come from
//! the user's config.

mod checks;
pub mod compare;
mod fix;
mod fixtures;
mod ladder;
pub mod report;
mod server;
mod wire;
pub use wire::{Block, Reply, Target};

pub use checks::{Event, Finding, Opts, Report, Status, run as battery};

use crate::config::{Api, Config, Resolved};
use axum::http::HeaderMap;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const DEFAULT_PROMPT: &str = "How many integers from 100 to 999 have digits that sum to exactly 12 and contain no zero digit? Work it out carefully and give the final count.";

#[derive(Debug, Clone)]
pub struct Sample {
    pub output_tokens: u64,
    /// Thinking tokens the API reports, else (Messages only) the length of the thinking text.
    pub reasoning: Option<u64>,
    /// The usage field that reported the thinking tokens; None when `reasoning` is a length or missing.
    pub reasoning_field: Option<&'static str>,
    /// Whether the reply carried the thinking itself.
    pub thinking_text: bool,
    /// The temperature sent, if any.
    pub temperature: Option<f64>,
    pub seconds: f64,
}

/// One measurement request.
#[derive(Debug, Clone)]
pub struct Ask<'a> {
    /// Claude Code's level, `off`, or `-` for none.
    pub level: &'a str,
    /// A value sent as it is in the model's reasoning parameter, instead of what `level` maps to.
    pub value: Option<&'a str>,
    /// Pins the temperature: thinking changes with it. A provider that refuses it is asked without.
    pub temperature: Option<f64>,
    pub prompt: &'a str,
    pub max_tokens: u64,
}

pub type Outcome = Result<Sample, String>;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn credential(name: &str) -> Option<String> {
    crate::auth::api_key(name)
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .expect("http client")
}

/// One request as Claude Code would send it, prepared for the model's provider.
pub async fn call(client: &reqwest::Client, r: &Resolved<'_>, ask: &Ask<'_>) -> Outcome {
    let mut ask = ask.clone();
    // Providers rate limit per minute: wait and retry instead of reporting a limit as a result.
    let mut waited = 0;
    loop {
        let out = call_once(client, r, &ask).await;
        match &out {
            Err(e) if e.starts_with("429") && waited < 4 => {
                waited += 1;
                tokio::time::sleep(Duration::from_secs(20 * waited)).await;
            }
            // Some models take no temperature, or only 1 while thinking.
            Err(e)
                if e.starts_with("400")
                    && e.contains("temperature")
                    && ask.temperature.is_some() =>
            {
                ask.temperature = None;
            }
            _ => return out,
        }
    }
}

async fn call_once(client: &reqwest::Client, r: &Resolved<'_>, ask: &Ask<'_>) -> Outcome {
    let mut asked = json!({ "model": r.model.id, "max_tokens": ask.max_tokens, "thinking": { "type": "adaptive" },
        "messages": [{ "role": "user", "content": ask.prompt }] });
    if ask.value.is_none() && ask.level != "-" {
        asked["output_config"] = json!({ "effort": ask.level });
    }
    // A raw value goes in as it is, so a pinned effort must not put its own there.
    let mut model = r.model.clone();
    if ask.value.is_some()
        && let Some(x) = model.reasoning.as_mut()
    {
        x.effort = None;
    }
    let r = Resolved {
        model: &model,
        ..*r
    };
    let mut p = crate::upstream::prepare(&r, &asked, &HeaderMap::new(), &env, &credential, false);
    if let Some(value) = ask.value {
        let param = reasoning_param(&r);
        crate::upstream::set_path(&mut p.body, &param, json!(value));
    }
    // What the config's `body` sets wins, and `drop` is obeyed.
    let dropped = model.drop.as_ref().unwrap_or(&r.provider.drop);
    let (param, pointer) = match r.provider.api {
        Api::Gemini => (
            "generationConfig.temperature",
            "/generationConfig/temperature",
        ),
        _ => ("temperature", "/temperature"),
    };
    if let Some(t) = ask.temperature
        && p.body.pointer(pointer).is_none()
        && !dropped.iter().any(|d| d == "temperature")
    {
        crate::upstream::set_path(&mut p.body, param, json!(t));
    }
    let temperature = p.body.pointer(pointer).and_then(Value::as_f64);
    // `headers` replaces, `header` adds: a second `anthropic-version` would be refused.
    let req = client
        .post(&p.url)
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        .headers(p.headers.clone());
    let started = Instant::now();
    let res = req
        .body(p.body.to_string())
        .send()
        .await
        .map_err(|e| crate::upstream::why(&e))?;
    let status = res.status();
    let text = res.text().await.map_err(|e| crate::upstream::why(&e))?;
    let refused = |text: &str| {
        let v: Value = serde_json::from_str(text).unwrap_or_default();
        format!(
            "{status}: {}",
            v["error"]["message"].as_str().unwrap_or(text)
        )
        .chars()
        .take(160)
        .collect::<String>()
    };
    if !status.is_success() {
        return Err(refused(&text));
    }
    // The Responses API is streamed whatever was asked: the finished response is the last event.
    let v: Value = if p.api == Api::Responses {
        crate::translate::responses::completed(&text).map_err(|e| {
            e["error"]["message"]
                .as_str()
                .unwrap_or("it failed")
                .to_string()
        })?
    } else {
        serde_json::from_str(&text).map_err(|_| refused(&text))?
    };
    if v.get("error").is_some_and(|e| !e.is_null()) {
        return Err(refused(&text));
    }
    let seconds = started.elapsed().as_secs_f64();
    let usage = if p.api == Api::Gemini {
        &v["usageMetadata"]
    } else {
        &v["usage"]
    };
    let count = |field: &'static str| {
        field
            .split('.')
            .try_fold(usage, |at, key| at.get(key))
            .and_then(Value::as_u64)
            .map(|n| (n, field))
    };
    let filled = |v: &Value| match v {
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => false,
    };
    let (output_tokens, reasoning, reasoning_field, thinking_text) = match p.api {
        Api::Chat => {
            let m = &v["choices"][0]["message"];
            let reported = count("completion_tokens_details.reasoning_tokens");
            (
                usage["completion_tokens"].as_u64(),
                reported.map(|x| x.0),
                reported.map(|x| x.1),
                filled(&m["reasoning_content"]) || filled(&m["reasoning"]),
            )
        }
        Api::Responses => {
            let reported = count("output_tokens_details.reasoning_tokens");
            let text = v["output"].as_array().is_some_and(|o| {
                o.iter().any(|i| {
                    i["type"] == "reasoning" && (filled(&i["summary"]) || filled(&i["content"]))
                })
            });
            (
                usage["output_tokens"].as_u64(),
                reported.map(|x| x.0),
                reported.map(|x| x.1),
                text,
            )
        }
        Api::Gemini => {
            let reported = count("thoughtsTokenCount");
            let text = v["candidates"][0]["content"]["parts"]
                .as_array()
                .is_some_and(|a| a.iter().any(|p| p["thought"] == true && filled(&p["text"])));
            // Gemini counts the answer and the thinking apart.
            let written = usage["candidatesTokenCount"]
                .as_u64()
                .map(|n| n + reported.map_or(0, |x| x.0));
            (written, reported.map(|x| x.0), reported.map(|x| x.1), text)
        }
        Api::Messages => {
            // Anthropic reports no thinking tokens: the length of the thinking stands in, unless a gateway does.
            let chars: u64 = v["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["thinking"].as_str())
                .map(|t| t.len() as u64)
                .sum();
            let reported = count("thinking_tokens")
                .or_else(|| count("output_tokens_details.thinking_tokens"))
                .or_else(|| count("output_tokens_details.reasoning_tokens"));
            (
                usage["output_tokens"].as_u64(),
                Some(reported.map_or(chars, |x| x.0)),
                reported.map(|x| x.1),
                chars > 0,
            )
        }
    };
    Ok(Sample {
        output_tokens: output_tokens.ok_or("no usage")?,
        reasoning,
        reasoning_field,
        thinking_text,
        temperature,
        seconds,
    })
}

/// Where the model's reasoning level goes in a request.
fn reasoning_param(r: &Resolved<'_>) -> String {
    r.model
        .reasoning
        .as_ref()
        .and_then(|x| x.param.clone())
        .unwrap_or_else(|| {
            match r.provider.api {
                Api::Chat => "reasoning_effort",
                Api::Responses => "reasoning.effort",
                Api::Messages => "output_config.effort",
                Api::Gemini => "generationConfig.thinkingConfig.thinkingLevel",
            }
            .into()
        })
}

pub struct Row {
    pub handle: String,
    pub api: Api,
    /// Claude Code's level (or a raw value), and what the model gets for it.
    pub effort: String,
    pub sent: String,
    /// The temperature asked for.
    pub temperature: Option<f64>,
    pub outcomes: Vec<Outcome>,
}

fn median(mut v: Vec<u64>) -> Option<u64> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
}

/// What `reasoning` counts: tokens when a usage field said so, else characters of the thinking.
fn unit(ok: &[&Sample]) -> &'static str {
    if ok
        .iter()
        .any(|s| s.reasoning.is_some() && s.reasoning_field.is_none())
    {
        "chars"
    } else {
        "tok"
    }
}

impl Row {
    /// The row in one table cell (`mmate compare`): the median of the tokens the model wrote and, when it says, of
    /// its thinking (tokens, or characters for a Messages provider), or why there is none.
    pub fn cell(&self) -> String {
        let ok: Vec<&Sample> = self
            .outcomes
            .iter()
            .filter_map(|o| o.as_ref().ok())
            .collect();
        let Some(out) = median(ok.iter().map(|s| s.output_tokens).collect()) else {
            return self
                .outcomes
                .iter()
                .find_map(|o| o.as_ref().err())
                .map_or("-".into(), |e| format!("error: {e}"));
        };
        let unit = unit(&ok);
        match median(ok.iter().filter_map(|s| s.reasoning).collect()) {
            Some(r) => format!("{out} tok, thinks {r} {unit}"),
            None => format!("{out} tok"),
        }
    }

    pub fn line(&self) -> String {
        let ok: Vec<&Sample> = self
            .outcomes
            .iter()
            .filter_map(|o| o.as_ref().ok())
            .collect();
        let errors: Vec<&String> = self
            .outcomes
            .iter()
            .filter_map(|o| o.as_ref().err())
            .collect();
        let outs: Vec<u64> = ok.iter().map(|s| s.output_tokens).collect();
        let reasons: Vec<u64> = ok.iter().filter_map(|s| s.reasoning).collect();
        let unit = unit(&ok);
        let mut line = format!(
            "{:<12} {:<9} {:<7} -> {:<7} n={} out(min/med/max)={}/{}/{} reasoning({unit}) med={}",
            self.handle,
            match self.api {
                Api::Messages => "messages",
                Api::Chat => "chat",
                Api::Responses => "responses",
                Api::Gemini => "gemini",
            },
            self.effort,
            self.sent,
            ok.len(),
            outs.iter()
                .min()
                .map(|v| v.to_string())
                .unwrap_or("-".into()),
            median(outs.clone())
                .map(|v| v.to_string())
                .unwrap_or("-".into()),
            outs.iter()
                .max()
                .map(|v| v.to_string())
                .unwrap_or("-".into()),
            median(reasons).map(|v| v.to_string()).unwrap_or("-".into()),
        );
        if ok.iter().any(|s| s.temperature.is_none()) && self.temperature.is_some() {
            line.push_str("  (temperature not sent: refused or dropped)");
        }
        if let Some(e) = errors.first() {
            line.push_str(&format!("  errors={} first: {e}", errors.len()));
        }
        line
    }
}

pub struct EffortArgs {
    /// Handles.
    pub models: Vec<String>,
    /// Claude Code's levels, `off`, or `-` for none.
    pub levels: Vec<String>,
    /// Values sent as they are in the reasoning parameter; when given, `levels` is ignored and a row with none
    /// comes first.
    pub values: Vec<String>,
    pub temperature: Option<f64>,
    pub samples: usize,
    pub parallel: usize,
    pub max_tokens: u64,
    pub prompt: String,
}

/// What the model is sent for a level, for the table.
fn sent(r: &Resolved<'_>, level: &str) -> String {
    let asked =
        json!({ "model": r.model.id, "output_config": { "effort": level }, "messages": [] });
    let p = crate::upstream::prepare(r, &asked, &HeaderMap::new(), &env, &credential, false);
    let param = reasoning_param(r);
    let found = param.split('.').try_fold(&p.body, |at, key| at.get(key));
    match found {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => p
            .body
            .get("thinking")
            .map(|t| t.to_string())
            .unwrap_or("-".into()),
    }
}

/// Runs every model x level (or raw value) `samples` times, a few at a time, and prints a row as it completes.
pub async fn effort(
    cfg: &Config,
    args: EffortArgs,
    mut on_row: impl FnMut(&Row),
) -> Result<Vec<Row>, String> {
    let client = client();
    let gate = Arc::new(tokio::sync::Semaphore::new(args.parallel.max(1)));
    let asks: Vec<(String, Option<String>)> = if args.values.is_empty() {
        args.levels.iter().map(|l| (l.clone(), None)).collect()
    } else {
        std::iter::once(("-".to_string(), None))
            .chain(args.values.iter().map(|v| (v.clone(), Some(v.clone()))))
            .collect()
    };
    let mut rows = vec![];
    for name in &args.models {
        let r = cfg
            .resolve(name)
            .ok_or_else(|| format!("\"{name}\" is not a model in the config"))?;
        for (level, value) in &asks {
            let mut set = tokio::task::JoinSet::new();
            for _ in 0..args.samples {
                let (client, gate, prompt, level, value) = (
                    client.clone(),
                    gate.clone(),
                    args.prompt.clone(),
                    level.clone(),
                    value.clone(),
                );
                let (temperature, max_tokens) = (args.temperature, args.max_tokens);
                let (cfg, handle) = (cfg.clone(), r.handle.to_string());
                set.spawn(async move {
                    let _permit = gate.acquire_owned().await.expect("semaphore");
                    let r = cfg.handle(&handle).expect("handle");
                    let ask = Ask {
                        level: &level,
                        value: value.as_deref(),
                        temperature,
                        prompt: &prompt,
                        max_tokens,
                    };
                    call(&client, &r, &ask).await
                });
            }
            let mut outcomes = vec![];
            while let Some(done) = set.join_next().await {
                outcomes.push(done.unwrap_or_else(|e| Err(e.to_string())));
            }
            let row = Row {
                handle: r.handle.to_string(),
                api: r.provider.api,
                effort: level.clone(),
                sent: value.clone().unwrap_or_else(|| sent(&r, level)),
                temperature: args.temperature,
                outcomes,
            };
            on_row(&row);
            rows.push(row);
        }
    }
    Ok(rows)
}
