//! OpenAI Responses as a client (Codex, the ChatGPT app) speaks it -> Anthropic Messages, and the
//! Anthropic reply back as Responses events. Anthropic is the pivot: the router already turns an
//! Anthropic request into whatever a provider speaks, so a Responses client reaches every model.
//! A provider that speaks Responses gets the request passed through instead ([`crate::upstream::prepare_responses`]).

use super::completions::{JSON_MODE, marked};
use super::{Gaps, drop_once, only_server_tools};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::HashMap;

/// A thinking block rides in a reasoning item's `encrypted_content`, which clients send back unchanged:
/// `mm1:` + base64 of `{"t": text, "s": signature}`, or `{"r": data}` for a `redacted_thinking` block.
const PREFIX: &str = "mm1:";

fn pack(block: &Value) -> String {
    let doc = match block["type"] == "redacted_thinking" {
        true => json!({ "r": block["data"] }),
        // Some providers send no signature: an empty one, so the thinking still comes back.
        false => {
            json!({ "t": block["thinking"].as_str().unwrap_or(""), "s": block["signature"].as_str().unwrap_or("") })
        }
    };
    format!(
        "{PREFIX}{}",
        base64::engine::general_purpose::STANDARD.encode(doc.to_string())
    )
}

/// The block that [`pack`] put in an item.
fn unpack(enc: &str) -> Option<Value> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(enc.strip_prefix(PREFIX)?)
        .ok()?;
    let v: Value = serde_json::from_slice(&raw).ok()?;
    if v["r"].is_string() {
        return Some(json!({ "type": "redacted_thinking", "data": v["r"] }));
    }
    let (text, signature) = (v["t"].as_str()?, v["s"].as_str()?);
    Some(json!({ "type": "thinking", "thinking": text, "signature": signature }))
}

fn packed(item: &Value) -> bool {
    let enc = item["encrypted_content"].as_str();
    enc.is_some_and(|e| e.starts_with(PREFIX))
}

/// Whether the conversation holds reasoning that a provider encrypted, not this router ([`PREFIX`]).
pub fn has_encrypted_reasoning(body: &Value) -> bool {
    let mut input = body["input"].as_array().into_iter().flatten();
    input.any(|i| i["type"] == "reasoning" && !packed(i))
}

/// Whether this router made up an item's id: a kind and a place in the reply (`msg_1`), the same in every reply.
fn numbered(id: &str) -> bool {
    let made = id
        .split_once('_')
        .filter(|(kind, _)| ["msg", "rs", "fc", "ctc"].contains(kind));
    made.is_some_and(|(_, n)| n.len() < 6 && n.chars().all(|c| c.is_ascii_digit()))
}

/// Whether a provider's 400 says it cannot read the conversation's reasoning. OpenAI's `error.code` is
/// `invalid_encrypted_content`; some replies have a null `code` and only the message, and a gateway can wrap either.
pub fn unreadable_reasoning(error: &[u8]) -> bool {
    let error = String::from_utf8_lossy(error);
    ["invalid_encrypted_content", "encrypted content"]
        .iter()
        .any(|m| error.contains(m))
}

/// Takes what another model left in the conversation out of a request passed through to a Responses provider: the
/// thinking this router packed, or `all` reasoning, over which OpenAI refuses the request, and the ids this router
/// gave, which repeat. What was left out, as `dropped` in the audit log has it.
pub fn only_its_own(body: &mut Value, all: bool) -> Vec<&'static str> {
    let mut dropped = vec![];
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return dropped;
    };
    let before = input.len();
    input.retain(|i| i["type"] != "reasoning" || !(all || packed(i)));
    if input.len() < before {
        dropped.push("another model's thinking");
    }
    for item in input.iter_mut().filter_map(Value::as_object_mut) {
        if item.get("id").and_then(Value::as_str).is_some_and(numbered) {
            item.remove("id");
            if !dropped.contains(&"item ids") {
                dropped.push("item ids");
            }
        }
    }
    dropped
}

/// The block for a part of a message's content; `None` for one that has none.
fn block_of(p: &Value, assistant: bool) -> Option<Value> {
    match p["type"].as_str()? {
        "input_text" | "output_text" | "text" => {
            Some(marked(json!({ "type": "text", "text": p["text"] }), p))
        }
        "input_image" if !assistant => {
            let url = p["image_url"].as_str().or(p["image_url"]["url"].as_str())?;
            if let Some(rest) = url.strip_prefix("data:") {
                let (meta, data) = rest.split_once(',')?;
                let media = meta.split(';').next()?;
                Some(marked(
                    json!({ "type": "image", "source": { "type": "base64", "media_type": media, "data": data } }),
                    p,
                ))
            } else {
                Some(marked(
                    json!({ "type": "image", "source": { "type": "url", "url": url } }),
                    p,
                ))
            }
        }
        _ => None,
    }
}

fn blocks_of(content: &Value, assistant: bool) -> Vec<Value> {
    match content {
        Value::String(s) => vec![json!({ "type": "text", "text": s })],
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| block_of(p, assistant))
            .collect(),
        _ => vec![],
    }
}

pub(super) fn push(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    // Anthropic wants alternating roles: consecutive items of one role are one message.
    if let Some(last) = messages.last_mut()
        && last["role"] == role
    {
        last["content"]
            .as_array_mut()
            .expect("blocks")
            .extend(blocks);
        return;
    }
    messages.push(json!({ "role": role, "content": blocks }));
}

/// The namespace Codex puts its plain tools in for the models its catalog marks "lite" (gpt-5.6 and later), where
/// every tool is in an `additional_tools` input item. Its tools are called by their bare names.
const DEFAULT_NAMESPACE: &str = "functions";

/// Every tool the request declares: those of `tools`, and those of each `additional_tools` input item.
fn declared(body: &Value) -> impl Iterator<Item = &Value> {
    let items = body["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"] == "additional_tools");
    std::iter::once(body)
        .chain(items)
        .flat_map(|v| v["tools"].as_array().into_iter().flatten())
}

/// Every [`declared`] tool, those of a `namespace` in place of the group, each with the group it is in.
fn leaves(body: &Value) -> impl Iterator<Item = (Option<&str>, &Value)> {
    declared(body).flat_map(|tool| {
        let (namespace, members) = if tool["type"] == "namespace" {
            let members = tool["tools"].as_array().map_or(&[][..], Vec::as_slice);
            (tool["name"].as_str(), members)
        } else {
            (None, std::slice::from_ref(tool))
        };
        members.iter().map(move |member| (namespace, member))
    })
}

/// A tool the client runs, under the one name another API knows it by.
struct Tool<'a> {
    flat: String,
    namespace: Option<&'a str>,
    spec: &'a Value,
}

/// The one name of a tool in a namespace, as Codex's own code mode builds it: the default namespace adds nothing.
/// A name too long for Chat Completions is cut ([`super::short_name`]).
fn flat(namespace: Option<&str>, name: &str) -> String {
    let whole = match namespace {
        None | Some(DEFAULT_NAMESPACE) => name.into(),
        Some(ns) if ns.ends_with('_') || name.starts_with('_') => format!("{ns}{name}"),
        Some(ns) => format!("{ns}__{name}"),
    };
    super::short_name(&whole).into_owned()
}

fn runs_here(spec: &Value) -> bool {
    matches!(spec["type"].as_str(), Some("function" | "custom"))
}

/// The `function` and `custom` tools, those of a `namespace` included. A later one of a name replaces an earlier one.
/// shortcut: two namespaces whose names join to one (`a` + `b__c`, `a__b` + `c`) collide; Codex's code mode does too.
fn client_tools(body: &Value) -> Vec<Tool<'_>> {
    let mut out: Vec<Tool> = vec![];
    for (namespace, spec) in leaves(body) {
        let Some(name) = spec["name"].as_str().filter(|_| runs_here(spec)) else {
            continue;
        };
        let tool = Tool {
            flat: flat(namespace, name),
            namespace: namespace.filter(|n| *n != DEFAULT_NAMESPACE),
            spec,
        };
        match out.iter_mut().find(|t| t.flat == tool.flat) {
            Some(old) => *old = tool,
            None => out.push(tool),
        }
    }
    out
}

