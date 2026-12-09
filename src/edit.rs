//! Next edit suggestions: given what the user just changed and the code around the cursor, a model predicts the
//! next edit, which can be anywhere in the window (the next line to fix the same way, a call site to update), not only
//! at the cursor. The model rewrites the window; the answer is turned into the smallest set of lines to replace.

use crate::complete::Neighbor;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub model: Option<String>,
    pub path: String,
    #[serde(default)]
    pub language: String,
    pub window: Window,
    pub cursor: Cursor,
    /// What the user just changed, oldest first.
    #[serde(default)]
    pub history: Vec<Change>,
    #[serde(default)]
    pub neighbors: Vec<Neighbor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub start_line: usize,
    pub text: String,
}

#[derive(Debug, Deserialize)]
pub struct Cursor {
    pub line: usize,
    #[serde(default)]
    pub character: usize,
}

#[derive(Debug, Deserialize)]
pub struct Change {
    pub path: String,
    pub line: usize,
    pub before: String,
    pub after: String,
}

/// The lines `[start_line, end_line)` of the file become `lines`.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Edit {
    pub start_line: usize,
    pub end_line: usize,
    pub lines: Vec<String>,
}

const SYSTEM: &str = "You predict the next edit a programmer will make. You get their recent edits, then a window of their file with <cursor/> at the cursor. \
Reply with the window rewritten as it should look after the next edit, inside <window></window>, and nothing else. \
Keep everything that does not change exactly as it is, including indentation and blank lines. Make one coherent edit: finish what the recent edits started, or apply the same change where it applies next. \
Do not write <cursor/>. If no further edit is needed, repeat the window unchanged.";

/// Edits longer than this many lines are a model rewriting the file, not predicting the next edit.
const MAX_LINES: usize = 40;
const HISTORY: usize = 8;
const NEIGHBORS: usize = 3;
const NEIGHBOR_CHARS: usize = 1200;

fn shown(text: &str, max: usize) -> &str {
    let end = (0..=max.min(text.len()))
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0);
    &text[..end]
}

