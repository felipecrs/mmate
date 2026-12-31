//! What the audit log says about the last stretch of requests: the answer to "is it working".

use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Tokens a reply reports, input counted with the cache.
#[derive(Clone, Copy, Default)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    /// The part of `input` served from the prompt cache.
    pub cache_read: u64,
    /// The part of `input` written to the prompt cache by this request.
    pub cache_write: u64,
}

impl Tokens {
    /// The `usage` object of a reply, or of a stream event (`message_start` nests it in `message`, the Responses
    /// API's last event in `response`).
    fn take(&mut self, v: &Value) {
        let usage = if v["usage"].is_object() {
            &v["usage"]
        } else if v["response"]["usage"].is_object() {
            &v["response"]["usage"]
        } else {
            &v["message"]["usage"]
        };
        let n = |k: &str| usage[k].as_u64();
        // The Responses API's `input_tokens` holds the tokens read from and written to the cache already.
        let detail = |k: &str| usage["input_tokens_details"][k].as_u64();
        if let Some(c) = detail("cached_tokens") {
            self.cache_read = c;
        }
        if let Some(c) = detail("cache_write_tokens") {
            self.cache_write = c;
        }
        if let Some(c) = n("cache_read_input_tokens") {
            self.cache_read = c;
        }
        if let Some(c) = n("cache_creation_input_tokens") {
            self.cache_write = c;
        }
        if let Some(i) = n("input_tokens") {
            self.input = i
                + n("cache_read_input_tokens").unwrap_or(0)
                + n("cache_creation_input_tokens").unwrap_or(0);
        }
        if let Some(o) = n("output_tokens") {
            self.output = o;
        }
        // A reply that is not Anthropic's, read as it came (a chat provider's answer to a request that is not
        // streamed): its prompt count holds the cached tokens already.
        if let Some(o) = n("completion_tokens") {
            self.output = o;
        }
        if let Some(i) = n("prompt_tokens") {
            self.input = i;
            let detail = |k: &str| usage["prompt_tokens_details"][k].as_u64();
            self.cache_read = detail("cached_tokens").unwrap_or(self.cache_read);
            // Only when said here: LiteLLM names a Claude's writes `cache_creation_input_tokens`, read above.
            self.cache_write = detail("cache_write_tokens").unwrap_or(self.cache_write);
        }
    }

    pub fn of(v: &Value) -> Tokens {
        let mut t = Tokens::default();
        t.take(v);
        t
    }

    pub fn of_json(bytes: &[u8]) -> Tokens {
        serde_json::from_slice(bytes)
            .map(|v| Tokens::of(&v))
            .unwrap_or_default()
    }
}

/// Reads token usage out of a reply body as it streams past (SSE lines, or one JSON document).
#[derive(Default)]
pub struct Scan {
    pending: Vec<u8>,
    whole: Vec<u8>,
    tokens: Tokens,
    /// Unknown until the body says something other than blank space.
    sse: Option<bool>,
}

impl Scan {
    pub fn feed(&mut self, chunk: &[u8]) {
        if self.sse.is_none() {
            // A JSON reply can be padded with blank lines.
            let first = chunk.iter().find(|b| !b.is_ascii_whitespace());
            self.sse = first.map(|b| *b != b'{');
        }
        if self.sse != Some(true) {
            self.whole.extend_from_slice(chunk);
            return;
        }
        self.pending.extend_from_slice(chunk);
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            if let Some(data) = line.strip_prefix(b"data:")
                && let Ok(v) = serde_json::from_slice::<Value>(data)
            {
                self.tokens.take(&v);
            }
        }
    }

    pub fn finish(&mut self) -> Tokens {
        if self.sse != Some(true) {
            return Tokens::of_json(&self.whole);
        }
        self.tokens
    }
}