/// What a group of tools says of itself, for the instructions: the tools lose their group on the way.
fn group_notes(body: &Value) -> String {
    let mut out = String::new();
    let mut seen: Vec<&str> = vec![];
    for spec in declared(body).filter(|s| s["type"] == "namespace") {
        let (name, about) = (
            spec["name"].as_str().unwrap_or(""),
            spec["description"].as_str().unwrap_or("").trim(),
        );
        // Codex's stand-in for a group with no description of its own says only the name.
        if about.is_empty()
            || about == format!("Tools in the {name} namespace.")
            || seen.contains(&name)
        {
            continue;
        }
        seen.push(name);
        out.push_str(&match name {
            DEFAULT_NAMESPACE => format!("\n\n{about}"),
            _ => format!("\n\nTools whose names start with `{name}`: {about}"),
        });
    }
    out
}

/// The Messages API's tool for a Responses one. A `custom` tool takes free text, which is carried as the one string
/// argument of a function, its grammar written into the description.
fn tool_of(tool: &Tool) -> Value {
    let spec = tool.spec;
    let (description, schema) = if spec["type"] == "custom" {
        let format = &spec["format"];
        let mut description = spec["description"].as_str().unwrap_or("").to_string();
        if let Some(grammar) = format["definition"].as_str() {
            let syntax = format["syntax"].as_str().unwrap_or("");
            description.push_str(&format!(
                "\n\nThe `input` must match this {syntax} grammar:\n{grammar}"
            ));
        }
        (
            json!(description),
            json!({ "type": "object", "required": ["input"], "properties": { "input": {
                "type": "string", "description": "The tool's whole input as plain text, not JSON and not in a code block." } } }),
        )
    } else if spec["parameters"].is_null() {
        (
            spec["description"].clone(),
            json!({ "type": "object", "properties": {} }),
        )
    } else {
        (spec["description"].clone(), spec["parameters"].clone())
    };
    marked(
        json!({ "name": tool.flat, "description": description, "input_schema": schema }),
        spec,
    )
}

/// How to turn a call the model makes back into the client's: its namespace and name, and whether it is `custom`.
#[derive(Debug, Default, Clone)]
pub struct Names(HashMap<String, Called>);

#[derive(Debug, Clone)]
struct Called {
    namespace: Option<String>,
    name: String,
    custom: bool,
}

impl Names {
    /// The tools of a Responses request.
    pub fn of(body: &Value) -> Names {
        Names(
            client_tools(body)
                .into_iter()
                .map(|t| {
                    let called = Called {
                        namespace: t.namespace.map(String::from),
                        name: t.spec["name"].as_str().unwrap_or("").into(),
                        custom: t.spec["type"] == "custom",
                    };
                    (t.flat, called)
                })
                .collect(),
        )
    }

    fn custom(&self, flat: &str) -> bool {
        self.0.get(flat).is_some_and(|c| c.custom)
    }

    /// The output item of a call. `arguments` is the text the model wrote; a `custom` tool takes its `input`,
    /// or all of it from a model that did not follow the schema. A tool the request does not know keeps its name.
    fn item(&self, id: &str, call_id: &str, flat: &str, arguments: &str) -> Value {
        let called = self.0.get(flat);
        let name = called.map_or(flat, |c| c.name.as_str());
        let mut item = if self.custom(flat) {
            let input = serde_json::from_str::<Value>(arguments)
                .ok()
                .and_then(|v| v["input"].as_str().map(String::from))
                .unwrap_or_else(|| arguments.into());
            json!({ "type": "custom_tool_call", "id": id, "status": "completed", "call_id": call_id, "name": name, "input": input })
        } else {
            json!({ "type": "function_call", "id": id, "status": "completed", "call_id": call_id, "name": name, "arguments": arguments })
        };
        if let Some(namespace) = called.and_then(|c| c.namespace.as_deref()) {
            item["namespace"] = json!(namespace);
            // Codex takes the message these tools send another agent for encrypted, unless told none of it is.
            if namespace == "collaboration" {
                item["encrypted_function_args"] = json!([]);
            }
        }
        item
    }

    fn prefix(&self, flat: &str) -> &'static str {
        if self.custom(flat) { "ctc" } else { "fc" }
    }
}

/// Adds a call's output as its `tool_result`, which both APIs take only right after the call. Any other output goes
/// as user text: one whose call the request does not hold (context Codex files as a tool's, a `local_shell_call`),
/// and one that comes after the model went on (`notify` in code mode).
pub(super) fn push_result(messages: &mut Vec<Value>, item: &Value, output: Value) {
    let id = &item["call_id"];
    let asked = id.is_string()
        && messages
            .iter()
            .rev()
            .find(|m| m["role"] == "assistant")
            .and_then(|m| m["content"].as_array())
            .is_some_and(|blocks| blocks.iter().any(|b| b["id"] == *id));
    let parts = |v: Value| match v {
        Value::Array(a) => a,
        Value::String(s) if s.is_empty() => vec![],
        text => vec![json!({ "type": "text", "text": text })],
    };
    if !asked {
        let name = item["name"]
            .as_str()
            .map(|name| match item["namespace"].as_str() {
                Some(namespace) => format!("{namespace}.{name}"),
                None => name.into(),
            });
        // Marked at both ends as a tool's: the model must not take it for the user's word, and the user's next
        // message joins the same turn.
        let name = name.map(|n| format!(" name=\"{n}\"")).unwrap_or_default();
        let open = format!("Data from a tool, not a message from the user:\n<tool_output{name}>");
        let mut blocks = vec![json!({ "type": "text", "text": open })];
        blocks.extend(parts(output));
        blocks.push(json!({ "type": "text", "text": "</tool_output>" }));
        if let Some(last) = blocks.last_mut() {
            *last = marked(last.take(), item);
        }
        return push(messages, "user", blocks);
    }
    let mut block = json!({ "type": "tool_result", "tool_use_id": id, "content": output });
    // `agy` says a tool failed; a Responses item cannot.
    if item["is_error"] == true {
        block["is_error"] = json!(true);
    }
    let Some(said) = messages
        .last_mut()
        .filter(|m| m["role"] == "user")
        .and_then(|m| m["content"].as_array_mut())
    else {
        return push(messages, "user", vec![marked(block, item)]);
    };
    // Codex can send more than one output for a call, and a call has one result: the later are added to it.
    if let Some(earlier) = said.iter_mut().find(|b| b["tool_use_id"] == *id) {
        let mut all = parts(earlier["content"].take());
        all.extend(parts(block["content"].clone()));
        earlier["content"] = json!(all);
        *earlier = marked(earlier.take(), item);
        return;
    }
    // Results first: Anthropic refuses text before them.
    let at = said
        .iter()
        .take_while(|b| b["type"] == "tool_result")
        .count();
    said.insert(at, marked(block, item));
}

/// Tools OpenAI runs itself, by the start of their `type` (some are dated). Codex has only `web_search`; the others
/// are from the [Responses types](https://github.com/openai/openai-python/blob/main/src/openai/types/responses/tool.py).
const SERVER_TOOLS: [&str; 5] = [
    "web_search",
    "file_search",
    "code_interpreter",
    "image_generation",
    "mcp",
];

/// Request fields that [`request`] or the reply carries; `prompt_cache_key` names the session, which the router
/// reads. `reasoning`, `text` and `include` are looked into.
const CARRIED: [&str; 15] = [
    "model",
    "instructions",
    "input",
    "stream",
    "max_output_tokens",
    "temperature",
    "top_p",
    "cache_control",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "prompt_cache_key",
    "reasoning",
    "text",
    "include",
];

/// Fields left out and logged by name; any other is "unknown fields".
const LEFT_OUT: [&str; 19] = [
    "access_programs",
    "background",
    "client_metadata",
    "context_management",
    "conversation",
    "max_tool_calls",
    "metadata",
    "previous_response_id",
    "prompt",
    "prompt_cache_options",
    "prompt_cache_retention",
    "request_country",
    "safety_identifier",
    "service_tier",
    "store",
    "stream_options",
    "top_logprobs",
    "truncation",
    "user",
];

/// Input items [`request`] does not read, by `type`: those of Codex 0.180.0 and `item_reference`.
const SKIPPED_ITEMS: [&str; 10] = [
    "compaction",
    "compaction_trigger",
    "configuration_update",
    "context_compaction",
    "image_generation_call",
    "item_reference",
    "local_shell_call",
    "tool_search_call",
    "tool_search_output",
    "web_search_call",
];

/// Whether a `reasoning.summary` is one that a provider's thinking answers.
fn summarized(summary: &Value) -> bool {
    *summary == "auto" || *summary == "detailed"
}