/// The window with `<cursor/>` where the cursor is.
fn marked(r: &Request) -> String {
    let at = r.cursor.line.saturating_sub(r.window.start_line);
    r.window
        .text
        .split('\n')
        .enumerate()
        .map(|(i, line)| {
            if i != at {
                return line.to_string();
            }
            let col = (0..=r.cursor.character.min(line.len()))
                .rev()
                .find(|c| line.is_char_boundary(*c))
                .unwrap_or(0);
            format!("{}<cursor/>{}", &line[..col], &line[col..])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The Anthropic-shaped request for the model.
pub fn body(r: &Request, model: &str) -> Value {
    let mut user = String::new();
    let from = r.history.len().saturating_sub(HISTORY);
    if r.history.len() > from {
        user += "Recent edits, oldest first:\n";
        for c in &r.history[from..] {
            user += &format!(
                "{}:{}\n- {}\n+ {}\n",
                c.path,
                c.line + 1,
                shown(&c.before, 400),
                shown(&c.after, 400)
            );
        }
        user += "\n";
    }
    for n in r.neighbors.iter().take(NEIGHBORS) {
        user += &format!(
            "<file path=\"{}\">\n{}\n</file>\n",
            n.path,
            shown(&n.text, NEIGHBOR_CHARS)
        );
    }
    user += &format!(
        "<window path=\"{}\" language=\"{}\" first_line=\"{}\">\n{}\n</window>",
        r.path,
        r.language,
        r.window.start_line + 1,
        marked(r)
    );
    let lines = r.window.text.split('\n').count() as u64;
    json!({
        "model": model,
        "max_tokens": (lines * 40 + 200).clamp(400, 4000),
        "temperature": 0,
        "output_config": { "effort": "off" },
        "system": SYSTEM,
        "messages": [{ "role": "user", "content": user }],
    })
}

/// The edit the model's reply asks for, or none.
pub fn edits(reply: &str, r: &Request) -> Vec<Edit> {
    // The model may repeat the opening tag with its attributes (`<window path="..." ...>`), as the prompt shows it.
    let Some(start) = reply.find("<window") else {
        return vec![];
    };
    let Some(open_end) = reply[start..].find('>') else {
        return vec![];
    };
    let after = &reply[start + open_end + 1..];
    let inner = after.split("</window>").next().unwrap_or(after);
    // The model may open the window on its own line and close it on another.
    let inner = inner.strip_prefix('\n').unwrap_or(inner);
    let inner = inner
        .strip_suffix('\n')
        .unwrap_or(inner)
        .replace("<cursor/>", "");
    let old: Vec<&str> = r.window.text.split('\n').collect();
    let new: Vec<&str> = inner.split('\n').collect();
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    if prefix + suffix >= old.len() && prefix + suffix >= new.len() {
        return vec![];
    }
    let (removed, added) = (old.len() - prefix - suffix, new.len() - prefix - suffix);
    if removed.max(added) > MAX_LINES {
        return vec![];
    }
    vec![Edit {
        start_line: r.window.start_line + prefix,
        end_line: r.window.start_line + prefix + removed,
        lines: new[prefix..prefix + added]
            .iter()
            .map(|l| l.to_string())
            .collect(),
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(text: &str, cursor: (usize, usize)) -> Request {
        serde_json::from_value(json!({
            "path": "a.ts", "language": "typescript",
            "window": { "startLine": 10, "text": text },
            "cursor": { "line": cursor.0, "character": cursor.1 },
            "history": [{ "path": "a.ts", "line": 11, "before": "let a", "after": "const a" }],
        }))
        .unwrap()
    }

    #[test]
    fn the_prompt_carries_the_history_and_marks_the_cursor_in_the_window() {
        let r = request("let a = 1\nlet b = 2", (11, 5));
        let user = body(&r, "m")["messages"][0]["content"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(user.contains("a.ts:12\n- let a\n+ const a"), "{user}");
        assert!(user.contains("let b<cursor/> = 2"), "{user}");
        assert!(user.contains("first_line=\"11\""));
    }

    #[test]
    fn a_rewritten_window_becomes_the_lines_that_changed() {
        let r = request("const a = 1\nlet b = 2\nlet c = 3", (10, 0));
        let e = edits(
            "<window>\nconst a = 1\nconst b = 2\nlet c = 3\n</window>",
            &r,
        );
        assert_eq!(
            e,
            vec![Edit {
                start_line: 11,
                end_line: 12,
                lines: vec!["const b = 2".into()]
            }]
        );
        // Lines added, and lines removed.
        let e = edits(
            "<window>const a = 1\nlet b = 2\nlet x = 0\nlet c = 3</window>",
            &r,
        );
        assert_eq!(
            e,
            vec![Edit {
                start_line: 12,
                end_line: 12,
                lines: vec!["let x = 0".into()]
            }]
        );
        let e = edits("<window>const a = 1\nlet c = 3</window>", &r);
        assert_eq!(
            e,
            vec![Edit {
                start_line: 11,
                end_line: 12,
                lines: vec![]
            }]
        );
    }

    #[test]
    fn nothing_changed_nothing_found_and_a_whole_rewrite_are_no_edit() {
        let r = request("a\nb\nc", (10, 0));
        assert!(edits("<window>a\nb\nc</window>", &r).is_empty());
        assert!(edits("<window>a\nb<cursor/>\nc</window>", &r).is_empty());
        assert!(edits("I would change b", &r).is_empty());
        // The opening tag echoed with its attributes, as models do.
        let echoed = edits(
            "<window path=\"a.ts\" first_line=\"11\">\na\nB\nc\n</window>",
            &r,
        );
        assert_eq!(
            echoed,
            vec![Edit {
                start_line: 11,
                end_line: 12,
                lines: vec!["B".into()]
            }]
        );
        let big = "x\n".repeat(60);
        assert!(edits(&format!("<window>{big}</window>"), &r).is_empty());
    }
}
