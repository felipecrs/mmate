//! Inline code completion for editors: the editor sends the text around the cursor, mmate asks a model
//! for what goes there and cleans the answer up, so every editor gets the same behaviour and none has to
//! carry a prompt. The prompt works with any chat model; the cleaning is what makes a chat model usable
//! as a ghost-text source (no fences, no repeated suffix, one line unless a block is wanted).

use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    /// Handle of the model; the config's choice when absent.
    pub model: Option<String>,
    pub prefix: String,
    #[serde(default)]
    pub suffix: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub path: String,
    /// Other files that help: open tabs, most relevant first.
    #[serde(default)]
    pub neighbors: Vec<Neighbor>,
    /// A block may be completed, not just the rest of the line.
    #[serde(default)]
    pub multiline: bool,
    pub max_tokens: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct Neighbor {
    pub path: String,
    pub text: String,
}

const SYSTEM: &str = "You are the code completion engine of an editor. The user's file is given with <cursor/> where the text you write goes. \
Reply with exactly the text to insert at <cursor/>, inside <completion></completion>, and nothing else: no explanation, no code fences, no repeated code from before or after the cursor. \
Continue in the file's style, indentation and naming. Complete the statement or block in progress and stop at a natural end. \
If the code needs nothing at the cursor, reply <completion></completion>.";

/// How much text around the cursor is sent: the nearest code matters most.
const PREFIX_CHARS: usize = 6000;
const SUFFIX_CHARS: usize = 2000;
const NEIGHBOR_CHARS: usize = 1500;
const NEIGHBORS: usize = 4;

fn tail(text: &str, max: usize) -> &str {
    let start = text.len().saturating_sub(max);
    // A char boundary, so a multibyte character is not cut in half.
    let start = (start..=text.len())
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(text.len());
    &text[start..]
}

fn head(text: &str, max: usize) -> &str {
    let end = (0..=max.min(text.len()))
        .rev()
        .find(|i| text.is_char_boundary(*i))
        .unwrap_or(0);
    &text[..end]
}

/// The Anthropic-shaped request for the model, which the router then carries to whatever the model speaks.
pub fn body(r: &Request, model: &str) -> Value {
    let mut user = String::new();
    for n in r.neighbors.iter().take(NEIGHBORS) {
        user += &format!(
            "<file path=\"{}\">\n{}\n</file>\n",
            n.path,
            head(&n.text, NEIGHBOR_CHARS)
        );
    }
    user += &format!(
        "<current_file path=\"{}\" language=\"{}\">\n{}<cursor/>{}\n</current_file>\n{}",
        r.path,
        r.language,
        tail(&r.prefix, PREFIX_CHARS),
        head(&r.suffix, SUFFIX_CHARS),
        if r.multiline {
            "Complete the block if one is started."
        } else {
            "Complete only the rest of the current line."
        }
    );
    json!({
        "model": model,
        "max_tokens": r.max_tokens.unwrap_or(if r.multiline { 256 } else { 96 }),
        "temperature": 0,
        "stop_sequences": ["</completion>"],
        "output_config": { "effort": "off" },
        "system": SYSTEM,
        "messages": [{ "role": "user", "content": user }],
    })
}

/// The text to insert, from the model's reply.
pub fn clean(reply: &str, r: &Request) -> String {
    let mut text = reply.trim_start_matches("<completion>");
    if let Some(end) = text.find("</completion>") {
        text = &text[..end];
    }
    let mut text = text.to_string();
    // A model that fenced the answer anyway.
    if text.trim_start().starts_with("```") {
        let inner = text.trim_start().trim_start_matches("```");
        let inner = inner.split_once('\n').map_or("", |(_, rest)| rest);
        text = inner
            .split("```")
            .next()
            .unwrap_or("")
            .trim_end_matches('\n')
            .to_string();
    }
    if !r.multiline
        && let Some(i) = text.find('\n')
    {
        text.truncate(i);
    }
    // What the model repeated of the text after the cursor ends the completion there.
    let after = r.suffix.split('\n').next().unwrap_or("");
    if !after.trim().is_empty() {
        for len in (1..=after.len().min(text.len())).rev() {
            if after.is_char_boundary(len)
                && text.is_char_boundary(text.len() - len)
                && text.ends_with(&after[..len])
            {
                text.truncate(text.len() - len);
                break;
            }
        }
    }
    // Whitespace alone is not a suggestion.
    if text.trim().is_empty() {
        return String::new();
    }
    text
}

/// Finished completions, so retyping the same place (backspace, undo, an accepted word) is instant.
#[derive(Default)]
struct Entries {
    by_key: HashMap<String, (Instant, String)>,
    order: VecDeque<String>,
}

pub struct Cache {
    entries: Mutex<Entries>,
}

