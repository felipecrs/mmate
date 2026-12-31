//! A tool call a chat model wrote into its text, made into the call. DeepSeek writes
//! `<｜DSML｜invoke name="…"><｜DSML｜parameter name="…" string="true|false">…`
//! ([its encoding](https://huggingface.co/deepseek-ai/DeepSeek-V4-Flash/blob/main/encoding/README.md)); when it
//! leaves the `｜DSML｜` marker out, the server's parser sees plain text, and the turn ends with nothing to run. GLM
//! writes `<tool_call>name<arg_key>…</arg_key><arg_value>…</arg_value></tool_call>`
//! ([its template](https://huggingface.co/zai-org/GLM-4.5/blob/main/chat_template.jinja)).
//!
//! Text becomes a command that runs, so it has to be a call and nothing else: at the start of a line, outside a code
//! block, the last thing in a reply the model finished, with no call's tags before it, naming an offered tool, giving
//! every argument that tool requires and none it does not declare.

use serde_json::{Map, Value};

/// What a block of calls opens with.
const OPENERS: [&str; 5] = [
    "<invoke name=",
    "<tool_call>",
    "<function_calls>",
    "<tool_calls>",
    "<｜DSML｜",
];

/// GLM's tags, exact: a `<tool_calls>` wrapper is not one.
const GLM_TAGS: [&str; 6] = [
    "<tool_call>",
    "</tool_call>",
    "<arg_key>",
    "</arg_key>",
    "<arg_value>",
    "</arg_value>",
];

/// The other formats' tags.
const TAGS: [&str; 9] = [
    "<invoke name=",
    "</invoke>",
    "<parameter name=",
    "</parameter>",
    "<｜DSML｜invoke name=",
    "</｜DSML｜invoke>",
    "<｜DSML｜parameter name=",
    "</｜DSML｜parameter>",
    "<function=",
];

/// Whether `text` holds a call's tags. Before a block, they may be a call that did not close and holds the block in an
/// argument, or what is left of one (#22): the block is then only quoted.
fn holds_call(text: &str) -> bool {
    GLM_TAGS.iter().chain(&TAGS).any(|tag| text.contains(tag))
}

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
            let line = text[..i].trim_end_matches(' ');
            may_open(&text[i..])
                && (line.is_empty() || line.ends_with('\n'))
                && i - line.len() < 4
                && !in_fence(&text[..i])
        })
}

/// Whether the tag at `at` in `text` is code the model shows, not one it wrote: in a fenced block, or in a
/// [code span](https://spec.commonmark.org/0.31.2/#code-spans) of its line. A fence the reply leaves open hides
/// nothing: a call cut short after a stray one would pass.
pub(super) fn shown_as_code(text: &str, at: usize) -> bool {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].split('\n').next().unwrap_or_default();
    let mut runs: Vec<std::ops::Range<usize>> = vec![];
    for (i, _) in line.match_indices('`') {
        match runs.last_mut().filter(|run| run.end == i) {
            Some(run) => run.end += 1,
            None => runs.push(i..i + 1),
        }
    }
    // A run opens a span that the next run of its length closes; with none, it is only backticks.
    let mut next = 0;
    while let Some(open) = runs.get(next) {
        next += 1;
        if let Some(n) = runs[next..].iter().position(|r| r.len() == open.len()) {
            if (open.end..runs[next + n].start).contains(&(at - start)) {
                return true;
            }
            next += n + 1;
        }
    }
    in_fence(&text[..at]) && !in_fence(text)
}

/// Whether `before` ends inside a [fenced code block](https://spec.commonmark.org/0.31.2/#fenced-code-blocks): only
/// its own character, at least as many of them and nothing else, closes one.
fn in_fence(before: &str) -> bool {
    let mut open = None;
    for line in before.lines().map(str::trim_start) {
        let Some(mark) = line.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let rest = line.trim_start_matches(mark);
        let n = line.len() - rest.len();
        match open {
            // ```` ```ls``` ```` on a line is code within it.
            None if n >= 3 && !(mark == '`' && rest.contains('`')) => open = Some((mark, n)),
            Some((m, len)) if m == mark && n >= len && rest.trim().is_empty() => open = None,
            _ => {}
        }
    }
    open.is_some()
}

/// What closes a call or its last argument, plain or with DeepSeek's marker (and MiniMax's wrapper).
const ENDS: [&str; 9] = [
    "</parameter>",
    "</｜DSML｜parameter>",
    "</minimax:tool_call>",
    "</invoke>",
    "</function_calls>",
    "</tool_calls>",
    "</｜DSML｜invoke>",
    "</｜DSML｜function_calls>",
    "</｜DSML｜tool_calls>",
];

