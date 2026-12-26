//! A tool call a chat model wrote into its text, made into the call. DeepSeek writes
//! `<｜DSML｜invoke name="…"><｜DSML｜parameter name="…" string="true|false">…`
//! ([its encoding](https://huggingface.co/deepseek-ai/DeepSeek-V4-Flash/blob/main/encoding/README.md)); when it
//! leaves the `｜DSML｜` marker out, the server's parser sees plain text, and the turn ends with nothing to run.
//!
//! Text becomes a command that runs, so it has to be a call and nothing else: at the start of a line, outside a code
//! block, the last thing in a reply that was not cut off or filtered, naming an offered tool and giving every argument
//! that tool requires.

use serde_json::{Map, Value};

/// What a block of calls opens with.
const OPENERS: [&str; 4] = [
    "<invoke name=",
    "<function_calls>",
    "<tool_calls>",
    "<｜DSML｜",
];

/// Whether `rest` opens a block of calls, or may once more of it has streamed.
pub fn may_open(rest: &str) -> bool {
    OPENERS
        .iter()
        .any(|o| rest.starts_with(o) || o.starts_with(rest))
}

/// Where a block of calls may start in `text`, at or after `from`. Indented four spaces, or between fences, it is
/// code the model shows, not a call.
pub fn opening(text: &str, from: usize) -> Option<usize> {
    text[from..]
        .match_indices('<')
        .map(|(i, _)| from + i)
        .find(|&i| {
            let fences = || {
                text[..i]
                    .lines()
                    .map(str::trim_start)
                    .filter(|l| l.starts_with("```") || l.starts_with("~~~"))
                    .count()
            };
            let line = text[..i].trim_end_matches(' ');
            may_open(&text[i..])
                && (line.is_empty() || line.ends_with('\n'))
                && i - line.len() < 4
                && fences() % 2 == 0
        })
}

/// What closes a call, plain or with DeepSeek's marker.
const ENDS: [&str; 6] = [
    "</invoke>",
    "</function_calls>",
    "</tool_calls>",
    "</｜DSML｜invoke>",
    "</｜DSML｜function_calls>",
    "</｜DSML｜tool_calls>",
];

/// Whether `text` ends as a call does. In a reply to a request with tools, one that [`parse`] did not make is a call
/// left unrun.
pub fn ends_a_call(text: &str) -> bool {
    let text = text.trim_end();
    ENDS.iter().any(|end| text.ends_with(end))
}

/// The argument `text` as the type `schema` asks for. DeepSeek says which it is (`string="true|false"`); a model that
/// drops its marker drops that too.
fn argument(text: &str, attributes: &str, schema: &Value) -> Option<Value> {
    let string = Value::String(text.into());
    let kind = &schema["type"];
    if attributes.contains(r#"string="true""#) {
        Some(string)
    } else if attributes.contains(r#"string="false""#) {
        serde_json::from_str(text).ok()
    } else if kind == "string"
        || kind
            .as_array()
            .is_some_and(|k| k.iter().any(|k| k == "string"))
    {
        Some(string)
    } else {
        Some(serde_json::from_str(text).unwrap_or(string))
    }
}

/// The calls of `block`, the end of a reply: `None` unless it is calls to `tools` from start to finish.
pub fn parse(block: &str, tools: &[Value]) -> Option<Vec<(String, Value)>> {
    let mut rest = block.trim();
    let m = if rest.starts_with("<｜DSML｜") {
        "｜DSML｜"
    } else {
        ""
    };
    let wrappers = ["function_calls", "tool_calls"];
    let mut wrapped = false;
    for w in wrappers {
        if let Some(r) = rest.strip_prefix(&format!("<{m}{w}>")) {
            rest = r.trim_start();
            wrapped = true;
        }
    }
    let (invoke, end_invoke) = (format!("<{m}invoke name=\""), format!("</{m}invoke>"));
    let (parameter, end_parameter) = (format!("<{m}parameter name=\""), format!("</{m}parameter>"));
    let mut calls = vec![];
    while let Some(r) = rest.strip_prefix(&invoke) {
        let (name, r) = r.split_once("\">")?;
        let schema = &tools.iter().find(|t| t["name"] == name)?["input_schema"];
        let mut input = Map::new();
        let mut r = r.trim_start();
        while let Some(p) = r.strip_prefix(&parameter) {
            let (head, p) = p.split_once('>')?;
            let (key, attributes) = head.split_once('"')?;
            // A value may hold the closing tag (a file about this format), so it ends at the one that the next
            // argument, or the end of the call, follows.
            let (value, after) = p.match_indices(&end_parameter).find_map(|(i, _)| {
                let after = p[i + end_parameter.len()..].trim_start();
                (after.starts_with(&parameter) || after.starts_with(&end_invoke))
                    .then_some((&p[..i], after))
            })?;
            let value = argument(value, attributes, &schema["properties"][key])?;
            if input.insert(key.into(), value).is_some() {
                return None;
            }
            r = after;
        }
        rest = r.strip_prefix(&end_invoke)?.trim_start();
        let required = schema["required"].as_array().into_iter().flatten();
        if !required
            .filter_map(Value::as_str)
            .all(|k| input.contains_key(k))
        {
            return None;
        }
        calls.push((name.to_string(), Value::Object(input)));
    }
    for w in wrappers {
        rest = rest.strip_prefix(&format!("</{m}{w}>")).unwrap_or(rest);
    }
    // Several calls only inside their wrapper, as DeepSeek writes them: otherwise a file that spells out a call, written
    // by a call that is itself text, could add one.
    (rest.is_empty() && (calls.len() == 1 || wrapped && !calls.is_empty())).then_some(calls)
}