const CACHE_SIZE: usize = 256;
const CACHE_TTL: Duration = Duration::from_secs(300);

impl Cache {
    pub fn new() -> Cache {
        Cache {
            entries: Mutex::new(Entries::default()),
        }
    }

    pub fn key(r: &Request, model: &str) -> String {
        format!(
            "{model}\u{0}{}\u{0}{}\u{0}{}\u{0}{}",
            r.path,
            r.multiline,
            tail(&r.prefix, 1200),
            head(&r.suffix, 400)
        )
    }

    pub fn get(&self, key: &str) -> Option<String> {
        let guard = self.entries.lock().ok()?;
        let (at, text) = guard.by_key.get(key)?;
        (at.elapsed() < CACHE_TTL).then(|| text.clone())
    }

    pub fn put(&self, key: String, text: String) {
        let Ok(mut guard) = self.entries.lock() else {
            return;
        };
        if guard
            .by_key
            .insert(key.clone(), (Instant::now(), text))
            .is_none()
        {
            guard.order.push_back(key);
        }
        while guard.order.len() > CACHE_SIZE {
            if let Some(old) = guard.order.pop_front() {
                guard.by_key.remove(&old);
            }
        }
    }
}

impl Default for Cache {
    fn default() -> Self {
        Cache::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(prefix: &str, suffix: &str, multiline: bool) -> Request {
        serde_json::from_value(json!({ "prefix": prefix, "suffix": suffix, "language": "rust", "path": "a.rs", "multiline": multiline })).unwrap()
    }

    #[test]
    fn the_prompt_marks_the_cursor_and_asks_for_a_line_or_a_block() {
        let b = body(&request("let x = ", ";", false), "m");
        let user = b["messages"][0]["content"].as_str().unwrap();
        assert!(user.contains("let x = <cursor/>;"), "{user}");
        assert!(user.contains("rest of the current line"));
        assert_eq!(b["stop_sequences"][0], "</completion>");
        assert!(
            body(&request("fn f() {\n", "\n}", true), "m")["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("Complete the block")
        );
    }

    #[test]
    fn an_answer_is_cut_to_what_belongs_at_the_cursor() {
        let r = request("let x = ", ");", false);
        assert_eq!(clean("<completion>foo(1, 2)</completion>", &r), "foo(1, 2");
        assert_eq!(clean("<completion>a\nb</completion>", &r), "a");
        let block = request("fn f() {\n    ", "\n}", true);
        assert_eq!(
            clean("<completion>one();\n    two();</completion>", &block),
            "one();\n    two();"
        );
        assert_eq!(clean("```rust\nlet y = 1;\n```", &block), "let y = 1;");
        assert_eq!(clean("<completion>   </completion>", &r), "");
        assert_eq!(clean("<completion></completion>", &r), "");
    }

    #[test]
    fn multibyte_text_is_never_cut_inside_a_character() {
        let long = "é".repeat(10_000);
        assert!(tail(&long, 6001).chars().all(|c| c == 'é'));
        assert!(head(&long, 1501).chars().all(|c| c == 'é'));
    }

    #[test]
    fn the_cache_remembers_a_place_and_forgets_the_oldest() {
        let cache = Cache::new();
        let r = request("a", "b", false);
        let key = Cache::key(&r, "m");
        assert!(cache.get(&key).is_none());
        cache.put(key.clone(), "x".into());
        assert_eq!(cache.get(&key).as_deref(), Some("x"));
        for i in 0..=CACHE_SIZE {
            cache.put(format!("k{i}"), "y".into());
        }
        assert!(cache.get(&key).is_none());
    }

    #[test]
    fn a_completion_is_cleaned_whatever_the_model_sent() {
        let mut r = crate::testkit::Rng(3);
        let bits = [
            "<completion>",
            "</completion>",
            "```",
            "```rust\n",
            "\n",
            "\n\n",
            " ",
            "foo(",
            ")",
            "é",
            "\u{1F600}",
            "x = 1",
            ";",
        ];
        for _ in 0..20_000 {
            let reply: String = (0..r.below(12))
                .map(|_| bits[r.below(bits.len())])
                .collect();
            let suffix: String = (0..r.below(5)).map(|_| bits[r.below(bits.len())]).collect();
            let multiline = r.below(2) == 0;
            let req: Request = serde_json::from_value(serde_json::json!({
                "prefix": "let a = ", "suffix": suffix, "language": "rust", "path": "a.rs", "multiline": multiline,
            }))
            .unwrap();
            let out = clean(&reply, &req);
            assert!(!out.contains("</completion>"), "{reply:?} -> {out:?}");
            assert!(multiline || !out.contains('\n'), "{reply:?} -> {out:?}");
            assert!(
                out.is_empty() || !out.trim().is_empty(),
                "whitespace alone is not a suggestion: {out:?}"
            );
        }
    }
}
