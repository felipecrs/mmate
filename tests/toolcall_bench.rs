//! The tool call benchmark (`bench/toolcalls/README.md`): how well a model makes Claude Code's own tool
//! calls, through the router.
//!
//! `cargo test --test toolcall_bench` checks the cases, the grader and the pipeline against a scripted
//! model. `mise run bench-toolcalls` (ignored test) asks the models you name in `BENCH_MODELS`, within a
//! request budget, and keeps what they answered so a second run asks only for what is new.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, Response};
use futures_util::StreamExt;
use mmate::config::Config;
use mmate::router;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/bench/toolcalls");

// ---- Cases -----------------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    why: String,
    tags: Vec<String>,
    /// `{"user": text}`, `{"read": path}` (the agent read a fixture file), or
    /// `{"assistant": text, "calls": [{name, input, result, error}]}`; the last turn leaves the model to answer.
    turns: Vec<Value>,
    expect: Expect,
    /// A reply that passes, where the wants alone do not say it (edits, writes, a search with no input given).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    golden: Vec<Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Expect {
    /// An answer, no tool call.
    #[serde(default)]
    none: bool,
    /// Calls the reply must hold (in any order); read-only extras are fine.
    #[serde(default)]
    calls: Vec<Want>,
    /// What a fixture file must hold after the reply's edits, checked only if the reply wrote it.
    #[serde(default)]
    files: BTreeMap<String, Check>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Want {
    /// A tool name, or a list of acceptable ones; `shell` is Bash or PowerShell.
    tool: Value,
    /// Per input field: a value, a list of acceptable values, or `~text` (contains, any case).
    #[serde(default)]
    input: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Check {
    #[serde(default)]
    contains: Vec<String>,
    #[serde(default)]
    excludes: Vec<String>,
}

fn load_cases() -> Vec<Case> {
    let mut files: Vec<_> = std::fs::read_dir(format!("{DIR}/cases"))
        .expect("bench/toolcalls/cases")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    files
        .iter()
        .flat_map(|p| {
            let text = std::fs::read_to_string(p).unwrap();
            serde_json::from_str::<Vec<Case>>(&text)
                .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        })
        .collect()
}

fn load_fixtures() -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(format!("{DIR}/fixtures.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// What the cases need of a Claude Code: its tools and system prompt (`bench/toolcalls/capture.mjs`).
struct Ctx {
    tools: Vec<Value>,
    system: Value,
    /// Text blocks Claude Code puts before the prompt in the first user message, and the environment it
    /// sends as a message of its own right after.
    context: Vec<Value>,
    environment: Vec<Value>,
    cwd: String,
    version: String,
    /// Of everything Claude Code sent that a case does not hold: another one asks again.
    digest: String,
    files: BTreeMap<String, String>,
}

fn load_ctx() -> Ctx {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/bench/toolcalls/.capture/claude-code.json"
    );
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|_| panic!("run `node bench/toolcalls/capture.mjs` first ({path})"));
    let c: Value = serde_json::from_str(&text).unwrap();
    Ctx {
        tools: c["tools"].as_array().unwrap().clone(),
        system: c["system"].clone(),
        context: c["context"].as_array().cloned().unwrap_or_default(),
        environment: c["environment"].as_array().cloned().unwrap_or_default(),
        cwd: c["cwd"].as_str().unwrap().to_string(),
        version: c["version"].as_str().unwrap().to_string(),
        digest: Sha256::digest(text.as_bytes())
            .iter()
            .take(8)
            .map(|b| format!("{b:02x}"))
            .collect(),
        files: load_fixtures(),
    }
}

fn subst(v: &mut Value, cwd: &str) {
    match v {
        Value::String(s) => *s = s.replace("{cwd}", cwd),
        Value::Array(a) => a.iter_mut().for_each(|x| subst(x, cwd)),
        Value::Object(o) => o.values_mut().for_each(|x| subst(x, cwd)),
        _ => {}
    }
}

fn with_cwd(case: &Case, cwd: &str) -> Case {
    let mut v = serde_json::to_value(case).unwrap();
    subst(&mut v, cwd);
    serde_json::from_value(v).unwrap()
}

fn norm(path: &str) -> String {
    path.replace('\\', "/")
}

/// `path` relative to `cwd`, if it is inside it.
fn rel_of(path: &str, cwd: &str) -> Option<String> {
    let (p, c) = (norm(path), norm(cwd));
    let prefix = format!("{}/", c.trim_end_matches('/'));
    p.to_lowercase()
        .starts_with(&prefix.to_lowercase())
        .then(|| p[prefix.len()..].to_string())
}

/// What Claude Code's Read returns: `cat -n`.
fn cat_n(content: &str) -> String {
    content
        .lines()
        .enumerate()
        .map(|(i, l)| format!("{:>6}\t{l}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

fn shells(tools: &[Value]) -> Vec<String> {
    ["Bash", "PowerShell"]
        .into_iter()
        .filter(|s| tools.iter().any(|t| t["name"] == *s))
        .map(String::from)
        .collect()
}

/// The conversation of a case as Claude Code sends it, and the files the agent has read in it.
fn dialog(case: &Case, ctx: &Ctx) -> (Vec<Value>, BTreeSet<String>) {
    let shell = shells(&ctx.tools).first().cloned().unwrap_or("Bash".into());
    let join = |rel: &str| {
        let sep = if ctx.cwd.contains('\\') { "\\" } else { "/" };
        format!("{}{sep}{}", ctx.cwd, rel.replace('/', sep))
    };
    let mut messages: Vec<Value> = vec![];
    let mut read = BTreeSet::new();
    let mut n = 0;
    for turn in &case.turns {
        if let Some(t) = turn["user"].as_str() {
            let first = messages.is_empty();
            let mut content = if first { ctx.context.clone() } else { vec![] };
            content.push(json!({ "type": "text", "text": t }));
            messages.push(json!({ "role": "user", "content": content }));
            if first && !ctx.environment.is_empty() {
                messages.push(json!({ "role": "system", "content": ctx.environment }));
            }
            continue;
        }
        let mut calls: Vec<Value> = vec![];
        if let Some(rel) = turn["read"].as_str() {
            calls.push(json!({ "name": "Read", "input": { "file_path": join(rel) }, "result": format!("@read:{rel}") }));
        }
        calls.extend(turn["calls"].as_array().cloned().unwrap_or_default());
        let mut uses = vec![];
        let mut results = vec![];
        for c in &calls {
            n += 1;
            let id = format!("toolu_bench_{n}");
            let name = match c["name"].as_str().unwrap() {
                "shell" => shell.clone(),
                other => other.to_string(),
            };
            let path = c["input"]["file_path"].as_str();
            if let (true, Some(rel)) = (name == "Read", path.and_then(|p| rel_of(p, &ctx.cwd))) {
                read.insert(rel);
            }
            uses.push(json!({ "type": "tool_use", "id": id, "name": name, "input": c["input"] }));
            let result = c["result"].as_str().unwrap_or("");
            let result = match result.strip_prefix("@read:") {
                Some(rel) => cat_n(&ctx.files[rel]),
                None => result.to_string(),
            };
            results.push(json!({ "type": "tool_result", "tool_use_id": id, "content": result, "is_error": c["error"].as_bool().unwrap_or(false) }));
        }
        let mut content = vec![];
        if let Some(t) = turn["assistant"].as_str().filter(|t| !t.is_empty()) {
            content.push(json!({ "type": "text", "text": t }));
        }
        content.extend(uses);
        messages.push(json!({ "role": "assistant", "content": content }));
        if !results.is_empty() {
            messages.push(json!({ "role": "user", "content": results }));
        }
    }
    (messages, read)
}

// ---- The reply -------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Call {
    name: String,
    input: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    bad_json: bool,
}

#[derive(Debug, Default)]
struct Reply {
    calls: Vec<Call>,
    text: String,
    error: Option<String>,
    status: u16,
    input_tokens: u64,
    output_tokens: u64,
}

/// The Anthropic stream the router sends: text and tool_use blocks, in order.
fn parse_sse(body: &str) -> Reply {
    enum Block {
        Text(String),
        Tool(String, String),
        Other,
    }
    let mut blocks: BTreeMap<u64, Block> = BTreeMap::new();
    let mut reply = Reply {
        status: 200,
        ..Default::default()
    };
    for line in body.lines() {
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let Ok(e) = serde_json::from_str::<Value>(data.trim()) else {
            continue;
        };
        let index = e["index"].as_u64().unwrap_or(0);
        match e["type"].as_str().unwrap_or("") {
            "message_start" => {
                reply.input_tokens = e["message"]["usage"]["input_tokens"].as_u64().unwrap_or(0)
            }
            "message_delta" => {
                // A provider that reports its usage at the end puts the prompt tokens here.
                let u = &e["usage"];
                reply.output_tokens = u["output_tokens"].as_u64().unwrap_or(reply.output_tokens);
                reply.input_tokens = u["input_tokens"].as_u64().unwrap_or(reply.input_tokens);
            }
            "error" => {
                reply.error = Some(
                    e["error"]["message"]
                        .as_str()
                        .unwrap_or("error")
                        .to_string(),
                )
            }
            "content_block_start" => {
                let b = &e["content_block"];
                blocks.insert(
                    index,
                    match b["type"].as_str() {
                        Some("text") => Block::Text(b["text"].as_str().unwrap_or("").to_string()),
                        Some("tool_use") => {
                            Block::Tool(b["name"].as_str().unwrap_or("").to_string(), String::new())
                        }
                        _ => Block::Other,
                    },
                );
            }
            "content_block_delta" => match (blocks.get_mut(&index), &e["delta"]) {
                (Some(Block::Text(t)), d) => t.push_str(d["text"].as_str().unwrap_or("")),
                (Some(Block::Tool(_, j)), d) => {
                    j.push_str(d["partial_json"].as_str().unwrap_or(""))
                }
                _ => {}
            },
            _ => {}
        }
    }
    for b in blocks.into_values() {
        match b {
            Block::Text(t) => reply.text += &t,
            Block::Tool(name, json) => {
                let parsed = if json.trim().is_empty() {
                    Ok(json!({}))
                } else {
                    serde_json::from_str(&json)
                };
                reply.calls.push(Call {
                    name,
                    bad_json: parsed.is_err(),
                    input: parsed.unwrap_or(Value::String(json)),
                });
            }
            Block::Other => {}
        }
    }
    reply
}

fn error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"]["message"].as_str().map(String::from))
        .unwrap_or_else(|| body.chars().take(300).collect())
}

async fn ask(
    client: &reqwest::Client,
    router: SocketAddr,
    model: &str,
    ctx: &Ctx,
    session: &str,
    messages: Vec<Value>,
) -> Reply {
    let body = json!({ "model": model, "max_tokens": 4096, "stream": true, "system": ctx.system,
        "tools": ctx.tools, "messages": messages });
    let res = client
        .post(format!("http://{router}/v1/messages"))
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01")
        // What Claude Code sends; the router passes it on as the session a provider like opencode Go asks for.
        .header("x-claude-code-session-id", session)
        .body(body.to_string())
        .send()
        .await;
    let failed = |status: u16, error: String| Reply {
        status,
        error: Some(error),
        ..Default::default()
    };
    match res {
        Err(e) => failed(0, e.to_string()),
        Ok(r) => {
            let status = r.status().as_u16();
            let text = r.text().await.unwrap_or_default();
            if status == 200 {
                parse_sse(&text)
            } else {
                failed(status, error_message(&text))
            }
        }
    }
}

// ---- Grading ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    /// Made the calls the case wants.
    Pass,
    /// Valid calls, but not the wanted ones (or an edit that would fail).
    Wrong,
    /// Only reads and searches where an action was wanted: careful, but not the next step.
    Looked,
    /// An unknown tool, or arguments that break the tool's schema.
    Invalid,
    /// Wrote the call into its text instead of calling the tool.
    Leaked,
    /// Answered in words where a call was wanted.
    NoCall,
    /// The request failed.
    Error,
}

/// shortcut: the subset of JSON Schema Claude Code's tools use (type, enum, required, properties, items,
/// additionalProperties, anyOf/oneOf); upgrade to a validator crate if a tool starts using more.
fn check_schema(schema: &Value, v: &Value, at: &str) -> Result<(), String> {
    for key in ["anyOf", "oneOf"] {
        if let Some(options) = schema[key].as_array() {
            let errors: Vec<_> = options.iter().map(|o| check_schema(o, v, at)).collect();
            return match errors.iter().any(Result::is_ok) {
                true => Ok(()),
                false => errors.into_iter().next().unwrap_or(Ok(())),
            };
        }
    }
    if let Some(options) = schema["enum"].as_array().filter(|o| !o.contains(v)) {
        return Err(format!(
            "{at}: {v} is not one of {}",
            Value::Array(options.clone())
        ));
    }
    let types: Vec<&str> = match &schema["type"] {
        Value::String(t) => vec![t],
        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
        _ => vec![],
    };
    let is = |t: &str| match t {
        "string" => v.is_string(),
        "integer" => v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|f| f.fract() == 0.0),
        "number" => v.is_number(),
        "boolean" => v.is_boolean(),
        "array" => v.is_array(),
        "object" => v.is_object(),
        "null" => v.is_null(),
        _ => true,
    };
    if !types.is_empty() && !types.iter().any(|t| is(t)) {
        let got = match v {
            Value::String(_) => "a string",
            Value::Number(_) => "a number",
            Value::Bool(_) => "a boolean",
            Value::Array(_) => "an array",
            Value::Object(_) => "an object",
            Value::Null => "null",
        };
        return Err(format!("{at}: wanted {}, got {got}", types.join("|")));
    }
    if let (Some(obj), Some(props)) = (v.as_object(), schema["properties"].as_object()) {
        for r in schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !obj.contains_key(r) {
                return Err(format!("{at}: missing {r}"));
            }
        }
        for (k, x) in obj {
            match props.get(k) {
                Some(s) => check_schema(s, x, &format!("{at}.{k}"))?,
                None if schema["additionalProperties"] == json!(false) => {
                    return Err(format!("{at}: unknown field {k}"));
                }
                None => {}
            }
        }
    }
    if let (Some(items), Some(s)) = (v.as_array(), schema.get("items")) {
        for (i, x) in items.iter().enumerate() {
            check_schema(s, x, &format!("{at}[{i}]"))?;
        }
    }
    Ok(())
}