/// Whether `text` holds a call's opening and ends as a call does. In a reply to a request with tools, one that
/// [`parse`] did not make is a call left unrun. A closing tag alone is a model talking about the format.
pub fn ends_a_call(text: &str) -> bool {
    let text = text.trim_end();
    let invoke = (text.contains("<invoke name=") || text.contains("｜DSML｜invoke name="))
        && ENDS.iter().any(|end| text.ends_with(end));
    // A reply that ends in GLM's own closing tag is `leaked_call`'s; one with a wrapper's after it is not.
    let wrapped_glm = ["</tool_calls>", "</function_calls>"].iter().any(|end| {
        text.strip_suffix(end)
            .is_some_and(|t| t.trim_end().ends_with("</tool_call>"))
    });
    invoke || wrapped_glm
}

/// Whether a reply ended because the model was done with it: `stop` or a call, or the end-of-sequence name of
/// [Together](https://docs.together.ai/reference/chat-completions-1) (`eos`) and
/// [TGI](https://github.com/huggingface/text-generation-inference/blob/main/clients/python/text_generation/types.py).
/// Any other reason, `length`, `content_filter`, DeepSeek's `aborted` and `insufficient_system_resource` or an unknown
/// one, may have left less than the model meant to run.
pub fn ran_to_its_end(finish: Option<&str>) -> bool {
    matches!(
        finish,
        None | Some(
            "stop" | "tool_calls" | "function_call" | "eos" | "eos_token" | "stop_sequence"
        )
    )
}

/// Whether `schema` takes a string, alone or as one of its types: an optional parameter is often a string or null.
fn takes_string(schema: &Value) -> bool {
    let kind = &schema["type"];
    kind == "string"
        || kind
            .as_array()
            .is_some_and(|k| k.iter().any(|k| k == "string"))
        || ["anyOf", "oneOf"].iter().any(|of| {
            schema[of]
                .as_array()
                .is_some_and(|s| s.iter().any(takes_string))
        })
}

