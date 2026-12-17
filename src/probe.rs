//! Measurements against the configured upstreams, straight to them (no router in between), so a
//! question about a gateway ("does this effort level change anything?") has the same repeatable
//! answer next month. Nothing about a gateway lives here: models, endpoints and headers come from
//! the user's config.

mod checks;
pub mod compare;
mod fix;
mod fixtures;
pub mod report;
mod server;
mod wire;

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
    /// Reasoning tokens the API reports (OpenAI format), else the length of the thinking text.
    pub reasoning: Option<u64>,
    pub seconds: f64,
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

/// One request as Claude Code would send it at this level (`-` leaves it out), prepared for the model's provider.
pub async fn call(
    client: &reqwest::Client,
    r: &Resolved<'_>,
    level: &str,
    prompt: &str,
    max_tokens: u64,
) -> Outcome {
    // Providers rate limit per minute: wait and retry instead of reporting a limit as a result.
    let mut waited = 0;
    loop {
        let out = call_once(client, r, level, prompt, max_tokens).await;
        match &out {
            Err(e) if e.starts_with("429") && waited < 4 => {
                waited += 1;
                tokio::time::sleep(Duration::from_secs(20 * waited)).await;
            }
            _ => return out,
        }
    }
}

async fn call_once(
    client: &reqwest::Client,
    r: &Resolved<'_>,
    level: &str,
    prompt: &str,
    max_tokens: u64,
) -> Outcome {
    let mut asked = json!({ "model": r.model.id, "max_tokens": max_tokens, "thinking": { "type": "adaptive" },
        "messages": [{ "role": "user", "content": prompt }] });
    if level != "-" {
        asked["output_config"] = json!({ "effort": level });
    }
    let p = crate::upstream::prepare(r, &asked, &HeaderMap::new(), &env, &credential, false);
    let mut req = client
        .post(&p.url)
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01");
    for (k, v) in &p.headers {
        req = req.header(k, v);
    }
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
    match p.api {
        Api::Chat => Ok(Sample {
            output_tokens: v["usage"]["completion_tokens"].as_u64().ok_or("no usage")?,
            reasoning: v["usage"]["completion_tokens_details"]["reasoning_tokens"].as_u64(),
            seconds,
        }),
        Api::Responses => Ok(Sample {
            output_tokens: v["usage"]["output_tokens"].as_u64().ok_or("no usage")?,
            reasoning: v["usage"]["output_tokens_details"]["reasoning_tokens"].as_u64(),
            seconds,
        }),
        Api::Messages => Ok(Sample {
            output_tokens: v["usage"]["output_tokens"].as_u64().ok_or("no usage")?,
            reasoning: Some(
                v["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["thinking"].as_str())
                    .map(|t| t.len() as u64)
                    .sum(),
            ),
            seconds,
        }),
    }
}

pub struct Row {
    pub handle: String,
    pub api: Api,
    /// Claude Code's level, and the one the model gets for it.
    pub effort: String,
    pub sent: String,
    pub outcomes: Vec<Outcome>,
}

fn median(mut v: Vec<u64>) -> Option<u64> {
    v.sort_unstable();
    v.get(v.len() / 2).copied()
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
        let unit = if self.api == Api::Messages {
            "chars"
        } else {
            "tok"
        };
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
        let unit = if self.api == Api::Messages {
            "chars"
        } else {
            "tok"
        };
        let mut line = format!(
            "{:<12} {:<9} {:<7} -> {:<7} n={} out(min/med/max)={}/{}/{} reasoning({unit}) med={}",
            self.handle,
            match self.api {
                Api::Messages => "messages",
                Api::Chat => "chat",
                Api::Responses => "responses",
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
    let param = r
        .model
        .reasoning
        .as_ref()
        .and_then(|x| x.param.as_deref())
        .unwrap_or(match r.provider.api {
            Api::Chat => "reasoning_effort",
            Api::Responses => "reasoning.effort",
            Api::Messages => "output_config.effort",
        });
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

/// Runs every model x level `samples` times, a few at a time, and prints a row as it completes.
pub async fn effort(
    cfg: &Config,
    args: EffortArgs,
    mut on_row: impl FnMut(&Row),
) -> Result<Vec<Row>, String> {
    let client = client();
    let gate = Arc::new(tokio::sync::Semaphore::new(args.parallel.max(1)));
    let mut rows = vec![];
    for name in &args.models {
        let r = cfg
            .resolve(name)
            .ok_or_else(|| format!("\"{name}\" is not a model in the config"))?;
        for level in &args.levels {
            let mut set = tokio::task::JoinSet::new();
            for _ in 0..args.samples {
                let (client, gate, prompt, level, max) = (
                    client.clone(),
                    gate.clone(),
                    args.prompt.clone(),
                    level.clone(),
                    args.max_tokens,
                );
                let (cfg, handle) = (cfg.clone(), r.handle.to_string());
                set.spawn(async move {
                    let _permit = gate.acquire_owned().await.expect("semaphore");
                    let r = cfg.handle(&handle).expect("handle");
                    call(&client, &r, &level, &prompt, max).await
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
                sent: sent(&r, level),
                outcomes,
            };
            on_row(&row);
            rows.push(row);
        }
    }
    Ok(rows)
}