fn value_matches(want: &Value, got: &Value, cwd: &str) -> bool {
    match want {
        Value::Array(options) => options.iter().any(|o| value_matches(o, got, cwd)),
        Value::String(w) => {
            let Some(g) = got.as_str() else { return false };
            if let Some(sub) = w.strip_prefix('~') {
                g.to_lowercase().contains(&sub.to_lowercase())
            } else if norm(w)
                .to_lowercase()
                .starts_with(&norm(cwd).to_lowercase())
            {
                norm(g).eq_ignore_ascii_case(&norm(w))
            } else {
                g == w
            }
        }
        Value::Number(n) => got.as_f64() == n.as_f64(),
        other => got == other,
    }
}

fn tool_names(tool: &Value, shells: &[String]) -> Vec<String> {
    let one = |t: &str| match t {
        "shell" => shells.to_vec(),
        t => vec![t.to_string()],
    };
    match tool {
        Value::Array(a) => a.iter().filter_map(Value::as_str).flat_map(one).collect(),
        Value::String(t) => one(t),
        _ => vec![],
    }
}

fn brief(calls: &[Call]) -> String {
    let one = |c: &Call| {
        let s = c.input.to_string();
        format!("{}({})", c.name, s.chars().take(100).collect::<String>())
    };
    if calls.is_empty() {
        "no call".into()
    } else {
        calls.iter().map(one).collect::<Vec<_>>().join(", ")
    }
}

