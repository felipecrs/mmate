//! Every full config shown in the README and on the docs site loads.
//!
//! A full config is a ```jsonc block that starts with `{` and names `providers`, `models`,
//! `sources` or `harnesses`. A fragment that would not load alone (it names a model it does not define)
//! is tagged ```jsonc partial, and skipped here.

use mmate::config::Config;
use std::path::{Path, PathBuf};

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