/// Milliseconds since the epoch of `2026-12-08T13:46:34.256Z`.
pub fn parse_iso(s: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, sec) = (n(11..13)?, n(14..16)?, n(17..19)?);
    let ms = n(20..23).unwrap_or(0);
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1000 + ms).ok()
}

/// The last lines of a file, read backwards from its end until `enough` says of a line (newest
/// first) that it is the oldest one needed. They come back in file order, that line included.
pub fn tail(
    path: &std::path::Path,
    mut enough: impl FnMut(&str) -> bool,
) -> std::io::Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    const CHUNK: u64 = 64 * 1024;
    let mut file = std::fs::File::open(path)?;
    let mut end = file.metadata()?.len();
    // The start of a line whose beginning is in the chunk before.
    let mut partial: Vec<u8> = vec![];
    let mut lines = vec![];
    while end > 0 {
        let start = end.saturating_sub(CHUNK);
        let mut chunk = vec![0; (end - start) as usize];
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut chunk)?;
        chunk.extend_from_slice(&partial);
        end = start;
        let mut pieces: Vec<&[u8]> = chunk.split(|b| *b == b'\n').collect();
        let first = if start > 0 { pieces.remove(0) } else { &[] };
        for piece in pieces.into_iter().rev() {
            let line = String::from_utf8_lossy(piece).trim_end().to_string();
            if line.is_empty() {
                continue;
            }
            let done = enough(&line);
            lines.push(line);
            if done {
                lines.reverse();
                return Ok(lines);
            }
        }
        partial = first.to_vec();
    }
    lines.reverse();
    Ok(lines)
}

/// The one key of a line that says where to stop reading: the rest is not worth parsing for it.
#[derive(serde::Deserialize)]
struct At<'a> {
    at: Option<&'a str>,
}

/// The audit lines `rows` needs for a window: read from the end until a request older than the
/// window by an hour, since a line is written when its request ends, which can be well after it
/// started.
pub fn recent(path: &std::path::Path, now_ms: u64, window_ms: u64) -> String {
    tail(path, |line| {
        serde_json::from_str::<At>(line)
            .ok()
            .and_then(|r| r.at.and_then(parse_iso))
            .is_some_and(|at| at.saturating_add(window_ms).saturating_add(3_600_000) < now_ms)
    })
    .map(|l| l.join("\n"))
    .unwrap_or_default()
}

#[derive(Default)]
struct Row {
    requests: u64,
    failed: u64,
    times: Vec<u64>,
    ttfb: Vec<u64>,
    speeds: Vec<f64>,
    /// Requests and speeds by the host that served them, for a router that names it (OpenRouter).
    hosts: BTreeMap<String, (u64, Vec<f64>)>,
    last_ms: u64,
    last_ok: bool,
    last_error: Option<String>,
    last: Value,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

/// The requests `harnesses.claude.stuck` moved in the last `window_ms`, in `session` or in all, and the
/// model of the last one.
pub fn stuck(
    log: &str,
    now_ms: u64,
    window_ms: u64,
    session: Option<&str>,
) -> Option<(String, u64)> {
    let moved: Vec<String> = log
        .lines()
        // Hardly any line has it, and the others need no parsing.
        .filter(|line| line.contains("\"stronger\""))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|r| r["stuck"] == "stronger")
        .filter(|r| {
            let at = r["at"].as_str().and_then(parse_iso);
            at.is_some_and(|at| at.saturating_add(window_ms) >= now_ms)
        })
        .filter(|r| session.is_none_or(|s| r["session"] == s))
        .map(|r| r["model"].as_str().unwrap_or("?").to_string())
        .collect();
    Some((moved.last()?.clone(), moved.len() as u64))
}

/// Whether an audit line is of a request that did not fail. A refusal for the plan's usage limit that
/// another model then answered is not a failure.
pub fn went_well(line: &Value) -> bool {
    line["planLimit"] == true
        || line["status"].as_u64().is_some_and(|s| s < 400) && line["error"].is_null()
}