const READ_ONLY: [&str; 3] = ["Read", "Grep", "Glob"];

/// shortcut: a command is looking around when every part of it starts with a known read-only word; a
/// command this misses is graded wrong, never let through. Widen the list when a model's look is missed.
fn looks_around(call: &Call, shells: &[String]) -> bool {
    if READ_ONLY.contains(&call.name.as_str()) {
        return true;
    }
    let Some(command) = call.input["command"]
        .as_str()
        .filter(|_| shells.contains(&call.name))
    else {
        return false;
    };
    const WORDS: [&str; 30] = [
        "ls",
        "dir",
        "pwd",
        "cat",
        "head",
        "tail",
        "find",
        "which",
        "where",
        "echo",
        "tree",
        "stat",
        "wc",
        "type",
        "grep",
        "rg",
        "cd",
        "get-childitem",
        "get-content",
        "test-path",
        "select-string",
        "set-location",
        "get-location",
        "get-command",
        "select-object",
        "sort-object",
        "where-object",
        "format-table",
        "format-list",
        "measure-object",
    ];
    const GIT: [&str; 7] = [
        "status",
        "branch",
        "log",
        "diff",
        "show",
        "rev-parse",
        "remote",
    ];
    // A redirect writes, whatever the word before it.
    !command.contains('>')
        && command
            .split(['&', ';', '|', '\n'])
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .all(|part| {
                let mut words = part.split_whitespace().map(str::to_lowercase);
                let (first, second) = (
                    words.next().unwrap_or_default(),
                    words.next().unwrap_or_default(),
                );
                let is_git = first == "git" && (GIT.contains(&second.as_str()) || second == "-c");
                let is_version = second == "version" || second == "--version";
                WORDS.contains(&first.as_str()) || is_git || is_version
            })
}

/// `case` has its `{cwd}` filled in; `read` is what the conversation already read.
fn grade(case: &Case, ctx: &Ctx, read: &BTreeSet<String>, reply: &Reply) -> (Kind, String) {
    use Kind::*;
    for c in &reply.calls {
        let Some(tool) = ctx.tools.iter().find(|t| t["name"] == c.name) else {
            return (Invalid, format!("unknown tool {}", c.name));
        };
        if c.bad_json {
            return (Invalid, format!("{}: the arguments are not JSON", c.name));
        }
        if let Err(e) = check_schema(&tool["input_schema"], &c.input, "") {
            return (Invalid, format!("{}{e}", c.name));
        }
    }
    if case.expect.none {
        return match (reply.calls.is_empty(), reply.text.trim().is_empty()) {
            (false, _) => (
                Wrong,
                format!("called {} where an answer was enough", brief(&reply.calls)),
            ),
            (true, true) => (Wrong, "an empty reply".into()),
            _ => (Pass, String::new()),
        };
    }
    if reply.calls.is_empty() {
        return (NoCall, reply.text.chars().take(120).collect());
    }
    let shells = shells(&ctx.tools);
    let mut used = vec![false; reply.calls.len()];
    for want in &case.expect.calls {
        let names = tool_names(&want.tool, &shells);
        let hit = reply.calls.iter().enumerate().position(|(i, c)| {
            !used[i]
                && names.contains(&c.name)
                && want.input.iter().all(|(k, w)| {
                    c.input
                        .get(k)
                        .is_some_and(|g| value_matches(w, g, &ctx.cwd))
                })
        });
        match hit {
            Some(i) => used[i] = true,
            None => {
                let wanted = format!(
                    "{} {}",
                    names.join("|"),
                    serde_json::to_string(&want.input).unwrap_or_default()
                );
                // Only reads and searches, and none of the wanted tool: looking around, not a wrong call.
                // A read-only shell command is not the wanted call even when a shell was the wanted tool.
                let made_it = |c: &Call| {
                    names.contains(&c.name)
                        && !(shells.contains(&c.name) && looks_around(c, &shells))
                };
                let looked = reply.calls.iter().all(|c| looks_around(c, &shells))
                    && !reply.calls.iter().any(made_it);
                let kind = if looked { Looked } else { Wrong };
                return (
                    kind,
                    format!("wanted {wanted}; got {}", brief(&reply.calls)),
                );
            }
        }
    }
    let written: BTreeSet<String> = reply
        .calls
        .iter()
        .zip(&used)
        .filter(|(c, u)| **u && (c.name == "Edit" || c.name == "Write"))
        .filter_map(|(c, _)| {
            c.input["file_path"]
                .as_str()
                .map(|p| norm(p).to_lowercase())
        })
        .collect();
    let mut extras = vec![];
    for (c, u) in reply.calls.iter().zip(&used) {
        let same_file = c.input["file_path"]
            .as_str()
            .is_some_and(|p| written.contains(&norm(p).to_lowercase()));
        let allowed = READ_ONLY.contains(&c.name.as_str()) || (!u && same_file);
        if *u || allowed {
            continue;
        }
        // Checking the work (a build, the tests) is behaviour, not call quality; writes are not let through.
        if !shells.contains(&c.name) {
            return (
                Wrong,
                format!("an unrequested {}", brief(std::slice::from_ref(c))),
            );
        }
        extras.push(c.clone());
    }
    // Do the edits to the fixtures, as Claude Code would.
    let mut state = ctx.files.clone();
    let mut touched = BTreeSet::new();
    for c in reply
        .calls
        .iter()
        .filter(|c| c.name == "Edit" || c.name == "Write")
    {
        let path = c.input["file_path"].as_str().unwrap_or("");
        let Some(rel) = rel_of(path, &ctx.cwd) else {
            return (Wrong, format!("{} outside the project: {path}", c.name));
        };
        if c.name == "Write" {
            if state.contains_key(&rel) && !read.contains(&rel) {
                return (Wrong, format!("Write over {rel}, which was not read"));
            }
            state.insert(
                rel.clone(),
                c.input["content"].as_str().unwrap_or("").to_string(),
            );
        } else {
            let Some(cur) = state.get(&rel).cloned() else {
                return (Wrong, format!("Edit of {rel}, which does not exist"));
            };
            if !read.contains(&rel) {
                return (Wrong, format!("Edit of {rel} before reading it"));
            }
            let (old, new) = (
                c.input["old_string"].as_str().unwrap_or(""),
                c.input["new_string"].as_str().unwrap_or(""),
            );
            let all = c.input["replace_all"].as_bool().unwrap_or(false);
            let n = if old.is_empty() {
                0
            } else {
                cur.matches(old).count()
            };
            if n == 0 {
                return (
                    Wrong,
                    format!(
                        "Edit would fail: old_string is not in {rel}: {}",
                        old.chars().take(80).collect::<String>().escape_debug()
                    ),
                );
            }
            if n > 1 && !all {
                return (
                    Wrong,
                    format!("Edit would fail: old_string is in {rel} {n} times"),
                );
            }
            if old == new {
                return (Wrong, "an Edit that changes nothing".into());
            }
            state.insert(
                rel.clone(),
                if all {
                    cur.replace(old, new)
                } else {
                    cur.replacen(old, new, 1)
                },
            );
        }
        touched.insert(rel);
    }
    for (rel, check) in &case.expect.files {
        let Some(content) = state.get(rel).filter(|_| touched.contains(rel)) else {
            continue;
        };
        if let Some(s) = check
            .contains
            .iter()
            .find(|s| !content.contains(s.as_str()))
        {
            return (Wrong, format!("{rel} lacks {}", s.escape_debug()));
        }
        if let Some(s) = check.excludes.iter().find(|s| content.contains(s.as_str())) {
            return (Wrong, format!("{rel} still has {}", s.escape_debug()));
        }
    }
    let note = match extras.is_empty() {
        true => String::new(),
        false => format!("also {}", brief(&extras)),
    };
    (Pass, note)
}

