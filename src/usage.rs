//! What the audit log says about the last stretch of requests: the answer to "is it working".

use serde_json::{Value, json};
use std::collections::BTreeMap;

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

#[derive(Default)]
struct Row {
    requests: u64,
    failed: u64,
    times: Vec<u64>,
    last_ms: u64,
    last_ok: bool,
    last_error: Option<String>,
}

/// One entry per (target, model) seen in the last `window_ms`, most recently used first.
pub fn rows(log: &str, now_ms: u64, window_ms: u64) -> Vec<Value> {
    let mut by: BTreeMap<(String, String), Row> = BTreeMap::new();
    for line in log.lines() {
        let Ok(r) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(at) = r["at"].as_str().and_then(parse_iso) else {
            continue;
        };
        if at + window_ms < now_ms {
            continue;
        }
        let key = (
            r["target"].as_str().unwrap_or("?").to_string(),
            r["model"].as_str().unwrap_or("?").to_string(),
        );
        let ok = r["status"].as_u64().is_some_and(|s| s < 400) && r["error"].is_null();
        let row = by.entry(key).or_default();
        row.requests += 1;
        row.failed += u64::from(!ok);
        row.times.push(r["totalMs"].as_u64().unwrap_or(0));
        if at >= row.last_ms {
            row.last_ms = at;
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
            json!({
                "target": target,
                "model": model,
                "requests": r.requests,
                "failed": r.failed,
                "p50Ms": r.times[r.times.len() / 2],
                "lastAgoSec": now_ms.saturating_sub(r.last_ms) / 1000,
                "lastOk": r.last_ok,
                "lastError": r.last_error,
            })
        })
        .collect()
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
        "{:<14} {:<34} {:>5} {:>5} {:>7}  {}\n",
        "TARGET", "MODEL", "REQ", "FAIL", "P50", "LAST"
    );
    for r in rows {
        out += &format!(
            "{:<14} {:<34} {:>5} {:>5} {:>6.1}s  {}{}\n",
            r["target"].as_str().unwrap_or(""),
            r["model"].as_str().unwrap_or(""),
            r["requests"].as_u64().unwrap_or(0),
            r["failed"].as_u64().unwrap_or(0),
            r["p50Ms"].as_f64().unwrap_or(0.0) / 1000.0,
            ago(r["lastAgoSec"].as_u64().unwrap_or(0)),
            r["lastError"]
                .as_str()
                .map(|e| format!("  FAILED: {e}"))
                .unwrap_or_default(),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-08T20:00:00.000Z";

    fn line(at: &str, model: &str, status: u32) -> String {
        format!(
            r#"{{"at":"{at}","target":"t","model":"{model}","status":{status},"totalMs":2000,"error":null}}"#
        )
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
        let rows = rows(&log, parse_iso(NOW).unwrap(), 3_600_000);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["model"], "b");
        assert_eq!(rows[1]["model"], "a");
        assert_eq!(rows[1]["requests"], 2);
        assert_eq!(rows[1]["failed"], 1);
        assert_eq!(rows[1]["lastOk"], false);
        assert_eq!(rows[1]["lastError"], "HTTP 429");
        assert_eq!(rows[1]["lastAgoSec"], 300);
    }
}