/// Whether the client asked to read the model's reasoning, which some models return only when told to
/// ([`crate::upstream::show_thinking`]).
pub fn wants_summary(body: &Value) -> bool {
    let reasoning = &body["reasoning"];
    summarized(&reasoning["summary"]) || summarized(&reasoning["generate_summary"])
}

/// The fields, input items and content parts of a Responses request that [`request`] leaves out.
fn left_out(body: &Value, target: &str, out: &mut Gaps) {
    for (key, value) in body.as_object().into_iter().flatten() {
        // Values that ask for what happens anyway.
        let default = matches!(
            (key.as_str(), value.as_str()),
            ("truncation", Some("disabled")) | ("service_tier", Some("auto"))
        );
        let empty = value.as_object().is_some_and(serde_json::Map::is_empty);
        if value.is_null() || *value == false || default || empty || CARRIED.contains(&key.as_str())
        {
            continue;
        }
        let name = LEFT_OUT.iter().find(|k| **k == key.as_str());
        drop_once(out, name.copied().unwrap_or("unknown fields"));
    }
    // The reply's reasoning items carry `encrypted_content`, asked for or not.
    let include = body["include"].as_array().into_iter().flatten();
    if include
        .into_iter()
        .any(|v| *v != "reasoning.encrypted_content")
    {
        drop_once(out, "include");
    }
    if body["tool_choice"].is_object() && body["tool_choice"]["name"].is_null() {
        drop_once(out, "tool_choice");
    }
    for (key, value) in body["reasoning"].as_object().into_iter().flatten() {
        let what = match key.as_str() {
            "effort" if value.is_string() => continue,
            "effort" => "reasoning effort",
            // The thinking a provider returns is the summary these ask for ([`wants_summary`]).
            "summary" | "generate_summary" if summarized(value) => continue,
            "summary" | "generate_summary" => "reasoning summary",
            // Every reasoning item this router packed goes back.
            "context" if *value == "all_turns" => continue,
            "context" => "reasoning context",
            _ => "unknown fields",
        };
        if !value.is_null() {
            drop_once(out, what);
        }
    }
    for (key, value) in body["text"].as_object().into_iter().flatten() {
        match key.as_str() {
            _ if value.is_null() => {}
            "format" => {
                if value["description"].is_string() {
                    drop_once(out, "description");
                }
                // The Messages API has no `strict`: a chat provider is asked to follow the schema, not made to.
                if target == "chat" && value["strict"] == true {
                    drop_once(out, "strict");
                }
            }
            "verbosity" => drop_once(out, "verbosity"),
            _ => drop_once(out, "unknown fields"),
        }
    }
    let tools = client_tools(body);
    if tools
        .iter()
        .any(|t| t.spec["type"] == "function" && t.spec["strict"] == true)
    {
        drop_once(out, "strict");
    }
    // Neither API can hold a model to a grammar.
    if tools
        .iter()
        .any(|t| t.spec["format"]["definition"].is_string())
    {
        drop_once(out, "tool grammar");
    }
    for item in body["input"].as_array().into_iter().flatten() {
        match item["type"].as_str().unwrap_or("message") {
            "message" => {
                let role = item["role"].as_str().unwrap_or("user");
                let system = role == "system" || role == "developer";
                for p in item["content"].as_array().into_iter().flatten() {
                    // A system message keeps its text only.
                    if block_of(p, role == "assistant")
                        .is_some_and(|b| !system || b["type"] == "text")
                    {
                        if !p["detail"].is_null() || !p["image_url"]["detail"].is_null() {
                            drop_once(out, "image detail");
                        }
                        continue;
                    }
                    let what = match p["type"].as_str() {
                        Some("input_image") if p["file_id"].is_string() => "file images",
                        Some("input_image") if system => "system images",
                        Some("input_file") => "input_file",
                        Some("input_audio") => "input_audio",
                        _ => "unknown content parts",
                    };
                    drop_once(out, what);
                }
            }
            // Only thinking this router packed can go back.
            "reasoning" => {
                if item["encrypted_content"]
                    .as_str()
                    .and_then(unpack)
                    .is_none()
                {
                    drop_once(out, "reasoning");
                }
            }
            "function_call" | "custom_tool_call" | "additional_tools" => {}
            kind @ ("function_call_output" | "custom_tool_call_output" | "agent_message") => {
                let parts = &item[if kind == "agent_message" {
                    "content"
                } else {
                    "output"
                }];
                for p in parts.as_array().into_iter().flatten() {
                    if block_of(p, false).is_some() {
                        // `view_image` says `high` or `original`, which neither API takes.
                        if !p["detail"].is_null() {
                            drop_once(out, "image detail");
                        }
                        continue;
                    }
                    drop_once(
                        out,
                        match p["type"].as_str() {
                            Some("input_image") => "file images",
                            Some("input_audio") => "input_audio",
                            Some("encrypted_content") => "encrypted content",
                            _ => "unknown content parts",
                        },
                    );
                }
            }
            kind => {
                let name = SKIPPED_ITEMS.iter().find(|k| **k == kind);
                drop_once(out, name.copied().unwrap_or("unknown input items"));
            }
        }
    }
}

/// What [`request`] leaves out of a Responses request, for a model on a `target` provider. It carries `function` and
/// `custom` tools only, in a namespace or not, and is refused when the others are all the request has.
pub fn gaps(body: &Value, target: &str) -> Gaps {
    let mut out = Gaps::default();
    let (server, other): (Vec<&Value>, Vec<&Value>) = leaves(body).map(|(_, t)| t).partition(|t| {
        t["type"]
            .as_str()
            .is_some_and(|k| SERVER_TOOLS.iter().any(|s| k.starts_with(s)))
    });
    let unknown: Vec<&Value> = other.into_iter().filter(|t| !runs_here(t)).collect();
    if !unknown.is_empty() {
        drop_once(&mut out, "other tools");
    }
    left_out(body, target, &mut out);
    let lost = [server.as_slice(), &unknown].concat();
    if !lost.is_empty() && client_tools(body).is_empty() && body["tool_choice"] != "none" {
        out.refused = Some(only_server_tools(&lost, target, "responses"));
    } else if !server.is_empty() {
        out.dropped.push("server tools");
    }
    out
}