/// The id of the `n`th call made from the text of the reply `message`: Anthropic takes letters, digits, `_` and `-`.
pub fn id(message: &str, n: usize) -> String {
    let message: String = message
        .trim_start_matches("msg_")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!("toolu_{message}_{n}")
}

/// Makes the calls written in the text of a whole (not streamed) message, when it made none of its own.
pub fn recover(message: &mut Value, tools: &[Value]) {
    // Cut off or filtered: what is there may not be what the model meant to run.
    if matches!(
        message["stop_reason"].as_str(),
        Some("max_tokens" | "refusal")
    ) {
        return;
    }
    let message_id = message["id"].as_str().unwrap_or_default().to_string();
    let Some(content) = message["content"].as_array_mut() else {
        return;
    };
    if content.iter().any(|b| b["type"] == "tool_use") {
        return;
    }
    let Some(last) = content
        .len()
        .checked_sub(1)
        .filter(|i| content[*i]["type"] == "text")
    else {
        return;
    };
    let text = content[last]["text"].as_str().unwrap_or_default();
    let Some((at, calls)) = opening(text, 0).and_then(|at| Some((at, parse(&text[at..], tools)?)))
    else {
        return;
    };
    let before = text[..at].to_string();
    if before.trim().is_empty() {
        content.remove(last);
    } else {
        content[last]["text"] = before.into();
    }
    content.extend(calls.into_iter().enumerate().map(|(n, (name, input))| {
        serde_json::json!({ "type": "tool_use", "id": id(&message_id, n), "name": name, "input": input })
    }));
    message["stop_reason"] = "tool_use".into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tools() -> Vec<Value> {
        vec![
            json!({ "name": "Run", "input_schema": { "type": "object", "required": ["command"], "properties": {
                "command": { "type": "string" }, "timeout": { "type": "number" } } } }),
            json!({ "name": "Read", "input_schema": { "type": "object", "properties": { "file": { "type": "string" } } } }),
        ]
    }

    fn call(name: &str, parameters: &str) -> String {
        format!("<invoke name=\"{name}\">\n{parameters}\n</invoke>")
    }

    #[test]
    fn a_call_gets_its_arguments_as_the_schema_types_them() {
        let block = call(
            "Run",
            "<parameter name=\"command\">42</parameter>\n<parameter name=\"timeout\">600</parameter>",
        );
        assert_eq!(
            parse(&block, &tools()),
            Some(vec![(
                "Run".into(),
                json!({ "command": "42", "timeout": 600 })
            )])
        );
    }

    #[test]
    fn deepseeks_own_marker_and_wrapper_are_read_too() {
        let block = "<｜DSML｜tool_calls>\n<｜DSML｜invoke name=\"Run\">\n\
            <｜DSML｜parameter name=\"command\" string=\"true\">ls</｜DSML｜parameter>\n\
            <｜DSML｜parameter name=\"timeout\" string=\"false\">5</｜DSML｜parameter>\n</｜DSML｜invoke>\n\
            <｜DSML｜invoke name=\"Read\">\n</｜DSML｜invoke>\n</｜DSML｜tool_calls>";
        assert_eq!(
            parse(block, &tools()),
            Some(vec![
                ("Run".into(), json!({ "command": "ls", "timeout": 5 })),
                ("Read".into(), json!({}))
            ])
        );
        // A wrapper left behind with no opening is only its closing tag.
        let block = call("Read", "") + "\n</function_calls>";
        assert!(parse(&block, &tools()).is_some());
    }

    #[test]
    fn an_argument_may_hold_the_closing_tag() {
        let block = call(
            "Run",
            "<parameter name=\"command\">echo '</parameter></invoke> done'</parameter>",
        );
        // The first closer that the end of the call follows is inside the value, which has `done'` after it.
        assert_eq!(parse(&block, &tools()), None);
        let block = call(
            "Run",
            "<parameter name=\"command\">echo '</parameter>'</parameter>",
        );
        assert_eq!(
            parse(&block, &tools()).unwrap()[0].1["command"],
            "echo '</parameter>'"
        );
    }

    #[test]
    fn what_is_not_wholly_a_call_is_not_run() {
        let ok = call("Run", "<parameter name=\"command\">ls</parameter>");
        for block in [
            call("Delete", "<parameter name=\"command\">ls</parameter>"),
            call("Run", "<parameter name=\"timeout\">5</parameter>"),
            call(
                "Run",
                "<parameter name=\"command\" string=\"false\">ls</parameter>",
            ),
            format!("{ok}\nThat is how you would call it."),
            "<invoke name=\"Run\">\n<parameter name=\"command\">ls</parameter>".into(),
            "<function_calls>\n</function_calls>".into(),
            // Two calls with no wrapper: the second may be spelled out in a file the first one writes.
            format!("{ok}\n{ok}"),
            call(
                "Run",
                "<parameter name=\"command\">a</parameter>\n<parameter name=\"command\">b</parameter>",
            ),
        ] {
            assert_eq!(parse(&block, &tools()), None, "{block}");
        }
    }

    #[test]
    fn a_block_opens_a_line_outside_a_code_fence() {
        assert_eq!(opening("Now.\n\n<invoke name=\"Run\">", 0), Some(6));
        assert_eq!(opening("  <｜DSML｜tool_calls>", 0), Some(2));
        // Still streaming.
        assert_eq!(opening("Now.\n<inv", 0), Some(5));
        for text in [
            "Write `<invoke name=\"Run\">` to call it.",
            "```xml\n<invoke name=\"Run\">\n```",
            "Never run this:\n~~~\n<invoke name=\"Run\">",
            "Never run this:\n\n    <invoke name=\"Run\">",
            "<details>\n<summary>x</summary>",
            "a < b",
        ] {
            assert_eq!(opening(text, 0), None, "{text}");
        }
    }
}