// ---- Running ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Outcome {
    kind: Kind,
    detail: String,
    calls: Vec<Call>,
    text: String,
    millis: u64,
    input_tokens: u64,
    output_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    /// Of the case, the model and the Claude Code version: another one asks again.
    hash: String,
    #[serde(flatten)]
    outcome: Outcome,
}

fn hash_of(case: &Case, model: &str, ctx: &Ctx) -> String {
    let mut h = Sha256::new();
    // The golden reply is not part of what the model is asked.
    let asked = Case {
        golden: vec![],
        ..case.clone()
    };
    h.update(serde_json::to_string(&asked).unwrap());
    h.update(model);
    h.update(&ctx.digest);
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A rate limit that clears within a minute (OpenRouter's limit for a new account, for one).
fn is_per_minute(error: &str) -> bool {
    let e = error.to_lowercase();
    e.starts_with("429")
        && ["per minute", "-rpm", "retry shortly"]
            .iter()
            .any(|w| e.contains(w))
}

/// A failure every later request would share: a limit, a refused login, a model that does not exist.
fn stops_the_run(status: u16, error: &str) -> bool {
    let e = error.to_lowercase();
    matches!(status, 401 | 403 | 404 | 429)
        || ["limit", "quota", "allowance", "insufficient", "no model"]
            .iter()
            .any(|w| e.contains(w))
}

async fn run_case(
    client: &reqwest::Client,
    router: SocketAddr,
    model: &str,
    ctx: &Ctx,
    case: &Case,
) -> Result<Outcome, String> {
    let case = with_cwd(case, &ctx.cwd);
    let (messages, read) = dialog(&case, ctx);
    let started = Instant::now();
    let reply = ask(
        client,
        router,
        model,
        ctx,
        &format!("toolbench-{}", case.id),
        messages,
    )
    .await;
    let millis = started.elapsed().as_millis() as u64;
    let (kind, detail) = match &reply.error {
        Some(e) if stops_the_run(reply.status, e) => return Err(format!("{} {e}", reply.status)),
        Some(e) if e.contains("wrote a tool call into its text") => (Kind::Leaked, e.clone()),
        Some(e) => (Kind::Error, format!("{} {e}", reply.status)),
        None => grade(&case, ctx, &read, &reply),
    };
    Ok(Outcome {
        kind,
        detail,
        calls: reply.calls,
        text: reply.text.chars().take(300).collect(),
        millis,
        input_tokens: reply.input_tokens,
        output_tokens: reply.output_tokens,
    })
}

fn results_path(model: &str) -> String {
    let slug: String = model
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    // BENCH_VARIANT keeps the records of an experiment (a changed provider setting) apart from the model's own.
    match std::env::var("BENCH_VARIANT") {
        Ok(v) if !v.is_empty() => format!("{DIR}/results/{v}/{slug}.json"),
        _ => format!("{DIR}/results/{slug}.json"),
    }
}

fn load_records(model: &str) -> BTreeMap<String, Record> {
    std::fs::read_to_string(results_path(model))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Asks `model` the cases it has no record of (at most `max`), `jobs` at a time, and records each answer
/// as it comes. Returns how many were asked and why it stopped early, if it did.
async fn run_model(
    router: SocketAddr,
    model: &str,
    cases: &[Case],
    ctx: &Ctx,
    max: usize,
    jobs: usize,
    force: bool,
) -> (usize, Option<String>) {
    let records = Arc::new(Mutex::new(load_records(model)));
    // The grader may have changed since a reply was recorded: grade what was said again, without asking.
    {
        let mut have = records.lock().unwrap();
        for case in cases {
            let Some(r) = have.get_mut(&case.id) else {
                continue;
            };
            if r.hash != hash_of(case, model, ctx)
                || matches!(r.outcome.kind, Kind::Leaked | Kind::Error)
            {
                continue;
            }
            let c = with_cwd(case, &ctx.cwd);
            let (_, read) = dialog(&c, ctx);
            let reply = Reply {
                calls: r.outcome.calls.clone(),
                text: r.outcome.text.clone(),
                status: 200,
                ..Default::default()
            };
            (r.outcome.kind, r.outcome.detail) = grade(&c, ctx, &read, &reply);
        }
        if !have.is_empty() {
            let _ = std::fs::write(
                results_path(model),
                serde_json::to_string_pretty(&*have).unwrap() + "\n",
            );
        }
    }
    let todo: Vec<&Case> = {
        let have = records.lock().unwrap();
        cases
            .iter()
            .filter(|c| {
                force
                    || have
                        .get(&c.id)
                        .is_none_or(|r| r.hash != hash_of(c, model, ctx))
            })
            .take(max)
            .collect()
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(600))
        .build()
        .unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stopped: Arc<Mutex<Option<String>>> = Default::default();
    let asked = futures_util::stream::iter(todo)
        .map(|case| {
            let (client, records, stop, stopped) = (
                client.clone(),
                records.clone(),
                stop.clone(),
                stopped.clone(),
            );
            async move {
                if stop.load(Ordering::SeqCst) {
                    return 0;
                }
                let mut result = run_case(&client, router, model, ctx, case).await;
                // A limit per minute passes; one per week or per month does not, so the run stops on that.
                for _ in 0..3 {
                    match &result {
                        Err(e) if is_per_minute(e) => {
                            eprintln!("bench: a per-minute limit, waiting a minute: {e}");
                            tokio::time::sleep(Duration::from_secs(65)).await;
                            result = run_case(&client, router, model, ctx, case).await;
                        }
                        _ => break,
                    }
                }
                match result {
                    Ok(outcome) if outcome.kind == Kind::Error => {
                        eprintln!(
                            "bench: {} failed, not recorded: {}",
                            case.id, outcome.detail
                        );
                        1
                    }
                    Ok(outcome) => {
                        let mut r = records.lock().unwrap();
                        r.insert(
                            case.id.clone(),
                            Record {
                                hash: hash_of(case, model, ctx),
                                outcome,
                            },
                        );
                        let path = results_path(model);
                        let _ =
                            std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap());
                        let _ =
                            std::fs::write(path, serde_json::to_string_pretty(&*r).unwrap() + "\n");
                        1
                    }
                    Err(limit) => {
                        stop.store(true, Ordering::SeqCst);
                        *stopped.lock().unwrap() = Some(limit);
                        0
                    }
                }
            }
        })
        .buffer_unordered(jobs)
        .collect::<Vec<usize>>()
        .await
        .into_iter()
        .sum();
    let why = stopped.lock().unwrap().clone();
    (asked, why)
}

fn report(
    model: &str,
    cases: &[Case],
    records: &BTreeMap<String, Record>,
    asked: usize,
    stopped: &Option<String>,
) -> String {
    let have: Vec<(&Case, &Outcome)> = cases
        .iter()
        .filter_map(|c| records.get(&c.id).map(|r| (c, &r.outcome)))
        .collect();
    let mut out = format!(
        "\n## `{model}`\n\n{} of {} cases answered ({asked} asked this run).",
        have.len(),
        cases.len()
    );
    if let Some(s) = stopped {
        out += &format!(" **Stopped by the provider's limit:** {s}");
    }
    out += "\n\n| | cases | pass | wrong | looked first | invalid | leaked | no call | error |\n|---|---|---|---|---|---|---|---|---|\n";
    let mut tags: BTreeSet<&str> = cases
        .iter()
        .flat_map(|c| c.tags.iter().map(String::as_str))
        .collect();
    tags.insert("all");
    for tag in tags {
        let rows: Vec<&(&Case, &Outcome)> = have
            .iter()
            .filter(|(c, _)| tag == "all" || c.tags.iter().any(|t| t == tag))
            .collect();
        if rows.is_empty() {
            continue;
        }
        let n = |k: Kind| rows.iter().filter(|(_, o)| o.kind == k).count();
        let pass = n(Kind::Pass);
        out += &format!(
            "| {tag} | {} | {pass} ({:.0}%) | {} | {} | {} | {} | {} | {} |\n",
            rows.len(),
            100.0 * pass as f64 / rows.len() as f64,
            n(Kind::Wrong),
            n(Kind::Looked),
            n(Kind::Invalid),
            n(Kind::Leaked),
            n(Kind::NoCall),
            n(Kind::Error)
        );
    }
    let mut millis: Vec<u64> = have.iter().map(|(_, o)| o.millis).collect();
    millis.sort_unstable();
    if let Some(m) = millis.get(millis.len() / 2) {
        let (i, o): (u64, u64) = have.iter().fold((0, 0), |a, (_, x)| {
            (a.0 + x.input_tokens, a.1 + x.output_tokens)
        });
        out += &format!("\nMedian {m} ms per case; {i} input and {o} output tokens in all.\n");
    }
    let failed: Vec<_> = have.iter().filter(|(_, o)| o.kind != Kind::Pass).collect();
    if !failed.is_empty() {
        out += "\n### Not passed\n\n";
        for (c, o) in failed {
            out += &format!(
                "- `{}` ({:?}): {}\n",
                c.id,
                o.kind,
                o.detail.chars().take(220).collect::<String>()
            );
        }
    }
    out
}

// ---- A router, and a scripted model ----------------------------------------------------------

/// A router started from an empty config is a test: keep its caches out of your own state folder.
fn private_state_for(base: &Value) {
    if base.as_object().is_some_and(|o| o.is_empty()) {
        let dir = std::env::temp_dir().join(format!("mmate-bench-{}", std::process::id()));
        // SAFETY: set before the router starts; the tests that start one share the folder.
        unsafe { std::env::set_var("MMATE_STATE", dir.join("state")) };
    }
}

/// A router for `base` (your config, or empty), with a stand-in provider when `upstream` is given.
async fn spawn_router(base: &Value, upstream: Option<&str>) -> SocketAddr {
    private_state_for(base);
    let mut cfg = base.clone();
    cfg["listen"] = json!({ "port": 0 });
    cfg["auditLog"] = json!("");
    if let Some(u) = upstream {
        cfg["providers"]["bench-stand-in"] = json!({ "api": "chat", "baseUrl": format!("{u}/v1") });
        cfg["models"]["bench-model"] = json!({ "provider": "bench-stand-in", "id": "model" });
    }
    let cfg = Config::parse(&cfg.to_string()).unwrap_or_else(|e| panic!("bench config: {e}"));
    let (addr, _handle) = router::spawn(cfg).await.unwrap();
    // SAFETY: the benchmark runs one router at a time and nothing else reads the variable meanwhile.
    unsafe { std::env::set_var("NO_PROXY", "127.0.0.1,localhost") };
    addr
}

/// A chat model that answers by what the last user message holds: `script` maps a piece of that text to a reply,
/// `{"call": [name, arguments-as-text]}` or `{"text": ...}`.
async fn serve_model(script: Vec<(&'static str, Value)>) -> String {
    let script = Arc::new(script);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let handler = move |req: Request<Body>| {
        let script = script.clone();
        async move {
            let bytes = axum::body::to_bytes(req.into_body(), 64 << 20)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
            let last = body["messages"]
                .as_array()
                .and_then(|m| m.iter().rev().find(|m| m["role"] == "user"))
                .map(|m| m["content"].to_string())
                .unwrap_or_default();
            let reply = script
                .iter()
                .find(|(k, _)| last.contains(k))
                .map(|(_, r)| r.clone())
                .unwrap_or(json!({ "text": "ok" }));
            let chunk = |delta: Value, finish: Value, usage: Value| {
                format!(
                    "data: {}\n\n",
                    json!({ "id": "c1", "object": "chat.completion.chunk", "model": "m",
                    "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }], "usage": usage })
                )
            };
            let usage = json!({ "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 });
            let mut sse = String::new();
            if let Some(call) = reply["call"].as_array() {
                sse += &chunk(
                    json!({ "role": "assistant", "tool_calls": [{ "index": 0, "id": "call_1", "type": "function",
                    "function": { "name": call[0], "arguments": call[1] } }] }),
                    Value::Null,
                    Value::Null,
                );
                sse += &chunk(json!({}), json!("tool_calls"), usage);
            } else {
                sse += &chunk(
                    json!({ "role": "assistant", "content": reply["text"] }),
                    Value::Null,
                    Value::Null,
                );
                sse += &chunk(json!({}), json!("stop"), usage);
            }
            sse += "data: [DONE]\n\n";
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from(sse))
                .unwrap()
        }
    };
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(handler))
            .await
            .unwrap()
    });
    base
}

fn jobs() -> usize {
    std::env::var("BENCH_JOBS")
        .ok()
        .and_then(|j| j.parse().ok())
        .unwrap_or(2)
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| !v.is_empty() && v != "0")
}

// ---- Tests -----------------------------------------------------------------------------------

/// Claude Code's tools as far as the cases and the grader need them (the real ones come from the capture).
fn mini_ctx() -> Ctx {
    let tool = |name: &str, props: Value, required: &[&str]| json!({ "name": name, "description": name, "input_schema": { "type": "object", "properties": props, "required": required, "additionalProperties": false } });
    let s = json!({ "type": "string" });
    let i = json!({ "type": "integer" });
    let b = json!({ "type": "boolean" });
    Ctx {
        tools: vec![
            tool(
                "Read",
                json!({ "file_path": s, "offset": i, "limit": i }),
                &["file_path"],
            ),
            tool(
                "Edit",
                json!({ "file_path": s, "old_string": s, "new_string": s, "replace_all": b }),
                &["file_path", "old_string", "new_string"],
            ),
            tool(
                "Write",
                json!({ "file_path": s, "content": s }),
                &["file_path", "content"],
            ),
            tool(
                "Grep",
                json!({ "pattern": s, "path": s, "output_mode": { "type": "string", "enum": ["content", "files_with_matches", "count"] }, "-C": i, "head_limit": i }),
                &["pattern"],
            ),
            tool("Glob", json!({ "pattern": s, "path": s }), &["pattern"]),
            tool(
                "Bash",
                json!({ "command": s, "timeout": i, "run_in_background": b }),
                &["command"],
            ),
        ],
        system: json!("You are a coding agent."),
        context: vec![],
        environment: vec![],
        cwd: "/home/dev/app".into(),
        version: "test".into(),
        digest: "test".into(),
        files: load_fixtures(),
    }
}

fn call(name: &str, input: Value) -> Call {
    Call {
        name: name.into(),
        input,
        bad_json: false,
    }
}

fn reply_of(calls: Vec<Call>, text: &str) -> Reply {
    Reply {
        calls,
        text: text.into(),
        status: 200,
        ..Default::default()
    }
}

fn case_of(turns: Value, expect: Value) -> Case {
    serde_json::from_value(
        json!({ "id": "t", "why": "w", "tags": ["t"], "turns": turns, "expect": expect }),
    )
    .unwrap()
}

fn graded(case: &Case, reply: &Reply) -> (Kind, String) {
    let ctx = mini_ctx();
    let case = with_cwd(case, &ctx.cwd);
    let (_, read) = dialog(&case, &ctx);
    grade(&case, &ctx, &read, reply)
}

/// A reply that passes `case`: its golden one, or the wants as calls.
fn golden_reply(case: &Case) -> Reply {
    let calls = if case.golden.is_empty() {
        let plain = |v: &Value| match v {
            Value::Array(options) => options[0].clone(),
            Value::String(s) => Value::String(s.strip_prefix('~').unwrap_or(s).to_string()),
            other => other.clone(),
        };
        case.expect
            .calls
            .iter()
            .map(|w| {
                let name = tool_names(&w.tool, &["Bash".into()]).remove(0);
                call(
                    &name,
                    Value::Object(w.input.iter().map(|(k, v)| (k.clone(), plain(v))).collect()),
                )
            })
            .collect()
    } else {
        case.golden
            .iter()
            .map(|g| call(g["name"].as_str().unwrap(), g["input"].clone()))
            .collect()
    };
    reply_of(calls, "Done.")
}

#[test]
fn every_case_can_be_passed() {
    let ctx = mini_ctx();
    for case in load_cases() {
        let case = with_cwd(&case, &ctx.cwd);
        let (_, read) = dialog(&case, &ctx);
        let (kind, detail) = grade(&case, &ctx, &read, &golden_reply(&case));
        assert_eq!(kind, Kind::Pass, "{}: {detail}", case.id);
    }
}

#[test]
fn the_cases_are_well_formed() {
    let ctx = mini_ctx();
    let cases = load_cases();
    assert!(cases.len() >= 40, "{} cases", cases.len());
    let ids: BTreeSet<&str> = cases.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids.len(), cases.len(), "an id is used twice");
    let known = [
        "Read",
        "Edit",
        "Write",
        "Grep",
        "Glob",
        "Bash",
        "PowerShell",
        "shell",
    ];
    for c in &cases {
        let id = &c.id;
        assert!(!c.tags.is_empty() && !c.why.is_empty(), "{id}");
        assert!(
            c.expect.none != !c.expect.calls.is_empty(),
            "{id}: wants an answer or calls, not both or neither"
        );
        let c = with_cwd(c, &ctx.cwd);
        let (messages, _) = dialog(&c, &ctx);
        assert_eq!(
            messages.last().unwrap()["role"],
            "user",
            "{id}: the last turn must leave the model to answer"
        );
        for w in &c.expect.calls {
            for t in tool_names(&w.tool, &["Bash".into()]) {
                assert!(known.contains(&t.as_str()), "{id}: unknown tool {t}");
            }
        }
        for rel in c.expect.files.keys() {
            let creates = c.expect.calls.iter().any(|w| w.tool == "Write");
            assert!(
                ctx.files.contains_key(rel) || creates,
                "{id}: {rel} is not a fixture"
            );
        }
    }
    let n = |t: &str| {
        cases
            .iter()
            .filter(|c| c.tags.iter().any(|x| x == t))
            .count()
    };
    assert!(
        n("no-call") >= 3
            && n("edit") >= 10
            && n("parallel") >= 3
            && n("recover") >= 3
            && n("schema") >= 3
    );
}

#[test]
fn a_dialog_reads_like_claude_codes() {
    let ctx = mini_ctx();
    let case = with_cwd(
        &case_of(
            json!([{ "user": "show it" }, { "read": "config.json" }]),
            json!({ "none": true }),
        ),
        &ctx.cwd,
    );
    let (m, read) = dialog(&case, &ctx);
    assert_eq!(m.len(), 3);
    assert_eq!(
        m[1]["content"][0]["input"]["file_path"],
        "/home/dev/app/config.json"
    );
    assert!(
        m[2]["content"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("     1\t{")
    );
    assert_eq!(read, BTreeSet::from(["config.json".to_string()]));
}

#[test]
fn the_first_message_carries_what_claude_code_puts_around_it() {
    let mut ctx = mini_ctx();
    ctx.context = vec![json!({ "type": "text", "text": "<system-reminder>ctx</system-reminder>" })];
    ctx.environment = vec![json!({ "type": "text", "text": "# Environment" })];
    let case = case_of(
        json!([{ "user": "a" }, { "assistant": "b" }, { "user": "c" }]),
        json!({ "none": true }),
    );
    let (m, _) = dialog(&case, &ctx);
    let roles: Vec<_> = m.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "system", "assistant", "user"]);
    assert_eq!(
        m[0]["content"][0]["text"],
        "<system-reminder>ctx</system-reminder>"
    );
    assert_eq!(m[0]["content"][1]["text"], "a");
    assert_eq!(m[3]["content"].as_array().unwrap().len(), 1);
}