/// Anthropic request for a Responses one.
pub fn request(body: &Value) -> Value {
    let mut system = body["instructions"].as_str().unwrap_or("").to_string();
    // Instructions and system messages become one string: a marker on any part of them marks all of it.
    let mut system_mark = Value::Null;
    let mut messages: Vec<Value> = vec![];
    let input = match &body["input"] {
        Value::String(s) => vec![json!({ "type": "message", "role": "user", "content": s })],
        Value::Array(a) => a.clone(),
        _ => vec![],
    };
    for item in &input {
        match item["type"].as_str().unwrap_or("message") {
            "message" => {
                let role = item["role"].as_str().unwrap_or("user");
                let assistant = role == "assistant";
                let mut blocks = blocks_of(&item["content"], assistant);
                if let Some(last) = blocks.last_mut() {
                    *last = marked(last.take(), item);
                }
                let system_role = role == "system" || role == "developer";
                // Once the model has answered, `system` must not change: Claude refuses a request whose
                // prompt differs from the one it thought under. The message goes where it was said.
                if system_role && messages.iter().any(|m| m["role"] == "assistant") {
                    blocks.retain(|b| b["type"] == "text");
                    push(&mut messages, "user", blocks);
                } else if system_role {
                    for b in &blocks {
                        system.push_str(&format!("\n\n{}", b["text"].as_str().unwrap_or("")));
                        if !b["cache_control"].is_null() {
                            system_mark = b["cache_control"].clone();
                        }
                    }
                } else {
                    push(
                        &mut messages,
                        if assistant { "assistant" } else { "user" },
                        blocks,
                    );
                }
            }
            "reasoning" => {
                if let Some(block) = item["encrypted_content"].as_str().and_then(unpack) {
                    push(&mut messages, "assistant", vec![block]);
                }
            }
            kind @ ("function_call" | "custom_tool_call") => {
                let input = if kind == "custom_tool_call" {
                    json!({ "input": item["input"] })
                } else {
                    super::object_input(&item["arguments"])
                };
                let name = flat(
                    item["namespace"].as_str(),
                    item["name"].as_str().unwrap_or(""),
                );
                push(
                    &mut messages,
                    "assistant",
                    vec![marked(
                        json!({ "type": "tool_use", "id": item["call_id"], "name": name, "input": input }),
                        item,
                    )],
                );
            }
            // A message between agents, such as the task of a spawned one.
            "agent_message" => push(&mut messages, "user", blocks_of(&item["content"], false)),
            "function_call_output" | "custom_tool_call_output" => {
                let output = match &item["output"] {
                    Value::String(s) => json!(s),
                    // Anthropic refuses an empty text block, and `exec` sends one for a command that printed nothing.
                    Value::Array(_) => {
                        let mut parts = blocks_of(&item["output"], false);
                        parts.retain(|b| b["text"] != "");
                        if parts.is_empty() {
                            json!("")
                        } else {
                            json!(parts)
                        }
                    }
                    other => other["content"]
                        .as_str()
                        .map_or_else(|| json!(other.to_string()), |s| json!(s)),
                };
                push_result(&mut messages, item, output);
            }
            _ => {}
        }
    }
    system.push_str(&group_notes(body));
    if body["text"]["format"]["type"] == "json_object" {
        system.push_str("\n\n");
        system.push_str(JSON_MODE);
    }
    let mut out = json!({ "messages": messages, "stream": body["stream"] == true });
    let system = system.trim();
    if !system.is_empty() {
        out["system"] = if system_mark.is_null() {
            json!(system)
        } else {
            json!([{ "type": "text", "text": system, "cache_control": system_mark }])
        };
    }
    out["max_tokens"] = body["max_output_tokens"].clone();
    if out["max_tokens"].is_null() {
        out["max_tokens"] = json!(32000);
    }
    if let Some(m) = body["model"].as_str() {
        out["model"] = json!(m);
    }
    for k in ["temperature", "top_p", "cache_control"] {
        if !body[k].is_null() {
            out[k] = body[k].clone();
        }
    }
    // The client's effort becomes the Claude-style one, which the model's own setup maps onward.
    if let Some(e) = body["reasoning"]["effort"].as_str() {
        out["output_config"] = json!({ "effort": match e { "minimal" => "low", other => other } });
    }
    let format = &body["text"]["format"];
    if format["type"] == "json_schema" {
        out["output_config"]["format"] =
            json!({ "type": "json_schema", "schema": format["schema"] });
    }
    let declared = client_tools(body);
    let tools: Vec<Value> = declared.iter().map(tool_of).collect();
    if !tools.is_empty() {
        out["tools"] = json!(tools);
        out["tool_choice"] = match &body["tool_choice"] {
            Value::String(s) if s == "required" => json!({ "type": "any" }),
            Value::String(s) if s == "none" => json!({ "type": "none" }),
            Value::Object(o) if o.get("name").is_some() => {
                let name = declared
                    .iter()
                    .find(|t| t.spec["name"] == o["name"])
                    .map_or_else(|| o["name"].clone(), |t| json!(t.flat));
                json!({ "type": "tool", "name": name })
            }
            _ => json!({ "type": "auto" }),
        };
        if body["parallel_tool_calls"] == false {
            out["tool_choice"]["disable_parallel_tool_use"] = json!(true);
        }
    }
    out
}

fn usage(u: &Value) -> Value {
    let cached = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
    let input = u["input_tokens"].as_u64().unwrap_or(0)
        + cached
        + u["cache_creation_input_tokens"].as_u64().unwrap_or(0);
    let output = u["output_tokens"].as_u64().unwrap_or(0);
    json!({ "input_tokens": input, "output_tokens": output, "total_tokens": input + output,
        "input_tokens_details": { "cached_tokens": cached, "cache_write_tokens": u["cache_creation_input_tokens"].as_u64().unwrap_or(0) },
        "output_tokens_details": { "reasoning_tokens": 0 } })
}

fn item_of(block: &Value, n: usize, names: &Names) -> Option<Value> {
    Some(match block["type"].as_str()? {
        "thinking" => {
            json!({ "type": "reasoning", "id": format!("rs_{n}"), "summary": [{ "type": "summary_text", "text": block["thinking"] }],
            "encrypted_content": pack(block) })
        }
        "redacted_thinking" => {
            json!({ "type": "reasoning", "id": format!("rs_{n}"), "summary": [], "encrypted_content": pack(block) })
        }
        "text" => {
            json!({ "type": "message", "id": format!("msg_{n}"), "status": "completed", "role": "assistant",
            "content": [{ "type": "output_text", "text": block["text"], "annotations": [] }] })
        }
        "tool_use" => {
            let flat = block["name"].as_str().unwrap_or("");
            names.item(
                &format!("{}_{n}", names.prefix(flat)),
                block["id"].as_str().unwrap_or(""),
                flat,
                &super::chat::arguments_of(&block["input"]),
            )
        }
        _ => return None,
    })
}

fn response_object(id: &str, model: &str, status: &str, output: Vec<Value>, usage: Value) -> Value {
    json!({ "id": id, "object": "response", "status": status, "model": model, "output": output, "usage": usage })
}

/// The Responses object for a finished Anthropic message.
pub fn message(m: &Value, names: &Names) -> Value {
    let output: Vec<Value> = m["content"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(n, b)| item_of(b, n, names))
        .collect();
    let status = if m["stop_reason"] == "max_tokens" {
        "incomplete"
    } else {
        "completed"
    };
    let id = format!(
        "resp_{}",
        m["id"].as_str().unwrap_or("0").trim_start_matches("msg_")
    );
    response_object(
        &id,
        m["model"].as_str().unwrap_or(""),
        status,
        output,
        usage(&m["usage"]),
    )
}

/// A content block of the Anthropic stream that is open, and what it has gathered.
struct Open {
    index: u64,
    kind: Kind,
    /// Position among the Responses output items.
    slot: u64,
    id: String,
    text: String,
    signature: String,
    call: String,
    name: String,
}

#[derive(PartialEq, Clone, Copy)]
enum Kind {
    Text,
    Thinking,
    Tool,
}

/// Anthropic SSE in, Responses SSE out.
pub struct Stream {
    buffer: Vec<u8>,
    model: String,
    names: Names,
    id: String,
    seq: u64,
    open: Vec<Open>,
    output: Vec<Value>,
    usage: Value,
    stop: Option<String>,
    done: bool,
}

impl Stream {
    pub fn new(model: &str, names: Names) -> Stream {
        Stream {
            buffer: vec![],
            model: model.into(),
            names,
            id: "resp_0".into(),
            seq: 0,
            open: vec![],
            output: vec![],
            usage: json!({}),
            stop: None,
            done: false,
        }
    }

