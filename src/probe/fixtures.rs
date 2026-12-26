//! What the checks send: small requests, tool definitions shaped like Claude Code's, a picture, long text.

use serde_json::{Value, json};

/// A 128 by 128 red square.
pub const RED_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAIAAAACACAIAAABMXPacAAAAxUlEQVR42u3RMQ0AAAjAsPk3DTLgaDIFa1M6zAIAAAQAgAAAEAAAAgBAAAAIAAABACAAAAQAgAAAEAAAAgBAAAAIAAABACAAAAQAgAAAEAAAAgBAAAAIAAABACAAAAQAgAAAEAAAAgBAAAAIAAABAADAAgAABACAAAAQAAACAEAAAAgAAAEAIAAABACAAAAQAAACAEAAAAgAAAEAIAAABACAAAAQAAACAEAAAAgAAAEAIAAABACAAAAQAAACAEAAAAjAC4AFIGjDskDg2XsAAAAASUVORK5CYII=";

/// An Anthropic request with an optional system prompt and one user message.
pub fn ask(max_tokens: u64, system: Option<&str>, user: &str) -> Value {
    let mut r =
        json!({ "max_tokens": max_tokens, "messages": [{ "role": "user", "content": user }] });
    if let Some(s) = system {
        r["system"] = json!(s);
    }
    r
}

pub fn tool(name: &str, description: &str, schema: Value) -> Value {
    json!({ "name": name, "description": description, "input_schema": schema })
}

pub fn weather() -> Value {
    tool(
        "get_weather",
        "Get the current weather in a city.",
        json!({ "type": "object", "properties": { "city": { "type": "string", "description": "The city name" } }, "required": ["city"] }),
    )
}

pub fn clock() -> Value {
    tool(
        "get_time",
        "Get the current time. Takes no arguments.",
        json!({ "type": "object", "properties": {} }),
    )
}