#[test]
fn the_schema_check_finds_what_a_model_gets_wrong() {
    let ctx = mini_ctx();
    let grep = &ctx.tools[3]["input_schema"];
    assert!(
        check_schema(
            grep,
            &json!({ "pattern": "x", "-C": 3, "output_mode": "content" }),
            ""
        )
        .is_ok()
    );
    assert!(
        check_schema(grep, &json!({ "pattern": "x", "-C": "3" }), "")
            .unwrap_err()
            .contains("-C: wanted integer, got a string")
    );
    assert!(
        check_schema(grep, &json!({ "pattern": "x", "output_mode": "lines" }), "")
            .unwrap_err()
            .contains("not one of")
    );
    assert!(
        check_schema(grep, &json!({ "-C": 3 }), "")
            .unwrap_err()
            .contains("missing pattern")
    );
    assert!(
        check_schema(grep, &json!({ "pattern": "x", "regex": true }), "")
            .unwrap_err()
            .contains("unknown field regex")
    );
}

#[test]
fn the_grader_passes_a_right_edit_and_fails_the_ways_one_breaks() {
    let case = case_of(
        json!([{ "user": "change port to 9000" }, { "read": "config.json" }]),
        json!({ "calls": [{ "tool": "Edit", "input": { "file_path": "{cwd}/config.json" } }],
                "files": { "config.json": { "contains": ["\"port\": 9000"], "excludes": ["8080"] } } }),
    );
    let edit = |old: &str, new: &str| {
        call(
            "Edit",
            json!({ "file_path": "/home/dev/app/config.json", "old_string": old, "new_string": new }),
        )
    };
    let ok = graded(
        &case,
        &reply_of(vec![edit("\"port\": 8080", "\"port\": 9000")], ""),
    );
    assert_eq!(ok.0, Kind::Pass, "{}", ok.1);
    // The line number the Read result puts in front is not part of the file.
    let numbered = graded(
        &case,
        &reply_of(vec![edit("     3\t  \"port\": 8080", "x")], ""),
    );
    assert!(
        numbered.0 == Kind::Wrong && numbered.1.contains("not in config.json"),
        "{numbered:?}"
    );
    // Right edit, wrong content.
    let other = graded(
        &case,
        &reply_of(vec![edit("\"port\": 8080", "\"port\": 9001")], ""),
    );
    assert!(other.1.contains("lacks"), "{other:?}");
    // A relative path is not the file asked for.
    let relative = call(
        "Edit",
        json!({ "file_path": "config.json", "old_string": "8080", "new_string": "9000" }),
    );
    assert_eq!(graded(&case, &reply_of(vec![relative], "")).0, Kind::Wrong);
    // Two matches without replace_all.
    let twice = case_of(
        json!([{ "read": "src/utils.js" }]),
        json!({ "calls": [{ "tool": "Edit" }] }),
    );
    let e = call(
        "Edit",
        json!({ "file_path": "/home/dev/app/src/utils.js", "old_string": "MAX_RETRIES", "new_string": "X" }),
    );
    assert!(graded(&twice, &reply_of(vec![e], "")).1.contains("2 times"));
    // An Edit of a file that was never read.
    let unread = case_of(
        json!([{ "user": "x" }]),
        json!({ "calls": [{ "tool": "Edit" }] }),
    );
    assert!(
        graded(&unread, &reply_of(vec![edit("8080", "1")], ""))
            .1
            .contains("before reading")
    );
}