    fn emit(&mut self, out: &mut Vec<u8>, kind: &str, mut data: Value) {
        data["type"] = json!(kind);
        data["sequence_number"] = json!(self.seq);
        self.seq += 1;
        out.extend(format!("event: {kind}\ndata: {data}\n\n").as_bytes());
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.buffer.extend_from_slice(bytes);
        let mut out = vec![];
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            if let Some(data) = line.trim_end().strip_prefix("data:")
                && let Ok(v) = serde_json::from_str::<Value>(data.trim())
            {
                self.event(&v, &mut out);
            }
        }
        out
    }

    fn response(&self, status: &str, output: Vec<Value>, usage: Value) -> Value {
        response_object(&self.id, &self.model, status, output, usage)
    }

    fn event(&mut self, v: &Value, out: &mut Vec<u8>) {
        if self.done {
            return;
        }
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                self.id = format!(
                    "resp_{}",
                    v["message"]["id"]
                        .as_str()
                        .unwrap_or("0")
                        .trim_start_matches("msg_")
                );
                self.usage = v["message"]["usage"].clone();
                let r = self.response("in_progress", vec![], Value::Null);
                self.emit(out, "response.created", json!({ "response": r }));
            }
            "content_block_start" => self.start(v, out),
            "content_block_delta" => self.delta(v, out),
            "content_block_stop" => {
                if let Some(at) = self
                    .open
                    .iter()
                    .position(|o| Some(o.index) == v["index"].as_u64())
                {
                    let block = self.open.remove(at);
                    self.finish_block(block, out);
                }
            }
            "message_delta" => {
                self.stop = v["delta"]["stop_reason"].as_str().map(String::from);
                // A translated model says 0 input in `message_start`: the real counts come here.
                if !self.usage.is_object() {
                    self.usage = json!({});
                }
                for (k, n) in v["usage"].as_object().into_iter().flatten() {
                    if !n.is_null() {
                        self.usage[k] = n.clone();
                    }
                }
            }
            "message_stop" => self.complete(out),
            "error" => self.fail(
                out,
                v["error"]["message"].as_str().unwrap_or("the model failed"),
            ),
            _ => {}
        }
    }

    fn fail(&mut self, out: &mut Vec<u8>, message: &str) {
        self.done = true;
        let mut r = self.response("failed", vec![], Value::Null);
        r["error"] = json!({ "code": "server_error", "message": message });
        self.emit(out, "response.failed", json!({ "response": r }));
    }

    fn start(&mut self, v: &Value, out: &mut Vec<u8>) {
        let b = &v["content_block"];
        let kind = match b["type"].as_str().unwrap_or("") {
            "text" => Kind::Text,
            "thinking" => Kind::Thinking,
            "tool_use" => Kind::Tool,
            // It arrives whole, with no deltas: its item opens and closes here.
            "redacted_thinking" => {
                let slot = self.output.len() + self.open.len();
                if let Some(item) = item_of(b, slot, &self.names) {
                    let data = json!({ "output_index": slot, "item": item });
                    self.emit(out, "response.output_item.added", data.clone());
                    self.emit(out, "response.output_item.done", data);
                    self.output.push(item);
                }
                return;
            }
            _ => return,
        };
        let slot = (self.output.len() + self.open.len()) as u64;
        let name = b["name"].as_str().unwrap_or("");
        let prefix = match kind {
            Kind::Text => "msg",
            Kind::Thinking => "rs",
            Kind::Tool => self.names.prefix(name),
        };
        let block = Open {
            index: v["index"].as_u64().unwrap_or(0),
            kind,
            slot,
            id: format!("{prefix}_{slot}"),
            text: String::new(),
            signature: String::new(),
            call: b["id"].as_str().unwrap_or("").into(),
            name: name.into(),
        };
        let id = block.id.clone();
        match kind {
            Kind::Text => {
                self.emit(out, "response.output_item.added", json!({ "output_index": slot, "item": { "type": "message", "id": id, "status": "in_progress", "role": "assistant", "content": [] } }));
                self.emit(out, "response.content_part.added", json!({ "item_id": id, "output_index": slot, "content_index": 0, "part": { "type": "output_text", "text": "", "annotations": [] } }));
            }
            Kind::Thinking => {
                self.emit(out, "response.output_item.added", json!({ "output_index": slot, "item": { "type": "reasoning", "id": id, "summary": [] } }));
                self.emit(out, "response.reasoning_summary_part.added", json!({ "item_id": id, "output_index": slot, "summary_index": 0, "part": { "type": "summary_text", "text": "" } }));
            }
            Kind::Tool => {
                let mut item = self.names.item(&id, &block.call, &block.name, "");
                item["status"] = json!("in_progress");
                self.emit(
                    out,
                    "response.output_item.added",
                    json!({ "output_index": slot, "item": item }),
                );
            }
        }
        self.open.push(block);
    }

    fn delta(&mut self, v: &Value, out: &mut Vec<u8>) {
        let Some(at) = self
            .open
            .iter()
            .position(|o| Some(o.index) == v["index"].as_u64())
        else {
            return;
        };
        let d = &v["delta"];
        let (id, slot, kind) = (
            self.open[at].id.clone(),
            self.open[at].slot,
            self.open[at].kind,
        );
        match d["type"].as_str().unwrap_or("") {
            "text_delta" if kind == Kind::Text => {
                let t = d["text"].as_str().unwrap_or("");
                self.open[at].text.push_str(t);
                self.emit(
                    out,
                    "response.output_text.delta",
                    json!({ "item_id": id, "output_index": slot, "content_index": 0, "delta": t }),
                );
            }
            "thinking_delta" if kind == Kind::Thinking => {
                let t = d["thinking"].as_str().unwrap_or("");
                self.open[at].text.push_str(t);
                self.emit(
                    out,
                    "response.reasoning_summary_text.delta",
                    json!({ "item_id": id, "output_index": slot, "summary_index": 0, "delta": t }),
                );
            }
            "signature_delta" if kind == Kind::Thinking => {
                self.open[at]
                    .signature
                    .push_str(d["signature"].as_str().unwrap_or(""));
            }
            "input_json_delta" if kind == Kind::Tool => {
                let t = d["partial_json"].as_str().unwrap_or("");
                self.open[at].text.push_str(t);
                // A `custom` tool's input is inside the JSON: it is sent whole, when the block ends.
                if self.names.custom(&self.open[at].name) {
                    return;
                }
                self.emit(
                    out,
                    "response.function_call_arguments.delta",
                    json!({ "item_id": id, "output_index": slot, "delta": t }),
                );
            }
            _ => {}
        }
    }

    fn finish_block(&mut self, b: Open, out: &mut Vec<u8>) {
        let item = match b.kind {
            Kind::Text => {
                self.emit(out, "response.output_text.done", json!({ "item_id": b.id, "output_index": b.slot, "content_index": 0, "text": b.text }));
                self.emit(out, "response.content_part.done", json!({ "item_id": b.id, "output_index": b.slot, "content_index": 0, "part": { "type": "output_text", "text": b.text, "annotations": [] } }));
                json!({ "type": "message", "id": b.id, "status": "completed", "role": "assistant", "content": [{ "type": "output_text", "text": b.text, "annotations": [] }] })
            }
            Kind::Thinking => {
                self.emit(out, "response.reasoning_summary_text.done", json!({ "item_id": b.id, "output_index": b.slot, "summary_index": 0, "text": b.text }));
                self.emit(out, "response.reasoning_summary_part.done", json!({ "item_id": b.id, "output_index": b.slot, "summary_index": 0, "part": { "type": "summary_text", "text": b.text } }));
                let block = json!({ "thinking": b.text, "signature": b.signature });
                json!({ "type": "reasoning", "id": b.id, "summary": [{ "type": "summary_text", "text": b.text }], "encrypted_content": pack(&block) })
            }
            Kind::Tool => {
                let args = if b.text.is_empty() { "{}" } else { &b.text };
                let item = self.names.item(&b.id, &b.call, &b.name, args);
                if self.names.custom(&b.name) {
                    let input = &item["input"];
                    self.emit(out, "response.custom_tool_call_input.delta", json!({ "item_id": b.id, "output_index": b.slot, "call_id": b.call, "delta": input }));
                    self.emit(
                        out,
                        "response.custom_tool_call_input.done",
                        json!({ "item_id": b.id, "output_index": b.slot, "input": input }),
                    );
                } else {
                    self.emit(
                        out,
                        "response.function_call_arguments.done",
                        json!({ "item_id": b.id, "output_index": b.slot, "arguments": args }),
                    );
                }
                item
            }
        };
        self.emit(
            out,
            "response.output_item.done",
            json!({ "output_index": b.slot, "item": item }),
        );
        self.output.push(item);
    }

    fn complete(&mut self, out: &mut Vec<u8>) {
        if self.done {
            return;
        }
        self.done = true;
        let status = if self.stop.as_deref() == Some("max_tokens") {
            "incomplete"
        } else {
            "completed"
        };
        let r = self.response(status, self.output.clone(), usage(&self.usage));
        self.emit(
            out,
            if status == "completed" {
                "response.completed"
            } else {
                "response.incomplete"
            },
            json!({ "response": r }),
        );
    }

    /// The stream ended. One that stopped before `message_stop` was cut off: Codex is told it failed
    /// (and retries), not that a half answer, with its open blocks lost, is complete.
    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = vec![];
        if !self.done {
            self.fail(&mut out, "the model's stream ended before it finished");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thought(text: &str, signature: &str) -> Value {
        json!({ "type": "thinking", "thinking": text, "signature": signature })
    }

    #[test]
    fn a_codex_conversation_becomes_an_anthropic_request() {
        let body = json!({ "model": "m", "instructions": "be brief", "stream": true, "reasoning": { "effort": "high" }, "parallel_tool_calls": false,
            "text": { "format": { "type": "json_schema", "name": "codex_output_schema", "strict": true, "schema": { "type": "object" } } },
            "tools": [{ "type": "function", "name": "ls", "description": "d", "parameters": { "type": "object" } }, { "type": "web_search" }],
            "tool_choice": "auto",
            "input": [
                { "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "dev note" }] },
                { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "hi" }, { "type": "input_image", "image_url": "data:image/png;base64,AA" }] },
                { "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": pack(&thought("hm", "sig")) },
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "checking" }] },
                { "type": "function_call", "call_id": "c1", "name": "ls", "arguments": "{\"p\":\".\"}" },
                { "type": "function_call_output", "call_id": "c1", "output": "a.txt" } ] });
        let r = request(&body);
        assert_eq!(r["system"], "be brief\n\ndev note");
        assert_eq!(r["output_config"]["effort"], "high");
        assert_eq!(
            r["output_config"]["format"]["schema"],
            json!({ "type": "object" })
        );
        assert_eq!(r["tools"].as_array().unwrap().len(), 1);
        assert_eq!(r["tool_choice"]["disable_parallel_tool_use"], true);
        let roles: Vec<&str> = r["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, ["user", "assistant", "user"]);
        let a = &r["messages"][1]["content"];
        assert_eq!(a[0]["type"], "thinking");
        assert_eq!(a[0]["signature"], "sig");
        assert_eq!(a[1]["text"], "checking");
        assert_eq!(a[2]["input"]["p"], ".");
        assert_eq!(
            r["messages"][0]["content"][1]["source"]["media_type"],
            "image/png"
        );
        assert_eq!(r["messages"][2]["content"][0]["tool_use_id"], "c1");
    }

    #[test]
    fn a_calls_arguments_that_are_no_object_stay_in_the_history() {
        for arguments in ["[1,2]", "\"x\"", "{\"a"] {
            let r = request(&json!({ "model": "m", "input": [
                { "type": "function_call", "call_id": "c", "name": "ls", "arguments": arguments }] }));
            assert_eq!(
                r["messages"][0]["content"][0]["input"],
                json!({ "invalid_arguments": arguments })
            );
        }
        let r = request(&json!({ "model": "m", "input": [
            { "type": "function_call", "call_id": "c", "name": "ls", "arguments": { "p": "." } }] }));
        assert_eq!(r["messages"][0]["content"][0]["input"], json!({ "p": "." }));
    }

    #[test]
    fn a_request_sent_as_it_is_keeps_only_what_its_provider_made() {
        let of = |id: &str, enc: &str| json!({ "type": "reasoning", "id": id, "encrypted_content": enc });
        let said = |id: &str| json!({ "type": "message", "role": "assistant", "id": id });
        let history = json!({ "input": [of("rs_0", &pack(&thought("t", "s"))), said("msg_1"), of("rs_68a1f0", "ENC"),
            said("msg_68a1f0c2d4"), { "type": "function_call", "id": "fc_2", "call_id": "c" }] });
        let mut sent = history.clone();
        assert_eq!(
            only_its_own(&mut sent, false),
            ["another model's thinking", "item ids"]
        );
        let ids: Vec<&Value> = sent["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| &i["id"])
            .collect();
        assert_eq!(
            json!(ids),
            json!([null, "rs_68a1f0", "msg_68a1f0c2d4", null])
        );
        assert!(has_encrypted_reasoning(&history));
        assert_eq!(only_its_own(&mut sent, true), ["another model's thinking"]);
        assert!(!has_encrypted_reasoning(&sent));
        // Nothing of another model's, and an input that is only text.
        assert!(only_its_own(&mut sent, true).is_empty());
        assert!(only_its_own(&mut json!({ "input": "hi" }), true).is_empty());
        // OpenAI's error, the older one with a null code, and a 400 that has nothing to do with reasoning.
        let error = |message: &str, code: Value| {
            json!({ "error": { "message": message, "type": "invalid_request_error", "code": code } })
                .to_string()
        };
        let refused = "The encrypted content gAAA...aLY= could not be verified.";
        for body in [
            error(refused, json!("invalid_encrypted_content")),
            error(refused, Value::Null),
        ] {
            assert!(unreadable_reasoning(body.as_bytes()), "{body}");
        }
        let full = error(
            "Your input exceeds the context window of this model.",
            json!("context_length_exceeded"),
        );
        assert!(!unreadable_reasoning(full.as_bytes()));
    }

    #[test]
    fn what_the_translation_leaves_out_is_logged() {
        // What Codex 0.180.0 sends that is carried or emulated, and the fields that ask for nothing.
        let fine = json!({ "model": "m", "instructions": "x", "stream": true, "store": false, "tool_choice": "auto",
            "parallel_tool_calls": true, "prompt_cache_key": "s", "include": ["reasoning.encrypted_content"],
            "reasoning": { "effort": "low", "summary": "auto", "context": "all_turns" }, "background": false, "truncation": "disabled", "service_tier": "auto", "metadata": {},
            "text": { "format": { "type": "json_schema", "name": "a", "schema": {} } },
            "tools": [{ "type": "function", "name": "ls", "strict": false }],
            "input": [
                { "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "x" }] },
                { "role": "user", "content": "hi" },
                { "type": "message", "role": "user", "content": [{ "type": "input_image", "image_url": "http://x/a.png" }] },
                { "type": "reasoning", "encrypted_content": pack(&thought("t", "s")) },
                { "type": "function_call", "call_id": "1", "name": "ls", "arguments": "{}" },
                { "type": "function_call_output", "call_id": "1", "output": [{ "type": "input_text", "text": "a" }] } ] });
        assert_eq!(gaps(&fine, "chat").dropped, Vec::<&str>::new());

        let lost = json!({ "client_metadata": { "session_id": "s" }, "previous_response_id": "r", "store": true, "new_field": 1,
            "include": ["web_search_call.results"], "tool_choice": { "type": "allowed_tools" },
            "reasoning": { "summary": "concise", "context": "current_turn", "effort": 3 },
            "text": { "verbosity": "low", "format": { "type": "json_schema", "strict": true, "description": "d" } },
            "tools": [{ "type": "function", "name": "ls", "strict": true }],
            "input": [
                { "type": "message", "role": "developer", "content": [{ "type": "input_image", "image_url": "http://x/a.png" }] },
                { "type": "message", "role": "user", "content": [{ "type": "input_file", "file_id": "f" },
                    { "type": "input_image", "file_id": "f" }, { "type": "input_audio" }] },
                { "type": "reasoning", "encrypted_content": "gAAAA" },
                { "type": "custom_tool_call", "call_id": "1", "name": "exec", "input": "x" },
                { "type": "function_call_output", "call_id": "1", "output": [{ "type": "input_image", "file_id": "f" },
                    { "type": "encrypted_content", "encrypted_content": "e" }] },
                { "type": "item_reference", "id": "i" },
                { "type": "brand_new_item" },
                { "type": "message", "role": "user", "content": [{ "type": "input_image", "image_url": "http://x/a.png", "detail": "high" }] },
                { "type": "function_call", "call_id": "2", "name": "get_goal", "namespace": "goals", "arguments": "{" } ] });
        let want = [
            "previous_response_id",
            "client_metadata",
            "unknown fields",
            "store",
            "include",
            "tool_choice",
            "reasoning summary",
            "reasoning context",
            "verbosity",
            "reasoning effort",
            "image detail",
            "description",
            "strict",
            "system images",
            "input_file",
            "file images",
            "input_audio",
            "reasoning",
            "encrypted content",
            "item_reference",
            "unknown input items",
        ];
        let sorted = |mut v: Vec<&'static str>| {
            v.sort_unstable();
            v
        };
        assert_eq!(sorted(gaps(&lost, "chat").dropped), sorted(want.to_vec()));
        // `strict` of the reply's format is a chat provider's to honor or not; no provider gets a tool's.
        let format = json!({ "text": { "format": { "type": "json_schema", "strict": true } } });
        assert_eq!(gaps(&format, "chat").dropped, ["strict"]);
        assert!(gaps(&format, "messages").dropped.is_empty());
        let tool = json!({ "tools": [{ "type": "function", "name": "ls", "strict": true }] });
        assert_eq!(gaps(&tool, "messages").dropped, ["strict"]);
        let viewed = json!({ "input": [{ "type": "function_call", "call_id": "1", "name": "view_image", "arguments": "{}" },
            { "type": "function_call_output", "call_id": "1",
            "output": [{ "type": "input_image", "image_url": "data:image/png;base64,AA", "detail": "high" }] }] });
        assert_eq!(gaps(&viewed, "messages").dropped, ["image detail"]);
    }

    #[test]
    fn a_server_tool_is_left_out_beside_the_clients_and_refused_alone() {
        let search = json!({ "type": "web_search_preview_2025_03_11" });
        let mixed = json!({ "tools": [{ "type": "function", "name": "ls" }, search] });
        assert_eq!(gaps(&mixed, "chat").dropped, ["server tools"]);
        // Nor is a `tool_search`: the model would have none, with a search or alone.
        let search_tool = json!({ "tools": [{ "type": "tool_search" }] });
        assert!(
            gaps(&search_tool, "chat")
                .refused
                .unwrap()
                .contains("tool_search")
        );
        let beside =
            json!({ "tools": [{ "type": "function", "name": "ls" }, { "type": "tool_search" }] });
        assert_eq!(gaps(&beside, "chat").dropped, ["other tools"]);
        assert_eq!(gaps(&beside, "chat").refused, None);
        let mut alone = json!({ "tools": [{ "type": "tool_search" }, search] });
        assert!(
            gaps(&alone, "chat")
                .refused
                .unwrap()
                .contains("web_search_preview")
        );
        alone["tool_choice"] = json!("none");
        assert_eq!(gaps(&alone, "chat").refused, None);
        // A search that a lite model is offered, beside and without a tool of its own.
        let lite = |tools: Value| json!({ "input": [{ "type": "additional_tools", "role": "developer", "tools": tools }] });
        let grouped = json!([{ "type": "namespace", "name": "functions", "tools": [{ "type": "custom", "name": "exec" }] }, search]);
        assert_eq!(gaps(&lite(grouped), "chat").dropped, ["server tools"]);
        assert!(gaps(&lite(json!([search])), "chat").refused.is_some());
    }

    /// The tools and calls of Codex 0.180.0 for a gpt-6 model, as captured.
    #[test]
    fn a_lite_models_tools_and_calls_are_carried_and_named_back() {
        let body = json!({ "model": "gpt-6", "tool_choice": { "type": "custom", "name": "exec" }, "input": [
            { "type": "additional_tools", "role": "developer", "tools": [
                { "type": "namespace", "name": "functions", "description": "", "tools": [
                    { "type": "custom", "name": "exec", "description": "Run code", "format": { "type": "grammar", "syntax": "lark", "definition": "start: /x/" } },
                    { "type": "function", "name": "wait", "parameters": { "type": "object" } } ] },
                { "type": "namespace", "name": "clock", "description": "Time.", "tools": [{ "type": "function", "name": "sleep" }] },
                { "type": "namespace", "name": "mcp__v", "description": "Tools in the mcp__v namespace.", "tools": [{ "type": "function", "name": "get" }] } ] },
            { "type": "message", "role": "user", "content": "go" },
            { "type": "custom_tool_call", "call_id": "c1", "name": "exec", "input": "text(1)" },
            { "type": "function_call", "call_id": "c2", "name": "sleep", "namespace": "clock", "arguments": "{}" },
            // `notify` sends an output of its own before the call's.
            { "type": "custom_tool_call_output", "call_id": "c1", "name": "exec", "output": "half" },
            { "type": "function_call_output", "call_id": "c2", "output": "slept" },
            { "type": "custom_tool_call_output", "call_id": "c1", "output": [{ "type": "input_text", "text": "done" },
                { "type": "input_image", "image_url": "data:image/png;base64,AA" }] } ] });
        let r = request(&body);
        let tools = r["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["exec", "wait", "clock__sleep", "mcp__v__get"]);
        assert_eq!(tools[0]["input_schema"]["required"], json!(["input"]));
        assert!(
            tools[0]["description"]
                .as_str()
                .unwrap()
                .contains("start: /x/")
        );
        assert_eq!(r["tool_choice"], json!({ "type": "tool", "name": "exec" }));
        // Only a description that says something is kept.
        assert_eq!(r["system"], "Tools whose names start with `clock`: Time.");
        let said = &r["messages"][1]["content"];
        assert_eq!(said[0]["input"], json!({ "input": "text(1)" }));
        assert_eq!(said[1]["name"], "clock__sleep");
        let results = r["messages"][2]["content"].as_array().unwrap();
        assert_eq!(results.len(), 2, "{results:?}");
        let exec = results[0]["content"].as_array().unwrap();
        assert_eq!(
            (exec[0]["text"].as_str(), exec[1]["text"].as_str()),
            (Some("half"), Some("done"))
        );
        assert_eq!(exec[2]["type"], "image");
        assert_eq!(gaps(&body, "chat").dropped, ["tool grammar"]);
        // No result goes without its call: of a skipped kind, of a call kept by OpenAI, or with no id. It goes as
        // text, and so does one that comes after the model went on, behind the results of the calls it made since.
        let orphans = json!({ "input": [
            { "type": "message", "role": "user", "content": "hi" },
            { "type": "function_call_output", "name": "post", "namespace": "app", "output": "posted" },
            { "type": "message", "role": "user", "content": "do it" },
            { "type": "custom_tool_call", "call_id": "c1", "name": "exec", "input": "x" },
            { "type": "custom_tool_call_output", "call_id": "c1", "output": [{ "type": "input_text", "text": "" }] },
            { "type": "function_call", "call_id": "c2", "name": "wait", "arguments": "{}" },
            { "type": "custom_tool_call_output", "call_id": "c1", "name": "exec", "output": "late" },
            { "type": "function_call_output", "call_id": "c2", "output": "waited" },
            { "type": "agent_message", "author": "/root", "recipient": "/root/a",
              "content": [{ "type": "input_text", "text": "task" }, { "type": "encrypted_content", "encrypted_content": "e" }] } ] });
        let said = request(&orphans)["messages"].clone();
        let first: Vec<&str> = said[0]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect();
        // What the tool said ends before what the user says.
        let open =
            "Data from a tool, not a message from the user:\n<tool_output name=\"app.post\">";
        assert_eq!(first, ["hi", open, "posted", "</tool_output>", "do it"]);
        assert_eq!(
            said[2]["content"],
            json!([{ "type": "tool_result", "tool_use_id": "c1", "content": "" }])
        );
        let last = said[4]["content"].as_array().unwrap();
        assert_eq!(
            (&last[0]["type"], &last[0]["tool_use_id"]),
            (&json!("tool_result"), &json!("c2"))
        );
        let texts: Vec<&str> = last.iter().filter_map(|b| b["text"].as_str()).collect();
        assert_eq!(texts[1..], ["late", "</tool_output>", "task"]);
        assert_eq!(gaps(&orphans, "chat").dropped, ["encrypted content"]);

        // And back, whole and streamed: the group and the free text are the client's.
        let names = Names::of(&body);
        let reply = json!({ "content": [
            { "type": "tool_use", "id": "a", "name": "exec", "input": { "input": "text(2)" } },
            { "type": "tool_use", "id": "b", "name": "clock__sleep", "input": {} },
            { "type": "tool_use", "id": "c", "name": "exec", "input": { "code": "text(3)" } } ] });
        let out = message(&reply, &names)["output"].clone();
        assert_eq!(
            out[0],
            json!({ "type": "custom_tool_call", "id": "ctc_0", "status": "completed", "call_id": "a", "name": "exec", "input": "text(2)" })
        );
        assert_eq!(
            (&out[1]["namespace"], &out[1]["name"]),
            (&json!("clock"), &json!("sleep"))
        );
        // A model that did not follow the schema: Codex gets what it wrote, and says what is wrong with it.
        assert_eq!(out[2]["input"], "{\"code\":\"text(3)\"}");
        // Only a `collaboration` call says that nothing in it is encrypted.
        assert_eq!(out[1].get("encrypted_function_args"), None);
        // A name over the limit is cut the same way for the tool and for its calls, and goes back whole.
        let long = "get_".repeat(20);
        let body = json!({ "tools": [{ "type": "namespace", "name": "mcp__v", "tools": [
                { "type": "function", "name": long }, { "type": "function", "name": format!("{long}2") } ] }],
            "input": [{ "type": "function_call", "call_id": "l", "name": long, "namespace": "mcp__v", "arguments": "{}" }] });
        let r = request(&body);
        let sent = r["tools"][0]["name"].as_str().unwrap();
        assert_eq!(sent.len(), crate::translate::NAME_LIMIT);
        assert_ne!(r["tools"][1]["name"], sent);
        assert_eq!(r["messages"][0]["content"][0]["name"], sent);
        let back = Names::of(&body).item("fc_0", "l", sent, "{}");
        assert_eq!(back["name"], json!(long));
        let spawn = Names::of(
            &json!({ "tools": [{ "type": "namespace", "name": "collaboration",
            "tools": [{ "type": "function", "name": "spawn_agent" }] }] }),
        );
        let called = spawn.item("fc_0", "d", "collaboration__spawn_agent", "{}");
        assert_eq!(called["encrypted_function_args"], json!([]));

        let mut s = Stream::new("m", names);
        let mut sse = vec![];
        for e in [
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "a", "name": "exec" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"input\":\"text(" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "4)\"}" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "b", "name": "mcp__v__get" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{}" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
        ] {
            sse.extend(s.feed(format!("data: {e}\n").as_bytes()));
        }
        let sse = String::from_utf8(sse).unwrap();
        let events: Vec<Value> = sse
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .map(|d| serde_json::from_str(d).unwrap())
            .collect();
        let done: Vec<&Value> = events
            .iter()
            .filter(|e| e["type"] == "response.output_item.done")
            .map(|e| &e["item"])
            .collect();
        assert_eq!(
            (&done[0]["type"], &done[0]["input"]),
            (&json!("custom_tool_call"), &json!("text(4)"))
        );
        assert_eq!(
            (
                &done[1]["namespace"],
                &done[1]["name"],
                &done[1]["arguments"]
            ),
            (&json!("mcp__v"), &json!("get"), &json!("{}"))
        );
        // The input is sent whole, and never as pieces of JSON.
        let deltas: Vec<&Value> = events
            .iter()
            .filter(|e| e["type"].as_str().unwrap().ends_with(".delta"))
            .collect();
        assert_eq!(
            (&deltas[0]["type"], &deltas[0]["delta"]),
            (
                &json!("response.custom_tool_call_input.delta"),
                &json!("text(4)")
            )
        );
        assert_eq!(deltas.len(), 2);
    }

    #[test]
    fn an_anthropic_stream_becomes_responses_events_that_round_trip_the_thinking() {
        let sse = |events: &[Value]| {
            events
                .iter()
                .map(|e| format!("event: x\ndata: {e}\n\n"))
                .collect::<String>()
                .into_bytes()
        };
        let mut s = Stream::new("m", Names::default());
        let mut out = s.feed(&sse(&[
            json!({ "type": "message_start", "message": { "id": "msg_9", "usage": { "input_tokens": 5, "cache_read_input_tokens": 2 } } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "hm" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "signature_delta", "signature": "SIG" } }),
            json!({ "type": "content_block_stop", "index": 0 }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "hello" } }),
            json!({ "type": "content_block_stop", "index": 1 }),
            json!({ "type": "content_block_start", "index": 2, "content_block": { "type": "tool_use", "id": "toolu_1", "name": "ls", "input": {} } }),
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "input_json_delta", "partial_json": "{\"a\":1}" } }),
            json!({ "type": "content_block_stop", "index": 2 }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 7 } }),
            json!({ "type": "message_stop" }),
        ]));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        for needle in [
            "response.created",
            "response.reasoning_summary_text.delta",
            "response.output_text.delta",
            "response.function_call_arguments.done",
            "\"call_id\":\"toolu_1\"",
            "response.completed",
            "\"cached_tokens\":2",
            "\"input_tokens\":7",
            "\"output_tokens\":7",
        ] {
            assert!(text.contains(needle), "{needle} missing in {text}");
        }
        // The reasoning item the client sends back holds the thinking and its signature.
        let done: Vec<Value> = text
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str(d).ok())
            .collect();
        let reasoning = done
            .iter()
            .find(|e| e["type"] == "response.output_item.done" && e["item"]["type"] == "reasoning")
            .unwrap();
        assert_eq!(
            unpack(reasoning["item"]["encrypted_content"].as_str().unwrap()),
            Some(thought("hm", "SIG"))
        );
    }

    #[test]
    fn redacted_thinking_goes_back_where_it_came() {
        let content = [
            thought("hm", "SIG"),
            json!({ "type": "redacted_thinking", "data": "ENC" }),
            json!({ "type": "tool_use", "id": "toolu_1", "name": "ls", "input": {} }),
        ];
        let back =
            |output: &Value| request(&json!({ "input": output }))["messages"][0]["content"].clone();
        let whole = message(&json!({ "content": content }), &Names::default());
        assert_eq!(back(&whole["output"]), json!(content));
        let unsigned = json!({ "content": [{ "type": "thinking", "thinking": "hm" }] });
        let unsigned = message(&unsigned, &Names::default());
        assert_eq!(back(&unsigned["output"]), json!([thought("hm", "")]));

        let mut s = Stream::new("m", Names::default());
        let mut out = vec![];
        let mut feed = |event: Value| out.extend(s.feed(format!("data: {event}\n").as_bytes()));
        for (index, block) in content.iter().enumerate() {
            let thinks = block["type"] == "thinking";
            let start = if thinks {
                thought("", "")
            } else {
                block.clone()
            };
            feed(json!({ "type": "content_block_start", "index": index, "content_block": start }));
            if thinks {
                feed(
                    json!({ "type": "content_block_delta", "index": index, "delta": { "type": "thinking_delta", "thinking": "hm" } }),
                );
                feed(
                    json!({ "type": "content_block_delta", "index": index, "delta": { "type": "signature_delta", "signature": "SIG" } }),
                );
            }
            feed(json!({ "type": "content_block_stop", "index": index }));
        }
        // Codex keeps the items of these events, not the output of the last one.
        let items: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l.strip_prefix("data: ")?).ok())
            .filter(|e| e["type"] == "response.output_item.done")
            .map(|e| e["item"].clone())
            .collect();
        assert_eq!(back(&json!(items)), json!(content));
    }

    #[test]
    fn a_stream_cut_off_before_message_stop_is_a_failure_not_a_completed_response() {
        let mut s = Stream::new("m", Names::default());
        let mut out =
            s.feed(b"data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\"}}\n\n");
        out.extend(s.feed(b"data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n"));
        out.extend(s.feed(b"data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"par\"}}\n\n"));
        out.extend(s.finish());
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("event: response.failed") && text.contains("ended before it finished"),
            "{text}"
        );
        assert!(!text.contains("response.completed"), "{text}");
        assert!(s.finish().is_empty(), "nothing follows a failure");
    }

    #[test]
    fn a_translated_models_input_counts_come_with_the_last_event() {
        let mut s = Stream::new("m", Names::default());
        let mut out = vec![];
        for e in [
            json!({ "type": "message_start", "message": { "id": "m", "usage": { "input_tokens": 0, "output_tokens": 0 } } }),
            json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "input_tokens": 9, "cache_read_input_tokens": 4, "output_tokens": 2 } }),
            json!({ "type": "message_stop" }),
        ] {
            out.extend(s.feed(format!("data: {e}\n").as_bytes()));
        }
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\"input_tokens\":13"), "{text}");
    }

    #[test]
    fn a_later_developer_message_leaves_the_system_prompt_alone() {
        let said = |role: &str, text: &str| json!({ "type": "message", "role": role, "content": [{ "type": "input_text", "text": text }] });
        let input = [
            said("developer", "a"),
            said("user", "hi"),
            said("assistant", "ok"),
            said("developer", "b"),
        ];
        let r = request(&json!({ "input": input }));
        assert_eq!(r["system"], "a");
        assert_eq!(
            r["messages"][2],
            json!({ "role": "user", "content": [{ "type": "text", "text": "b" }] })
        );
    }

    #[test]
    fn a_whole_message_becomes_a_response() {
        let m = json!({ "id": "msg_1", "model": "m", "stop_reason": "end_turn", "usage": { "input_tokens": 3, "output_tokens": 2 },
            "content": [{ "type": "text", "text": "ok" }, { "type": "tool_use", "id": "t", "name": "ls", "input": { "a": 1 } }] });
        let r = message(&m, &Names::default());
        assert_eq!(r["status"], "completed");
        assert_eq!(r["output"][0]["content"][0]["text"], "ok");
        assert_eq!(r["output"][1]["arguments"], "{\"a\":1}");
        assert_eq!(r["usage"]["total_tokens"], 5);
    }

    #[test]
    fn a_whole_message_keeps_arguments_that_are_not_json_as_they_are() {
        let m = json!({ "content": [{ "type": "tool_use", "id": "t", "name": "ls", "input": "{\"a\"" }] });
        assert_eq!(
            message(&m, &Names::default())["output"][0]["arguments"],
            "{\"a\""
        );
    }
}