/// The tool definitions of an agentic coding harness, with the schema features that servers choke on: `$schema`,
/// `additionalProperties`, enums, nested arrays of objects, nullable `anyOf`, bounds, formats, defaults, and
/// property names that start with a dash.
pub fn claude_tools() -> Vec<Value> {
    let s = |props: Value, required: &[&str]| {
        json!({ "$schema": "http://json-schema.org/draft-07/schema#", "type": "object", "properties": props,
            "required": required, "additionalProperties": false })
    };
    vec![
        tool(
            "Bash",
            "Run a shell command and return its output.",
            s(
                json!({ "command": { "type": "string", "description": "The command to run" },
                    "timeout": { "type": "number", "description": "Milliseconds", "minimum": 0, "maximum": 600000 },
                    "description": { "type": "string" },
                    "run_in_background": { "type": "boolean", "default": false } }),
                &["command"],
            ),
        ),
        tool(
            "Read",
            "Read a file from the disk.",
            s(
                json!({ "file_path": { "type": "string", "description": "Absolute path of the file" },
                    "offset": { "type": "integer", "minimum": 0, "exclusiveMinimum": -1 },
                    "limit": { "type": "integer", "exclusiveMinimum": 0 } }),
                &["file_path"],
            ),
        ),
        tool(
            "Write",
            "Write a file to the disk.",
            s(
                json!({ "file_path": { "type": "string" }, "content": { "type": "string" } }),
                &["file_path", "content"],
            ),
        ),
        tool(
            "Edit",
            "Replace a string in a file.",
            s(
                json!({ "file_path": { "type": "string" }, "old_string": { "type": "string" },
                    "new_string": { "type": "string" }, "replace_all": { "type": "boolean", "default": false } }),
                &["file_path", "old_string", "new_string"],
            ),
        ),
        tool(
            "Glob",
            "Find files by pattern.",
            s(
                json!({ "pattern": { "type": "string" }, "path": { "type": "string" } }),
                &["pattern"],
            ),
        ),
        tool(
            "Grep",
            "Search file contents with a regular expression.",
            s(
                json!({ "pattern": { "type": "string" }, "path": { "type": "string" }, "glob": { "type": "string" },
                    "output_mode": { "type": "string", "enum": ["content", "files_with_matches", "count"] },
                    "-B": { "type": "number" }, "-A": { "type": "number" }, "-C": { "type": "number" },
                    "-n": { "type": "boolean" }, "-i": { "type": "boolean" }, "type": { "type": "string" },
                    "head_limit": { "type": "number" }, "multiline": { "type": "boolean" } }),
                &["pattern"],
            ),
        ),
        tool(
            "WebFetch",
            "Fetch a web page.",
            s(
                json!({ "url": { "type": "string", "format": "uri" }, "prompt": { "type": "string" } }),
                &["url", "prompt"],
            ),
        ),
        tool(
            "TodoWrite",
            "Update the task list.",
            s(
                json!({ "todos": { "type": "array", "items": { "type": "object", "properties": {
                    "content": { "type": "string", "minLength": 1 },
                    "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                    "activeForm": { "type": "string", "minLength": 1 } },
                    "required": ["content", "status", "activeForm"], "additionalProperties": false } } }),
                &["todos"],
            ),
        ),
        tool(
            "Task",
            "Start a sub-agent.",
            s(
                json!({ "description": { "type": "string" }, "prompt": { "type": "string" },
                    "subagent_type": { "type": "string" },
                    "model": { "anyOf": [{ "type": "string", "enum": ["sonnet", "opus", "haiku"] }, { "type": "null" }] } }),
                &["description", "prompt", "subagent_type"],
            ),
        ),
        tool(
            "AskUserQuestion",
            "Ask the user a multiple choice question.",
            s(
                json!({ "questions": { "type": "array", "minItems": 1, "maxItems": 4, "items": { "type": "object",
                    "properties": { "question": { "type": "string" }, "header": { "type": "string", "maxLength": 12 },
                        "multiSelect": { "type": "boolean" },
                        "options": { "type": "array", "minItems": 2, "maxItems": 4, "items": { "type": "object",
                            "properties": { "label": { "type": "string" }, "description": { "type": "string" } },
                            "required": ["label", "description"], "additionalProperties": false } } },
                    "required": ["question", "header", "options", "multiSelect"], "additionalProperties": false } } }),
                &["questions"],
            ),
        ),
        tool(
            "NotebookEdit",
            "Edit a notebook cell.",
            s(
                json!({ "notebook_path": { "type": "string" }, "cell_id": { "type": "string" },
                    "new_source": { "type": "string" },
                    "cell_type": { "type": "string", "enum": ["code", "markdown"] },
                    "edit_mode": { "type": "string", "enum": ["replace", "insert", "delete"] } }),
                &["notebook_path", "new_source"],
            ),
        ),
    ]
}

/// `n` tools with simple schemas, named `tool_0` to `tool_{n-1}`.
pub fn many_tools(n: usize) -> Vec<Value> {
    (0..n)
        .map(|i| {
            tool(
                &format!("tool_{i}"),
                &format!("Does job number {i}."),
                json!({ "type": "object", "properties": { "input": { "type": "string" } }, "required": ["input"] }),
            )
        })
        .collect()
}

/// `lines` lines of text that says nothing, with a code word on its first line and another on its last.
pub fn long_text(lines: u64, first: &str, last: &str) -> String {
    let mut out = format!("The code word of this message is {first}.\n");
    for i in 0..lines {
        out.push_str(&format!(
            "Note {i}: the harbor light blinks green every {} seconds.\n",
            7 + i % 9
        ));
    }
    out.push_str(&format!("The last code word of this message is {last}.\n"));
    out
}

/// Tokens a model's template or tokenizer may leave in its text when its stop token is wrong.
pub const SPECIAL_TOKENS: &[&str] = &[
    "<|im_end|>",
    "<|im_start|>",
    "<|endoftext|>",
    "<|end_of_text|>",
    "<|eot_id|>",
    "<|start_header_id|>",
    "<|end|>",
    "<|return|>",
    "<|assistant|>",
    "<end_of_turn>",
    "<start_of_turn>",
    "[/INST]",
    "[INST]",
    "</s>",
    "<s>",
    "<｜end▁of▁sentence｜>",
    "<｜Assistant｜>",
    "<|eom_id|>",
];

/// How a model writes a tool call into its text when the server does not turn it into a call.
pub const LEAKED_CALLS: &[(&str, &str)] = &[
    ("<tool_call>", "Qwen and Hermes style `<tool_call>` tags"),
    (
        "<function=",
        "Llama and Qwen-Coder style `<function=...>` tags",
    ),
    ("[TOOL_CALLS]", "Mistral style `[TOOL_CALLS]`"),
    ("<|python_tag|>", "Llama 3.1 style `<|python_tag|>`"),
    ("<|tool_call", "`<|tool_call...|>` markers"),
    ("<｜tool▁call", "DeepSeek style tool call markers"),
    ("<minimax:tool_call>", "MiniMax style tool call tags"),
    ("<invoke name=", "`<invoke>` tags"),
    ("<｜DSML｜", "DeepSeek DSML tags"),
    ("functools[", "Phi style `functools[...]`"),
    // What is left of a GLM call whose head the server ate.
    ("<arg_key>", "GLM style `<arg_key>` and `<arg_value>` tags"),
    ("</arg_key>", "GLM style `<arg_key>` and `<arg_value>` tags"),
    (
        "<arg_value>",
        "GLM style `<arg_key>` and `<arg_value>` tags",
    ),
    (
        "</arg_value>",
        "GLM style `<arg_key>` and `<arg_value>` tags",
    ),
];