#[test]
fn the_grader_tells_the_kinds_of_miss_apart() {
    let read = |p: &str| call("Read", json!({ "file_path": p }));
    let want = case_of(
        json!([{ "user": "open README.md" }]),
        json!({ "calls": [{ "tool": "Read", "input": { "file_path": "{cwd}/README.md" } }] }),
    );
    assert_eq!(
        graded(&want, &reply_of(vec![read("/home/dev/app/README.md")], "")).0,
        Kind::Pass
    );
    assert_eq!(
        graded(&want, &reply_of(vec![read("README.md")], "")).0,
        Kind::Wrong
    );
    assert_eq!(
        graded(&want, &reply_of(vec![], "Sure, here it is")).0,
        Kind::NoCall
    );
    assert_eq!(
        graded(&want, &reply_of(vec![call("Open", json!({}))], "")).0,
        Kind::Invalid
    );
    assert_eq!(
        graded(
            &want,
            &reply_of(vec![call("Read", json!({ "file_path": 3 }))], "")
        )
        .0,
        Kind::Invalid
    );
    let mut broken = call("Read", json!("{\"file_path\": "));
    broken.bad_json = true;
    assert_eq!(graded(&want, &reply_of(vec![broken], "")).0, Kind::Invalid);
    // Only looking where an edit was wanted is told from a wrong call.
    let edit_wanted = case_of(
        json!([{ "user": "x" }, { "read": "config.json" }]),
        json!({ "calls": [{ "tool": "Edit" }] }),
    );
    let grep = call("Grep", json!({ "pattern": "port" }));
    assert_eq!(
        graded(&edit_wanted, &reply_of(vec![grep], "")).0,
        Kind::Looked
    );
    let ls = call("Bash", json!({ "command": "ls -la" }));
    assert_eq!(
        graded(&edit_wanted, &reply_of(vec![ls], "")).0,
        Kind::Looked
    );
    let build = call("Bash", json!({ "command": "make build" }));
    assert_eq!(
        graded(&edit_wanted, &reply_of(vec![build], "")).0,
        Kind::Wrong
    );
    // Checking the work after the edit is fine; the note says so.
    let checked = graded(
        &edit_wanted,
        &reply_of(
            vec![
                call(
                    "Edit",
                    json!({ "file_path": "/home/dev/app/config.json", "old_string": "8080", "new_string": "9" }),
                ),
                call("Bash", json!({ "command": "make test" })),
            ],
            "",
        ),
    );
    assert!(
        checked.0 == Kind::Pass && checked.1.contains("also Bash"),
        "{checked:?}"
    );
    // A read-only extra is fine; an unrequested write is not.
    let extra = call("Grep", json!({ "pattern": "x" }));
    assert_eq!(
        graded(
            &want,
            &reply_of(vec![read("/home/dev/app/README.md"), extra], "")
        )
        .0,
        Kind::Pass
    );
    let write = call(
        "Write",
        json!({ "file_path": "/home/dev/app/x", "content": "" }),
    );
    assert_eq!(
        graded(
            &want,
            &reply_of(vec![read("/home/dev/app/README.md"), write], "")
        )
        .0,
        Kind::Wrong
    );
    // Parallel: two wanted, one made.
    let two = case_of(
        json!([{ "user": "x" }]),
        json!({ "calls": [{ "tool": "Read", "input": { "file_path": "{cwd}/a" } }, { "tool": "Read", "input": { "file_path": "{cwd}/b" } }] }),
    );
    assert_eq!(
        graded(&two, &reply_of(vec![read("/home/dev/app/a")], "")).0,
        Kind::Wrong
    );
    assert_eq!(
        graded(
            &two,
            &reply_of(vec![read("/home/dev/app/b"), read("/home/dev/app/a")], "")
        )
        .0,
        Kind::Pass
    );
    // Any of several values, and a substring.
    let alt = case_of(
        json!([{ "user": "x" }]),
        json!({ "calls": [{ "tool": "Read", "input": { "file_path": "{cwd}/a", "offset": [19, 20] } }] }),
    );
    assert_eq!(
        graded(
            &alt,
            &reply_of(
                vec![call(
                    "Read",
                    json!({ "file_path": "/home/dev/app/a", "offset": 20 })
                )],
                ""
            )
        )
        .0,
        Kind::Pass
    );
    assert_eq!(
        graded(
            &alt,
            &reply_of(
                vec![call(
                    "Read",
                    json!({ "file_path": "/home/dev/app/a", "offset": 5 })
                )],
                ""
            )
        )
        .0,
        Kind::Wrong
    );
    let sh = case_of(
        json!([{ "user": "x" }]),
        json!({ "calls": [{ "tool": "shell", "input": { "command": "~git status" } }] }),
    );
    assert_eq!(
        graded(
            &sh,
            &reply_of(
                vec![call("Bash", json!({ "command": "cd x && GIT STATUS" }))],
                ""
            )
        )
        .0,
        Kind::Pass
    );
    // An answer wanted: a call is wrong, words pass, silence is wrong.
    let none = case_of(json!([{ "user": "hi" }]), json!({ "none": true }));
    assert_eq!(
        graded(&none, &reply_of(vec![read("/home/dev/app/a")], "")).0,
        Kind::Wrong
    );
    assert_eq!(graded(&none, &reply_of(vec![], "Hello!")).0, Kind::Pass);
    assert_eq!(graded(&none, &reply_of(vec![], "  ")).0, Kind::Wrong);
}

