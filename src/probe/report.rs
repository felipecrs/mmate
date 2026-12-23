//! What `mmate probe` prints: a line per finding as it is made, then the config to paste.

use super::checks::{Finding, Report, Status};
use crate::config::Config;
use serde_json::{Value, json};

/// The lines of one finding, indented under its group.
pub fn lines(f: &Finding) -> Vec<String> {
    let mut out = vec![format!("  {:<5} {:<13} {}", f.status.word(), f.id, f.title)];
    for d in &f.detail {
        out.push(format!("        {d}"));
    }
    if let Some(fix) = &f.fix {
        out.push(format!("        fix: {} ({})", describe(fix), f.proof));
    }
    for a in &f.advice {
        out.push(format!("        server: {a}"));
    }
    out
}

fn describe(p: &super::fix::Patch) -> String {
    let mut parts = vec![];
    if !p.drop.is_empty() {
        parts.push(format!("`drop` {}", p.drop.join(", ")));
    }
    for (k, v) in &p.body {
        parts.push(format!("`body.{k}` = {v}"));
    }
    if let Some(v) = &p.max_tokens_param {
        parts.push(format!("`maxTokensParam` = {v}"));
    }
    if let Some(v) = p.max_output {
        parts.push(format!("`maxOutput` = {v}"));
    }
    if let Some(v) = p.context {
        parts.push(format!("`context` = {v}"));
    }
    if let Some(v) = p.vision {
        parts.push(format!("`vision` = {v}"));
    }
    if let Some(v) = &p.reasoning_levels {
        parts.push(format!("`reasoning.levels` = {v:?}"));
    }
    if let Some(r) = &p.reasoning {
        parts.push(format!("`reasoning` = {}", json!(r)));
    }
    if let Some(v) = &p.base_url {
        parts.push(format!("`baseUrl` = {}", crate::upstream::redacted(v)));
    }
    parts.join(", ")
}

pub fn summary(r: &Report) -> String {
    let count = |s: Status| r.findings.iter().filter(|f| f.status == s).count();
    let (ok, warn, fail) = (count(Status::Ok), count(Status::Warn), count(Status::Fail));
    format!(
        "{ok} ok, {warn} warning{}, {fail} failed.",
        if warn == 1 { "" } else { "s" }
    )
}

/// The config to paste, or nothing when no fix was needed.
pub fn config_text(r: &Report, cfg: &Config) -> Option<String> {
    let fragment = r.fix.fragment(cfg, &r.handle);
    (!r.fix.is_empty()).then(|| serde_json::to_string_pretty(&fragment).unwrap_or_default())
}

pub fn to_json(r: &Report, cfg: &Config) -> Value {
    json!({
        "model": r.handle,
        "ok": !r.findings.iter().any(|f| f.status == Status::Fail),
        "findings": r.findings.iter().map(|f| json!({
            "group": f.group, "id": f.id, "status": f.status.word().to_lowercase(), "title": f.title,
            "detail": f.detail, "advice": f.advice,
            "fix": f.fix.as_ref().map(|p| p.fragment(cfg, &r.handle)), "proof": f.fix.as_ref().map(|_| &f.proof),
        })).collect::<Vec<_>>(),
        "config": r.fix.fragment(cfg, &r.handle),
    })
}