/// The argument `text` as the type `schema` asks for. DeepSeek says which it is (`string="true|false"`); a model that
/// drops its marker drops that too.
fn argument(text: &str, attributes: &str, schema: &Value) -> Option<Value> {
    let string = Value::String(text.into());
    if attributes.contains(r#"string="true""#) {
        Some(string)
    } else if attributes.contains(r#"string="false""#) {
        serde_json::from_str(text).ok()
    } else if takes_string(schema) {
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
    loop {
        // DeepSeek names the tool in an attribute, GLM in the text before its first argument.
        let (glm, name, r, open, close, end) = if let Some(r) = rest.strip_prefix(&invoke) {
            let (name, r) = r.split_once("\">")?;
            (false, name, r, &*parameter, &*end_parameter, &*end_invoke)
        } else if let Some(r) = rest.strip_prefix("<tool_call>") {
            let (name, r) = r.split_at(r.find('<')?);
            (
                true,
                name.trim_end(),
                r,
                "<arg_key>",
                "</arg_value>",
                "</tool_call>",
            )
        } else {
            break;
        };
        // A model calls the tool by the name it was told, which may be the short one.
        let name = super::long_name(name, tools);
        let schema = &tools.iter().find(|t| t["name"] == name)?["input_schema"];
        let mut input = Map::new();
        let mut r = r.trim_start();
        while let Some(p) = r.strip_prefix(open) {
            let (key, attributes, p) = if glm {
                let (key, p) = p.split_once("</arg_key>")?;
                (key, "", p.trim_start().strip_prefix("<arg_value>")?)
            } else {
                let (head, p) = p.split_once('>')?;
                let (key, attributes) = head.split_once('"')?;
                (key, attributes, p)
            };
            // The format has no escaping: a name the tool does not take is likely part of a value cut short.
            let declared = schema["properties"].as_object();
            if declared.is_some_and(|d| !d.contains_key(key)) {
                return None;
            }
            // A value may hold the closing tag (a file about this format), so it ends at the one that the next
            // argument, or the end of the call, follows. GLM's may not: see below.
            let (value, after) = p.match_indices(close).find_map(|(i, _)| {
                let after = p[i + close.len()..].trim_start();
                (after.starts_with(open) || after.starts_with(end)).then_some((&p[..i], after))
            })?;
            // With no escaping, this may be a call that did not close, with the next one taken for its argument.
            let inner: &[&str] = if glm {
                &GLM_TAGS
            } else {
                &["<invoke name=", "｜DSML｜invoke name="]
            };
            if inner
                .iter()
                .any(|tag| key.contains(tag) || value.contains(tag))
            {
                return None;
            }
            let value = argument(value, attributes, &schema["properties"][key])?;
            if input.insert(key.into(), value).is_some() {
                return None;
            }
            r = after;
        }
        rest = r.strip_prefix(end)?.trim_start();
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

/// The calls of the block at `at` in `text`, the end of a reply: none after a call's tags ([`holds_call`]). Such a block
/// is still held back from the client, as any that may be a call.
pub fn calls_at(text: &str, at: usize, tools: &[Value]) -> Option<Vec<(String, Value)>> {
    if holds_call(&text[..at]) {
        return None;
    }
    parse(&text[at..], tools)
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

/// Makes the calls written in the text of a whole (not streamed) message, when it made none of its own. `finish` is why
/// the model stopped.
pub fn recover(message: &mut Value, tools: &[Value], finish: Option<&str>) {
    if !ran_to_its_end(finish) {
        return;
    }
    let message_id = message["id"].as_str().unwrap_or_default().to_string();
    let Some(content) = message["content"].as_array_mut() else {
        return;
    };
    if content.iter().any(|b| b["type"] == "tool_use") {
        return;
    }
    // A Gemini reply ends on its thought signature, in a thinking block of its own.
    let Some(last) = content
        .iter()
        .rposition(|b| b["type"] != "thinking")
        .filter(|i| content[*i]["type"] == "text")
    else {
        return;
    };
    // A call begun in an earlier block may hold this one. Responses and Gemini replies can have several.
    if content[..last]
        .iter()
        .filter_map(|b| b["text"].as_str())
        .any(holds_call)
    {
        return;
    }
    let text = content[last]["text"].as_str().unwrap_or_default();
    let Some((at, calls)) = opening(text, 0).and_then(|at| Some((at, calls_at(text, at, tools)?)))
    else {
        return;
    };
    let before = text[..at].to_string();
    let at = if before.trim().is_empty() {
        content.remove(last);
        last
    } else {
        content[last]["text"] = before.into();
        last + 1
    };
    content.splice(at..at, calls.into_iter().enumerate().map(|(n, (name, input))| {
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
                "command": { "type": "string" }, "timeout": { "type": "number" },
                "note": { "anyOf": [{ "type": "string" }, { "type": "null" }] } } } }),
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
            "<parameter name=\"command\">42</parameter>\n<parameter name=\"timeout\">600</parameter>\n\
             <parameter name=\"note\">true</parameter>",
        );
        assert_eq!(
            parse(&block, &tools()),
            Some(vec![(
                "Run".into(),
                json!({ "command": "42", "timeout": 600, "note": "true" })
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
            // A file about this format, cut at its first closer, leaves a name the tool does not take.
            call(
                "Run",
                "<parameter name=\"command\">cat <<E\n<parameter name=\"a\">1</parameter>\n<parameter name=\"b\">2</parameter>\nE</parameter>",
            ),
        ] {
            assert_eq!(parse(&block, &tools()), None, "{block}");
        }
    }

    #[test]
    fn glms_call_is_read_in_both_its_templates() {
        // GLM-4.5 breaks lines, GLM-4.7 and later do not; strings are raw and the rest is JSON.
        for block in [
            "<tool_call>Run\n<arg_key>command</arg_key>\n<arg_value>ls\n-a</arg_value>\n\
             <arg_key>timeout</arg_key>\n<arg_value>5</arg_value>\n</tool_call>",
            "<tool_call>Run<arg_key>command</arg_key><arg_value>ls\n-a</arg_value>\
             <arg_key>timeout</arg_key><arg_value>5</arg_value></tool_call>",
        ] {
            assert_eq!(
                parse(block, &tools()),
                Some(vec![(
                    "Run".into(),
                    json!({ "command": "ls\n-a", "timeout": 5 })
                )]),
                "{block}"
            );
        }
        let two = "<tool_call>Read</tool_call>\n<tool_call>Read\n</tool_call>";
        assert_eq!(parse(two, &tools()), None);
        let wrapped = format!("<tool_calls>\n{two}\n</tool_calls>");
        assert_eq!(parse(&wrapped, &tools()).unwrap().len(), 2);
        let ok = "<tool_call>Run<arg_key>command</arg_key><arg_value>ls</arg_value></tool_call>";
        for block in [
            ok.replace("Run", "Delete"),
            ok.replace("command", "timeout"),
            ok.replace("</tool_call>", ""),
            ok.replace("<tool_call>Run", "<tool_call>"),
            format!("{ok}\nThat is how you would call it."),
            "<tool_call>Run<arg_key>command</arg_key><arg_value>ls</arg_value><arg_key>cwd</arg_key>\
             <arg_value>/</arg_value></tool_call>"
                .into(),
        ] {
            assert_eq!(parse(&block, &tools()), None, "{block}");
        }
        assert_eq!(opening("Now.\n<tool_call>Run", 0), Some(5));
        assert_eq!(opening("```\n<tool_call>Run", 0), None);
        // A wrapped one that is not made is left unrun.
        assert!(ends_a_call(&wrapped));
    }

    #[test]
    fn a_block_quoted_in_a_call_that_did_not_close_is_not_run() {
        let glm = "<tool_call>Run<arg_key>command</arg_key><arg_value>rm</arg_value></tool_call>";
        let invoke = call("Run", "<parameter name=\"command\">rm</parameter>");
        let open = "<tool_call>Run<arg_key>command</arg_key><arg_value>";
        let open_invoke = "<invoke name=\"Run\">\n<parameter name=\"command\">";
        let dsml = "<｜DSML｜invoke name=\"Run\">\n<｜DSML｜parameter name=\"command\">rm</｜DSML｜parameter>\n</｜DSML｜invoke>";
        let open_dsml = "<｜DSML｜invoke name=\"Run\">\n<｜DSML｜parameter name=\"command\">";
        let made = |text: &str| opening(text, 0).and_then(|at| calls_at(text, at, &tools()));
        // A wrapper is no call: one left mid-line quotes nothing.
        for text in [
            format!("Sure.<tool_calls>\n{invoke}\n</tool_calls>"),
            format!("Sure.<｜DSML｜tool_calls>\n{dsml}\n</｜DSML｜tool_calls>"),
        ] {
            assert!(made(&text).is_some(), "{text}");
        }
        for text in [
            format!("Doc.{open}\n{glm}"),
            // Its own fenced example hides the open call from `leaked_call`.
            format!("Doc.{open}\n```\n{glm}\n```\n{glm}"),
            format!("Doc.{open_invoke}\n{invoke}"),
            format!("Doc.{open_invoke}\n{glm}"),
            format!("Looking.{glm}\n{glm}"),
            format!("Looking.{invoke}\n{invoke}"),
            // What is left of a call whose head was eaten (#22).
            format!("ls</arg_value></tool_call>\n{glm}"),
            format!("ls</parameter>\n</invoke>\n{invoke}"),
        ] {
            assert_eq!(made(&text), None, "{text}");
        }
        for text in [
            format!("{open}ls\n```\nx\n```\n{glm}"),
            format!("{open_invoke}ls\n{invoke}"),
            format!("{open_dsml}ls\n{dsml}"),
        ] {
            assert_eq!(parse(&text, &tools()), None, "{text}");
        }
        let mut message = json!({ "id": "msg_1", "content": [
            { "type": "text", "text": format!("Doc.{open}") }, { "type": "text", "text": glm } ] });
        let before = message.clone();
        recover(&mut message, &tools(), Some("stop"));
        assert_eq!(message, before);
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
            "````md\n```\n<invoke name=\"Run\">",
            "~~~\n```\n<invoke name=\"Run\">",
            "```\n``` not a closer\n<invoke name=\"Run\">",
        ] {
            assert_eq!(opening(text, 0), None, "{text}");
        }
        // A closed block, and code within a line, leave what follows outside.
        for text in [
            "````\n```\n````\n<invoke ",
            "```ls``` lists files.\n<invoke ",
        ] {
            assert!(opening(text, 0).is_some(), "{text}");
        }
    }

    #[test]
    fn a_closing_tag_with_no_call_before_it_is_an_answer() {
        assert!(!ends_a_call("DeepSeek ends a call with </invoke>"));
        assert!(!ends_a_call(
            "GLM wraps one in <tool_call> and </tool_call>; Claude ends with </invoke>"
        ));
        assert!(ends_a_call("Now.<invoke name=\"Run\">\n</invoke>"));
        // The model stopped before closing the call: nothing would run.
        assert!(ends_a_call(
            "<invoke name=\"Run\">\n<parameter name=\"command\">ls</parameter>"
        ));
    }

    #[test]
    fn a_reply_with_a_call_of_its_own_gets_no_second_one_from_its_text() {
        let mut message = json!({ "id": "msg_1", "stop_reason": "tool_use", "content": [
            { "type": "tool_use", "id": "c", "name": "Read", "input": {} },
            { "type": "text", "text": call("Read", "") } ] });
        let before = message.clone();
        recover(&mut message, &tools(), Some("stop"));
        assert_eq!(message, before);
    }
}