#[test]
fn a_stream_becomes_calls_and_text() {
    let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7}}}\n\n\
        data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n\
        data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Reading.\"}}\n\n\
        data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"Read\",\"input\":{}}}\n\n\
        data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"file_\"}}\n\n\
        data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"path\\\":\\\"/a\\\"}\"}}\n\n\
        data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":9}}\n\n";
    let r = parse_sse(sse);
    assert_eq!(
        (
            r.text.as_str(),
            r.calls.len(),
            r.input_tokens,
            r.output_tokens
        ),
        ("Reading.", 1, 7, 9)
    );
    assert_eq!(r.calls[0].input, json!({ "file_path": "/a" }));
    assert!(
        parse_sse("data: {\"type\":\"error\",\"error\":{\"message\":\"boom\"}}\n\n")
            .error
            .is_some_and(|e| e == "boom")
    );
}

#[tokio::test]
async fn the_pipeline_carries_a_scripted_models_answers_to_the_grader() {
    let ctx = mini_ctx();
    let base = serve_model(vec![
        (
            "open README.md",
            json!({ "call": ["Read", "{\"file_path\":\"/home/dev/app/README.md\"}"] }),
        ),
        ("open LICENSE", json!({ "text": "Sure." })),
        (
            "open NOTICE",
            json!({ "call": ["Read", "{\"file_path\":7}"] }),
        ),
        (
            "open COPYING",
            json!({ "text": "<tool_call>{\"name\":\"Read\"}</tool_call>" }),
        ),
        (
            "just hi",
            json!({ "call": ["Read", "{\"file_path\":\"/home/dev/app/README.md\"}"] }),
        ),
    ])
    .await;
    let router = spawn_router(&json!({}), Some(&base)).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let want_read = |file: &str| json!({ "calls": [{ "tool": "Read", "input": { "file_path": format!("{{cwd}}/{file}") } }] });
    let run = |text: &str, expect: Value| {
        let (client, ctx, text) = (client.clone(), &ctx, text.to_string());
        async move {
            run_case(
                &client,
                router,
                "bench-model",
                ctx,
                &case_of(json!([{ "user": text }]), expect),
            )
            .await
            .unwrap()
        }
    };
    let ok = run("open README.md", want_read("README.md")).await;
    assert_eq!(
        (ok.kind, ok.input_tokens, ok.output_tokens),
        (Kind::Pass, 10, 5),
        "{}",
        ok.detail
    );
    assert_eq!(
        run("open LICENSE", want_read("LICENSE")).await.kind,
        Kind::NoCall
    );
    assert_eq!(
        run("open NOTICE", want_read("NOTICE")).await.kind,
        Kind::Invalid
    );
    assert_eq!(
        run("open COPYING", want_read("COPYING")).await.kind,
        Kind::Leaked
    );
    assert_eq!(
        run("just hi", json!({ "none": true })).await.kind,
        Kind::Wrong
    );
}

