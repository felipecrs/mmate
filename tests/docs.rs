//! Every full config shown in the README and on the docs site loads.
//!
//! A full config is a ```jsonc block that starts with `{` and names `providers`, `models`,
//! `sources` or `harnesses`. A fragment that would not load alone (it names a model it does not define)
//! is tagged ```jsonc partial, and skipped here.

use mmate::config::Config;
use serde_json::{Value, json};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

mod common;
use common::Rng;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn pages(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            pages(&path, out);
        } else if path.extension().is_some_and(|e| e == "md" || e == "mdx") {
            out.push(path);
        }
    }
}

/// The full configs of one page.
fn configs(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut block: Option<String> = None;
    for line in text.lines() {
        let fence = line.trim_start();
        match &mut block {
            None if fence.trim_end() == "```jsonc" => block = Some(String::new()),
            Some(b) if fence.starts_with("```") => {
                let full = b.trim_start().starts_with('{')
                    && ["providers", "models", "sources", "harnesses"]
                        .iter()
                        .any(|k| b.contains(&format!("\"{k}\"")));
                if full {
                    out.push(std::mem::take(b));
                }
                block = None;
            }
            Some(b) => {
                b.push_str(line);
                b.push('\n');
            }
            None => {}
        }
    }
    out
}

#[test]
fn every_full_config_in_the_docs_loads() {
    // Empty state and Codex folders: neither opencode's last read nor a real Codex login adds
    // models, so an example loads the same on every machine.
    let dir = std::env::temp_dir().join(format!("mmate-docs-{}", std::process::id()));
    unsafe {
        std::env::set_var("MMATE_STATE", dir.join("state"));
        std::env::set_var("CODEX_HOME", dir.join("codex"));
    }
    let mut files = vec![Path::new(ROOT).join("README.md")];
    pages(&Path::new(ROOT).join("site/src/content/docs"), &mut files);
    let mut checked = 0;
    let mut failures = vec![];
    for file in files {
        let text = std::fs::read_to_string(&file)
            .unwrap()
            .replace("\r\n", "\n");
        for block in configs(&text) {
            checked += 1;
            if let Err(e) = Config::parse(&block) {
                failures.push(format!("{}: {e}\n{block}", file.display()));
            }
        }
    }
    assert!(checked >= 3, "found only {checked} full configs");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn partial_blocks_are_skipped() {
    let page =
        "```jsonc partial\n{ \"harnesses\": {} }\n```\n  ```jsonc\n  { \"models\": {} }\n  ```\n";
    assert_eq!(configs(page), ["  { \"models\": {} }\n"]);
}

/// Every pointer into a JSON value.
fn pointers(v: &Value, here: String, out: &mut Vec<String>) {
    out.push(here.clone());
    let kids: Vec<(String, &Value)> = match v {
        Value::Object(m) => m
            .iter()
            .map(|(k, v)| (k.replace('~', "~0").replace('/', "~1"), v))
            .collect(),
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        _ => return,
    };
    for (k, v) in kids {
        pointers(v, format!("{here}/{k}"), out);
    }
}

/// A config is edited by hand and reloaded while the router runs, and a release build aborts on a
/// panic: whatever is in the file, the router answers with an error and keeps the config it has.
#[test]
fn a_damaged_config_is_refused_with_a_message_and_never_panics() {
    let dir = std::env::temp_dir().join(format!("mmate-docs-{}", std::process::id()));
    unsafe {
        std::env::set_var("MMATE_STATE", dir.join("state"));
        std::env::set_var("CODEX_HOME", dir.join("codex"));
    }
    let mut files = vec![Path::new(ROOT).join("README.md")];
    pages(&Path::new(ROOT).join("site/src/content/docs"), &mut files);
    let mut bases = vec![];
    for file in files {
        let text = std::fs::read_to_string(file).unwrap().replace("\r\n", "\n");
        bases.extend(
            configs(&text)
                .into_iter()
                .filter(|c| Config::parse(c).is_ok()),
        );
    }
    assert!(bases.len() >= 3);
    let wrong = [
        json!(null),
        json!(0),
        json!(-1),
        json!(u64::MAX),
        json!(1.5),
        json!(""),
        json!("x"),
        json!("${HOME}"),
        json!("http://"),
        json!([]),
        json!([1, "a"]),
        json!({}),
        json!({ "a": {} }),
        json!(true),
        json!(false),
        json!("\u{1F600}"),
    ];
    let mut r = Rng(42);
    let (mut loaded, mut refused) = (0, 0);
    for (n, base) in bases.iter().enumerate() {
        let mut texts: Vec<String> = vec![];
        // Cut off anywhere, on a character boundary.
        texts.extend(
            (0..base.len())
                .filter(|i| base.is_char_boundary(*i))
                .map(|i| base[..i].to_string()),
        );
        // A value of the wrong type, or a key renamed, anywhere in the tree.
        let value: Value = jsonc_parser::parse_to_serde_value(base, &Default::default()).unwrap();
        let mut at = vec![];
        pointers(&value, String::new(), &mut at);
        for _ in 0..400 {
            let mut v = value.clone();
            let ptr = at[r.below(at.len())].clone();
            if let Some(slot) = v.pointer_mut(&ptr) {
                *slot = wrong[r.below(wrong.len())].clone();
            }
            texts.push(v.to_string());
        }
        for (i, text) in texts.iter().enumerate() {
            let result = catch_unwind(AssertUnwindSafe(|| Config::parse(text)))
                .unwrap_or_else(|_| panic!("config {n}, variant {i} panicked:\n{text}"));
            match result {
                Err(e) => {
                    assert!(!e.trim().is_empty(), "an empty error for:\n{text}");
                    refused += 1;
                }
                Ok(c) => {
                    loaded += 1;
                    // What a loaded config answers must not panic either.
                    let names: Vec<String> = c
                        .models
                        .keys()
                        .cloned()
                        .chain(["", "x", "p/", "//", "provider/a/b"].map(String::from))
                        .collect();
                    catch_unwind(AssertUnwindSafe(|| {
                        for name in &names {
                            c.resolve(name);
                            c.handle(name);
                            c.canonical(name);
                            c.no_model(name);
                            c.default_for(Some(name));
                        }
                        c.default_for(None);
                        c.audit_path();
                    }))
                    .unwrap_or_else(|_| {
                        panic!("config {n}, variant {i} loaded and then panicked:\n{text}")
                    });
                }
            }
        }
    }
    assert!(
        loaded > 100 && refused > 1000,
        "loaded {loaded}, refused {refused}: the variants are too tame or too wild"
    );
}