/// One entry per (target, model) seen in the last `window_ms`, most recently used first.
/// `session` keeps one Claude Code session's requests (the audit log holds them all).
pub fn rows(log: &str, now_ms: u64, window_ms: u64, session: Option<&str>) -> Vec<Value> {
    let mut by: BTreeMap<(String, String), Row> = BTreeMap::new();
    for line in log.lines() {
        let Ok(r) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(at) = r["at"].as_str().and_then(parse_iso) else {
            continue;
        };
        if at.saturating_add(window_ms) < now_ms {
            continue;
        }
        // A request the client left before any reply started (status 0) is neither a success nor a failure.
        if r["status"].as_u64() == Some(0) {
            continue;
        }
        // A cheap token estimate, not a reply: it would inflate requests and drag p50 to zero.
        if r["path"].as_str() == Some("/v1/messages/count_tokens") {
            continue;
        }
        if session.is_some_and(|s| r["session"].as_str() != Some(s)) {
            continue;
        }
        let model = r["model"].as_str().unwrap_or("?");
        // A short name (`big`) is the same row as the model it stands for (`big`).
        let model = match r["handle"].as_str() {
            Some(h) if h.strip_suffix(model).is_some_and(|p| p.ends_with('/')) => h,
            _ => model,
        };
        let key = (
            r["target"].as_str().unwrap_or("?").to_string(),
            model.to_string(),
        );
        let ok = went_well(&r);
        let row = by.entry(key).or_default();
        row.requests += 1;
        row.failed += u64::from(!ok);
        row.times.push(r["totalMs"].as_u64().unwrap_or(0));
        if let Some(t) = r["ttfbMs"].as_u64() {
            row.ttfb.push(t);
        }
        if let Some(t) = r["tokensPerSec"].as_f64() {
            row.speeds.push(t);
        }
        if let Some(host) = r["host"].as_str() {
            let (n, speeds) = row.hosts.entry(host.to_string()).or_default();
            *n += 1;
            speeds.extend(r["tokensPerSec"].as_f64());
        }
        // A line is whatever a router wrote, possibly damaged: a sum saturates, it does not wrap or abort.
        let n = |k: &str| r[k].as_u64().unwrap_or(0);
        row.input = row.input.saturating_add(n("inputTokens"));
        row.output = row.output.saturating_add(n("outputTokens"));
        row.cache_read = row.cache_read.saturating_add(n("cacheReadTokens"));
        row.cache_write = row.cache_write.saturating_add(n("cacheWriteTokens"));
        if at >= row.last_ms {
            row.last_ms = at;
            row.last = r.clone();
            row.last_ok = ok;
            row.last_error = (!ok).then(|| {
                r["error"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("HTTP {}", r["status"]))
            });
        }
    }
    let mut out: Vec<_> = by.into_iter().collect();
    out.sort_by_key(|(_, r)| std::cmp::Reverse(r.last_ms));
    out.into_iter()
        .map(|((target, model), mut r)| {
            r.times.sort_unstable();
            r.ttfb.sort_unstable();
            r.speeds.sort_by(f64::total_cmp);
            let mut hosts: Vec<_> = r.hosts.into_iter().collect();
            hosts.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
            let hosts: Vec<Value> = hosts
                .into_iter()
                .map(|(host, (n, mut speeds))| {
                    speeds.sort_by(f64::total_cmp);
                    json!({ "host": host, "requests": n, "tokensPerSec": speeds.get(speeds.len() / 2) })
                })
                .collect();
            json!({
                "hosts": hosts,
                "ttfbMs": r.ttfb.get(r.ttfb.len() / 2),
                "tokensPerSec": r.speeds.get(r.speeds.len() / 2),
                "target": target,
                "model": model,
                "requests": r.requests,
                "failed": r.failed,
                "p50Ms": r.times[r.times.len() / 2],
                "lastAgoSec": now_ms.saturating_sub(r.last_ms) / 1000,
                "lastOk": r.last_ok,
                "lastError": r.last_error,
                "handle": r.last["handle"],
                "upstreamModel": r.last["upstreamModel"],
                "effort": r.last["effort"],
                "upstreamEffort": r.last["upstreamEffort"],
                "inputTokens": r.input,
                "outputTokens": r.output,
                "cacheReadTokens": r.cache_read,
                "cacheWriteTokens": r.cache_write,
            })
        })
        .collect()
}