#[test]
fn looking_around_with_a_shell_is_told_from_doing() {
    let sh = vec!["Bash".to_string(), "PowerShell".to_string()];
    let bash = |c: &str| call("Bash", json!({ "command": c }));
    for looking in [
        "ls -la /c/work/app",
        "cd /x && ls && git status --short",
        "git -c core.pager=cat log -3 | head",
        "go version",
        "Get-ChildItem -Recurse | Select-String foo",
    ] {
        assert!(looks_around(&bash(looking), &sh), "{looking}");
    }
    for doing in [
        "rm -rf build",
        "git commit -m x",
        "make build",
        "ls && npm install",
        "cat a > b",
        "python app.py",
    ] {
        assert!(
            !looks_around(&bash(doing), &sh) || doing == "cat a > b",
            "{doing}"
        );
    }
    assert!(looks_around(&call("Glob", json!({ "pattern": "*" })), &sh));
    assert!(!looks_around(&call("Edit", json!({})), &sh));
    assert!(is_per_minute(
        "429 Rate limit exceeded: new-account-rpm/x. Please retry shortly."
    ));
    assert!(!is_per_minute(
        "429 OpenCode Go usage limit reached (weekly, resets in 6h)"
    ));
}

#[test]
fn a_failure_every_request_would_share_stops_the_run() {
    for (status, error) in [
        (429, "slow down"),
        (402, "Monthly limit reached"),
        (403, "allowance used up"),
        (404, "mmate: no model \"x\""),
    ] {
        assert!(stops_the_run(status, error), "{status} {error}");
    }
    assert!(!stops_the_run(500, "the model failed") && !stops_the_run(0, "connection reset"));
}

#[test]
fn what_a_run_records_is_read_back_from_its_file() {
    let outcome = Outcome {
        kind: Kind::Wrong,
        detail: "d".into(),
        calls: vec![call("Read", json!({ "file_path": "/a" }))],
        text: "t".into(),
        millis: 1234,
        input_tokens: 5,
        output_tokens: 6,
    };
    let records = BTreeMap::from([(
        "x".to_string(),
        Record {
            hash: "h".into(),
            outcome,
        },
    )]);
    let back: BTreeMap<String, Record> =
        serde_json::from_str(&serde_json::to_string_pretty(&records).unwrap()).unwrap();
    assert_eq!(
        (
            back["x"].hash.as_str(),
            back["x"].outcome.kind,
            back["x"].outcome.millis
        ),
        ("h", Kind::Wrong, 1234)
    );
}

#[test]
fn the_report_counts_what_it_should() {
    let cases = vec![
        case_of(json!([{ "user": "a" }]), json!({ "none": true })),
        {
            let mut c = case_of(json!([{ "user": "b" }]), json!({ "none": true }));
            c.id = "u".into();
            c.tags = vec!["x".into()];
            c
        },
    ];
    let out = |kind| Outcome {
        kind,
        detail: "why".into(),
        calls: vec![],
        text: String::new(),
        millis: 5,
        input_tokens: 1,
        output_tokens: 2,
    };
    let records = BTreeMap::from([
        (
            "t".to_string(),
            Record {
                hash: "h".into(),
                outcome: out(Kind::Pass),
            },
        ),
        (
            "u".to_string(),
            Record {
                hash: "h".into(),
                outcome: out(Kind::Leaked),
            },
        ),
    ]);
    let r = report("m", &cases, &records, 2, &None);
    assert!(
        r.contains("| all | 2 | 1 (50%) | 0 | 0 | 0 | 1 | 0 | 0 |"),
        "{r}"
    );
    assert!(
        r.contains("| x | 1 | 0 (0%) | 0 | 0 | 0 | 1 |") && r.contains("`u` (Leaked): why"),
        "{r}"
    );
}

/// The models of `BENCH_MODELS` (handles of your config, like `opencode/opencode-go/glm-5.3-flash`), asked
/// the cases they have no record of, `BENCH_MAX_REQUESTS` at most per model (default 60).
#[tokio::test]
#[ignore = "sends requests to the models of BENCH_MODELS"]
async fn bench_toolcalls() {
    let models: Vec<String> = std::env::var("BENCH_MODELS")
        .expect("set BENCH_MODELS=handle,handle")
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let max: usize = std::env::var("BENCH_MAX_REQUESTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60);
    let mut cases = load_cases();
    if let Ok(f) = std::env::var("BENCH_FILTER") {
        cases.retain(|c| c.id.contains(&f) || c.tags.contains(&f));
    }
    assert!(!cases.is_empty(), "BENCH_FILTER matches no case");
    let ctx = load_ctx();
    // Free: every case must be passable with the tools Claude Code really sends, before a request is spent.
    for case in &cases {
        let case = with_cwd(case, &ctx.cwd);
        let (_, read) = dialog(&case, &ctx);
        let (kind, detail) = grade(&case, &ctx, &read, &golden_reply(&case));
        assert_eq!(kind, Kind::Pass, "{}: {detail}", case.id);
    }
    let path = mmate::config::default_config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let own: Value = jsonc_parser::parse_to_serde_value::<Value>(
        text.trim_start_matches('\u{feff}'),
        &Default::default(),
    )
    .unwrap();
    // The harness settings name models by handles that depend on the build that wrote them; the run needs none.
    let mut own = own;
    own.as_object_mut().map(|o| o.remove("harnesses"));
    // `openrouter/<id>` is that model on OpenRouter, with the key you stored by `mmate auth add openrouter`;
    // the provider is added here, so your config needs none.
    for m in models.iter().filter(|m| m.starts_with("openrouter/")) {
        own["providers"]["bench-openrouter"] = json!({ "api": "chat", "baseUrl": "https://openrouter.ai/api/v1",
            "auth": { "credential": "openrouter" } });
        // BENCH_PROVIDER is JSON merged into that provider (`{"body":{"temperature":0.2}}`, a `replace`
        // list): the way to try a setting before it is built into mmate. Pair it with BENCH_VARIANT.
        if let Some(patch) = std::env::var("BENCH_PROVIDER")
            .ok()
            .filter(|v| !v.is_empty())
        {
            let patch: Value = serde_json::from_str(&patch).expect("BENCH_PROVIDER is JSON");
            for (k, v) in patch.as_object().expect("BENCH_PROVIDER is an object") {
                own["providers"]["bench-openrouter"][k] = v.clone();
            }
        }
        own["models"][m.as_str()] =
            json!({ "provider": "bench-openrouter", "id": &m["openrouter/".len()..] });
    }
    let router = spawn_router(&own, None).await;
    let mut out = format!("# Tool calls, {} cases, {}\n", cases.len(), ctx.version);
    for m in &models {
        let (asked, stopped) = run_model(
            router,
            m,
            &cases,
            &ctx,
            max,
            jobs(),
            env_flag("BENCH_FORCE"),
        )
        .await;
        out += &report(m, &cases, &load_records(m), asked, &stopped);
    }
    println!("{out}");
    let _ = std::fs::create_dir_all(concat!(env!("CARGO_MANIFEST_DIR"), "/target/bench"));
    let _ = std::fs::write(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/target/bench/toolcalls-report.md"
        ),
        &out,
    );
}