/// Requests and tokens answered by Claude (the subscription) and by everything else.
pub fn split(rows: &[Value]) -> Value {
    let sum = |claude: bool| {
        let (mut requests, mut input, mut output) = (0, 0, 0);
        for r in rows
            .iter()
            .filter(|r| (r["target"] == "anthropic") == claude)
        {
            requests += r["requests"].as_u64().unwrap_or(0);
            input += r["inputTokens"].as_u64().unwrap_or(0);
            output += r["outputTokens"].as_u64().unwrap_or(0);
        }
        json!({ "requests": requests, "inputTokens": input, "outputTokens": output })
    };
    json!({ "claude": sum(true), "other": sum(false) })
}

/// List price in dollars per million tokens (input, cache read, output) of the current model of a
/// Claude id's family: <https://platform.claude.com/docs/en/about-claude/pricing>.
pub fn price(claude_id: &str) -> Option<(f64, f64, f64)> {
    [
        // Haiku's price for prompts up to 100,000 tokens.
        ("haiku", (0.10, 0.01, 0.50)),
        ("sonnet", (2.0, 0.10, 10.0)),
        ("opus", (4.0, 0.20, 20.0)),
        ("fable", (8.0, 0.20, 40.0)),
    ]
    .into_iter()
    .find(|(family, _)| claude_id.contains(family))
    .map(|(_, p)| p)
}

/// Marks each non-Claude row with the Claude model it stands in for (`replaces`), found through the
/// delegate aliases that `status` resolved to the row's handle.
pub fn mark_replaced(rows: &mut [Value], delegates: &Value, ids: &[(&str, &str)]) {
    for r in rows.iter_mut().filter(|r| r["target"] != "anthropic") {
        r["replaces"] = ids
            .iter()
            .find(|(alias, _)| delegates[alias]["handle"] == r["handle"])
            .map_or(Value::Null, |(_, id)| json!(id));
    }
}

/// Estimated dollars Claude would have charged for the rows mmate answered: an upper bound,
/// at list price with the same tokens, ignoring what the gateway costs.
pub fn saved(rows: &[Value]) -> f64 {
    rows.iter()
        .filter(|r| r["target"] != "anthropic")
        .filter_map(|r| {
            let (pi, pc, po) = price(r["replaces"].as_str()?)?;
            let n = |k: &str| r[k].as_f64().unwrap_or(0.0);
            let cached = n("cacheReadTokens");
            Some(((n("inputTokens") - cached) * pi + cached * pc + n("outputTokens") * po) / 1e6)
        })
        .sum::<f64>()
        // An empty sum is -0.0, which JSON would print as is.
        + 0.0
}

/// `claude-haiku-5-5 -> LARGE-1 (vendor/model)` or `... -> Claude`.
pub fn route_line(r: &Value) -> String {
    let to = match r["via"].as_str() {
        Some("mmate") => format!(
            "{} ({})",
            r["handle"].as_str().unwrap_or("?"),
            r["upstreamModel"].as_str().unwrap_or("?")
        ),
        _ => "Claude".to_string(),
    };
    format!(
        "session model {} -> {to}",
        r["model"].as_str().unwrap_or("?")
    )
}

pub fn ago(sec: u64) -> String {
    match sec {
        0..60 => format!("{sec}s ago"),
        60..3600 => format!("{}m ago", sec / 60),
        _ => format!("{}h ago", sec / 3600),
    }
}

/// The table `status` prints.
pub fn table(rows: &[Value]) -> String {
    let mut out = format!(
        "{:<14} {:<34} {:>5} {:>5} {:>7} {:>5} {:>5} {:>5}  {}\n",
        "PROVIDER", "MODEL", "REQ", "FAIL", "P50", "READ", "WRITE", "TOK/S", "LAST"
    );
    // Share of the input tokens read from / written to the prompt cache.
    let share = |r: &Value, key: &str| match r["inputTokens"].as_u64().unwrap_or(0) {
        0 => "-".to_string(),
        input => format!("{}%", r[key].as_u64().unwrap_or(0) * 100 / input),
    };
    for r in rows {
        out += &format!(
            "{:<14} {:<34} {:>5} {:>5} {:>6.1}s {:>5} {:>5} {:>5}  {}{}\n",
            r["target"].as_str().unwrap_or(""),
            r["model"].as_str().unwrap_or(""),
            r["requests"].as_u64().unwrap_or(0),
            r["failed"].as_u64().unwrap_or(0),
            r["p50Ms"].as_f64().unwrap_or(0.0) / 1000.0,
            share(r, "cacheReadTokens"),
            share(r, "cacheWriteTokens"),
            r["tokensPerSec"]
                .as_f64()
                .map_or("-".to_string(), |t| format!("{t:.0}")),
            ago(r["lastAgoSec"].as_u64().unwrap_or(0)),
            r["lastError"]
                .as_str()
                .map(|e| format!("  FAILED: {e}"))
                .unwrap_or_default(),
        );
        // Which hosts answered, for a model reached through a router that sends its requests to several.
        let hosts: Vec<String> = r["hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .take(5)
            .map(|h| {
                let speed = h["tokensPerSec"]
                    .as_f64()
                    .map_or(String::new(), |t| format!(", {t:.0} tok/s"));
                format!(
                    "{} ({} req{speed})",
                    h["host"].as_str().unwrap_or("?"),
                    h["requests"]
                )
            })
            .collect();
        if !hosts.is_empty() {
            out += &format!("{:<14} served by {}\n", "", hosts.join(", "));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_reads_back_to_a_request_older_than_the_window_by_an_hour() {
        let path = std::env::temp_dir().join(format!("mmate-recent-{}", std::process::id()));
        let line = |hour| format!(r#"{{"model":"m","at":"2026-12-08T{hour}:00:00.000Z"}}"#);
        std::fs::write(&path, [10, 11, 13, 14].map(line).join("\n")).unwrap();
        let now = parse_iso("2026-12-08T14:00:00.000Z").unwrap();
        assert_eq!(
            recent(&path, now, 3_600_000),
            [11, 13, 14].map(line).join("\n")
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn blank_space_before_a_json_reply_does_not_make_it_a_stream() {
        let mut scan = Scan::default();
        scan.feed(b"\n  ");
        scan.feed(b"{\"usage\":{\"output_tokens\":7}}");
        assert_eq!(scan.finish().output, 7);
    }

    const NOW: &str = "2026-12-08T20:00:00.000Z";

    fn line(at: &str, model: &str, status: u32) -> String {
        format!(
            r#"{{"at":"{at}","target":"t","model":"{model}","status":{status},"totalMs":2000,"error":null}}"#
        )
    }

    #[test]
    fn a_short_name_shares_the_row_of_its_model() {
        let at = "2026-12-08T19:59:00.000Z";
        let with = |model: &str| {
            format!(
                r#"{{"at":"{at}","target":"t","model":"{model}","handle":"big","status":200,"totalMs":2000,"error":null}}"#
            )
        };
        let log = [with("big"), with("big"), with("claude-haiku-5-5")].join("\n");
        let rows = rows(&log, parse_iso(NOW).unwrap(), 3_600_000, None);
        let models: Vec<&str> = rows.iter().map(|r| r["model"].as_str().unwrap()).collect();
        assert_eq!(models.len(), 2, "{models:?}");
        assert!(models.contains(&"big") && models.contains(&"claude-haiku-5-5"));
    }

    #[test]
    fn it_reads_the_usage_of_a_chat_reply_that_was_not_streamed() {
        let t = Tokens::of_json(
            br#"{"usage":{"prompt_tokens":120,"completion_tokens":30,"prompt_tokens_details":{"cached_tokens":100}}}"#,
        );
        assert_eq!((t.input, t.output, t.cache_read), (120, 30, 100));
    }

    #[test]
    fn it_reads_usage_from_a_stream_split_anywhere() {
        let body = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":5,\"output_tokens\":1}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":42}}\n\n";
        let mut scan = Scan::default();
        for piece in body.as_bytes().chunks(7) {
            scan.feed(piece);
        }
        let t = scan.finish();
        assert_eq!((t.input, t.output), (15, 42));
        assert_eq!(
            Tokens::of_json(br#"{"usage":{"input_tokens":3,"output_tokens":4}}"#).output,
            4
        );
    }

    #[test]
    fn it_reports_the_share_of_input_read_from_and_written_to_the_cache() {
        let t = Tokens::of_json(
            br#"{"usage":{"input_tokens":10,"cache_read_input_tokens":60,"cache_creation_input_tokens":30,"output_tokens":4}}"#,
        );
        assert_eq!((t.input, t.cache_read, t.cache_write), (100, 60, 30));
        let log = format!(
            r#"{{"at":"2026-12-08T19:59:00.000Z","target":"t","model":"m","status":200,"totalMs":1,"error":null,"inputTokens":{},"cacheReadTokens":{},"cacheWriteTokens":{}}}"#,
            t.input, t.cache_read, t.cache_write
        );
        let shown = table(&rows(&log, parse_iso(NOW).unwrap(), 3_600_000, None));
        assert!(
            shown.contains("READ") && shown.contains("60%") && shown.contains("30%"),
            "{shown}"
        );
    }

    #[test]
    fn it_keeps_one_session_and_splits_claude_from_the_rest() {
        let log = [
            r#"{"at":"2026-12-08T19:59:00.000Z","target":"anthropic","model":"c","status":200,"totalMs":1,"error":null,"session":"s1","inputTokens":10,"outputTokens":5}"#,
            r#"{"at":"2026-12-08T19:59:01.000Z","target":"gw","model":"LARGE-1","upstreamModel":"u","effort":"max","upstreamEffort":"high","status":200,"totalMs":1,"error":null,"session":"s1","inputTokens":100,"outputTokens":50}"#,
            r#"{"at":"2026-12-08T19:59:02.000Z","target":"gw","model":"LARGE-1","status":200,"totalMs":1,"error":null,"session":"s2","inputTokens":1,"outputTokens":1}"#,
        ]
        .join("\n");
        let rows = rows(&log, parse_iso(NOW).unwrap(), 3_600_000, Some("s1"));
        assert_eq!(rows.len(), 2);
        let split = split(&rows);
        assert_eq!(split["other"]["inputTokens"], 100);
        assert_eq!(split["claude"]["outputTokens"], 5);
        assert_eq!(rows[0]["upstreamEffort"], "high");
    }

    #[test]
    fn it_prices_what_claude_would_have_charged() {
        let rows = [
            json!({"target":"gw","replaces":"claude-sonnet-5-5","inputTokens":1_000_000,"cacheReadTokens":500_000,"outputTokens":100_000}),
            json!({"target":"gw","replaces":null,"inputTokens":9_000_000,"outputTokens":0}),
            json!({"target":"anthropic","replaces":null,"inputTokens":9_000_000,"outputTokens":0}),
        ];
        assert_eq!(price("claude-opus-5-6"), Some((4.0, 0.20, 20.0)));
        assert_eq!(price("claude-fable-5-2"), Some((8.0, 0.20, 40.0)));
        // 0.5M * $2 + 0.5M * $0.1 + 0.1M * $10
        assert!((saved(&rows) - 2.05).abs() < 1e-9);
    }

    #[test]
    fn it_excludes_count_token_estimates() {
        let log = [
            r#"{"at":"2026-12-08T19:49:00.000Z","path":"/v1/messages/count_tokens","target":"t","model":"a","status":200,"totalMs":12,"error":null}"#.to_string(),
            line("2026-12-08T19:50:00.000Z", "a", 200),
            line("2026-12-08T19:55:00.000Z", "b", 200),
        ]
        .join("\n");
        let rows = rows(&log, parse_iso(NOW).unwrap(), 3_600_000, None);
        assert_eq!(rows.len(), 2);
        let a = rows.iter().find(|r| r["model"] == "a").unwrap();
        assert_eq!(a["requests"], 1);
        assert_eq!(a["p50Ms"], 2000);
    }

    #[test]
    fn tail_reads_whole_lines_back_across_chunks() {
        let path = std::env::temp_dir().join(format!("mmate-tail-{}.jsonl", std::process::id()));
        let all: Vec<String> = (0..5000)
            .map(|i| format!("line {i} {}.", "x".repeat(i % 97)))
            .collect();
        std::fs::write(&path, all.join("\n") + "\n").unwrap();
        let mut n = 0;
        let last = tail(&path, |_| {
            n += 1;
            n == 3000
        })
        .unwrap();
        assert_eq!(last, all[2000..]);
        assert_eq!(tail(&path, |_| false).unwrap(), all);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn it_parses_what_the_router_writes() {
        assert_eq!(parse_iso("1970-01-01T00:00:01.500Z"), Some(1500));
        assert_eq!(
            parse_iso("2026-12-08T20:00:00.000Z"),
            Some(1_796_760_000_000)
        );
    }

    #[test]
    fn it_groups_by_model_ignores_old_requests_and_reports_the_latest_outcome() {
        let log = [
            line("2026-12-08T18:00:00.000Z", "old", 200),
            line("2026-12-08T19:50:00.000Z", "a", 200),
            line("2026-12-08T19:55:00.000Z", "a", 429),
            line("2026-12-08T19:59:00.000Z", "b", 200),
        ]
        .join("\n");
        let rows = rows(&log, parse_iso(NOW).unwrap(), 3_600_000, None);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["model"], "b");
        assert_eq!(rows[1]["model"], "a");
        assert_eq!(rows[1]["requests"], 2);
        assert_eq!(rows[1]["failed"], 1);
        assert_eq!(rows[1]["lastOk"], false);
        assert_eq!(rows[1]["lastError"], "HTTP 429");
        assert_eq!(rows[1]["lastAgoSec"], 300);
    }

    #[test]
    fn rows_carry_the_median_speed_and_first_token_wait() {
        let line = |ttfb: u64, tps: f64| {
            format!(
                r#"{{"at":"2026-12-08T19:59:00.000Z","target":"t","model":"m","status":200,"ttfbMs":{ttfb},"totalMs":2000,"tokensPerSec":{tps},"error":null}}"#
            )
        };
        let log = [line(300, 40.0), line(500, 60.0), line(700, 20.0)].join(
            "
",
        );
        let now = parse_iso("2026-12-08T20:00:00.000Z").unwrap();
        let r = &rows(&log, now, 3_600_000, None)[0];
        assert_eq!(r["tokensPerSec"], 40.0);
        assert_eq!(r["ttfbMs"], 500);
        assert!(table(std::slice::from_ref(r)).contains("TOK/S"));
    }

    #[test]
    fn rows_say_which_hosts_answered_and_how_fast() {
        let line = |host: &str, tps: f64| {
            format!(
                r#"{{"at":"2026-12-08T19:59:00.000Z","target":"t","model":"m","status":200,"host":"{host}","totalMs":2000,"tokensPerSec":{tps},"error":null}}"#
            )
        };
        let log = [
            line("Slow", 100.0),
            line("Fast", 480.0),
            line("Fast", 500.0),
        ]
        .join("\n");
        let now = parse_iso("2026-12-08T20:00:00.000Z").unwrap();
        let r = &rows(&log, now, 3_600_000, None)[0];
        assert_eq!(r["hosts"][0]["host"], "Fast");
        assert_eq!(r["hosts"][0]["requests"], 2);
        assert_eq!(r["hosts"][1]["host"], "Slow");
        let text = table(std::slice::from_ref(r));
        assert!(
            text.contains("served by Fast (2 req, 500 tok/s), Slow (1 req, 100 tok/s)"),
            "{text}"
        );
        // A model whose requests name no host has no such line.
        let plain = r#"{"at":"2026-12-08T19:59:00.000Z","target":"t","model":"m","status":200,"totalMs":2000,"error":null}"#;
        let r = &rows(plain, now, 3_600_000, None)[0];
        assert!(!table(std::slice::from_ref(r)).contains("served by"));
    }

    #[test]
    fn the_tokens_of_a_stream_do_not_depend_on_where_the_network_cut_it() {
        let events = [
            json!({ "type": "message_start", "message": { "usage": { "input_tokens": 7, "cache_read_input_tokens": 3, "cache_creation_input_tokens": 2, "output_tokens": 1 } } }),
            json!({ "type": "content_block_delta", "delta": { "type": "text_delta", "text": "é\u{1F600}" } }),
            json!({ "type": "message_delta", "usage": { "output_tokens": 42 } }),
        ];
        let body: String = events
            .iter()
            .map(|e| format!("event: x\ndata: {e}\n\n"))
            .collect();
        let want = |t: Tokens| (t.input, t.output, t.cache_read, t.cache_write);
        let mut r = crate::testkit::Rng(11);
        for crlf in [false, true] {
            let body = if crlf {
                body.replace('\n', "\r\n")
            } else {
                body.clone()
            };
            for cut in 0..=body.len() {
                let mut scan = Scan::default();
                scan.feed(&body.as_bytes()[..cut]);
                scan.feed(&body.as_bytes()[cut..]);
                assert_eq!(
                    want(scan.finish()),
                    (12, 42, 3, 2),
                    "crlf {crlf}, cut {cut}"
                );
            }
            let mut scan = Scan::default();
            let mut at = 0;
            while at < body.len() {
                let to = (at + 1 + r.below(9)).min(body.len());
                scan.feed(&body.as_bytes()[at..to]);
                at = to;
            }
            assert_eq!(
                want(scan.finish()),
                (12, 42, 3, 2),
                "random cuts, crlf {crlf}"
            );
        }
        // One JSON document, however it is cut.
        let whole = json!({ "usage": { "input_tokens": 5, "output_tokens": 6 } }).to_string();
        for cut in 0..=whole.len() {
            let mut scan = Scan::default();
            scan.feed(&whole.as_bytes()[..cut]);
            scan.feed(&whole.as_bytes()[cut..]);
            assert_eq!(want(scan.finish()), (5, 6, 0, 0), "cut {cut}");
        }
    }

    #[test]
    fn a_window_of_everything_keeps_every_row() {
        let log = r#"{"at":"2020-01-01T00:00:00.000Z","target":"p","model":"m","status":200,"totalMs":5,"inputTokens":3}"#;
        let now = parse_iso("2026-12-08T20:00:00.000Z").unwrap();
        for window in [u64::MAX, u64::MAX / 2, 60_000] {
            let rows = rows(log, now, window, None);
            assert_eq!(
                rows.len(),
                usize::from(window > 1_000_000_000),
                "window {window}"
            );
        }
    }
}
