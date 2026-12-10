//! Claude Desktop's Code tab and Claude Code: a shim replaces the `claude` binary Desktop launches,
//! runs a router for the session and points Claude Code at it.

pub mod classifier;
pub mod mode;
pub mod route;
pub mod settings;
pub mod shim;
pub mod window;

pub use route::{Route, route};
pub use settings::{Classifier, ClaudeIds, ClaudeSettings, DELEGATE_IDS};

use super::{Check, Harness, Outcome};
use crate::config::Config;
use std::path::Path;

pub struct Claude;

fn targets(target: Option<&Path>) -> Vec<std::path::PathBuf> {
    target
        .map(|b| vec![b.to_path_buf()])
        .unwrap_or_else(shim::find_binaries)
}

fn each(target: Option<&Path>, act: fn(&Path) -> Result<&'static str, String>) -> Vec<Outcome> {
    let binaries = targets(target);
    if binaries.is_empty() {
        return vec![Outcome {
            target: "claude".into(),
            result: Err("no Claude Code binary found under Claude Desktop's folder".into()),
        }];
    }
    binaries
        .iter()
        .map(|b| Outcome {
            target: b.display().to_string(),
            result: act(b).map(String::from),
        })
        .collect()
}

impl Harness for Claude {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn install(&self, target: Option<&Path>) -> Vec<Outcome> {
        each(target, shim::install)
    }

    fn uninstall(&self, target: Option<&Path>) -> Vec<Outcome> {
        each(target, shim::uninstall)
    }

    fn doctor(&self, cfg: Option<&Config>) -> Vec<Check> {
        let mut out = vec![];
        let mut say = |ok: bool, text: String| out.push(Check { ok, text });
        let binaries = shim::find_binaries();
        if binaries.is_empty() {
            say(
                true,
                "no Claude Code under Claude Desktop's folder (Desktop is not installed, or its Code tab was never opened)".into(),
            );
        }
        let uninstalled = shim::uninstalled_marker().exists();
        for b in &binaries {
            let check = binary_check(b, uninstalled);
            say(check.ok, check.text);
            if !shim::routes(b) {
                continue;
            }
            if let Ok(bytes) = std::fs::read(shim::original_of(b)) {
                for name in shim::ENV_NAMES {
                    say(
                        bytes.windows(name.len()).any(|w| w == name.as_bytes()),
                        format!("this Claude Code still reads {name}"),
                    );
                }
            }
        }
        if let Some(cfg) = cfg {
            say(
                true,
                format!(
                    "mode {} (set with `mode`; sessions may override)",
                    mode::effective(None).name()
                ),
            );
            if !DELEGATE_IDS
                .iter()
                .any(|(alias, _)| cfg.tools.claude.delegate(alias).is_some())
            {
                say(
                    true,
                    "note: tools.claude.models maps no alias, so haiku, sonnet and opus stay on Claude"
                        .into(),
                );
            }
        }
        out
    }
}

/// Whether Desktop's sessions from `binary` go through mmate, with the fix when they do not.
fn binary_check(binary: &Path, uninstalled: bool) -> Check {
    let version = shim::version_of(binary);
    if shim::routes(binary) {
        return Check {
            ok: true,
            text: format!("Desktop's Claude Code {version} runs through mmate"),
        };
    }
    if uninstalled {
        return Check {
            ok: true,
            text: format!(
                "Desktop's Claude Code {version} runs without mmate, as 'mmate uninstall desktop' left it"
            ),
        };
    }
    Check {
        ok: false,
        text: format!(
            "Desktop's Claude Code {version} is not routed: Claude Desktop updated or restored Claude Code and mmate is not in it. Fix: run 'mmate install desktop', then start a new session"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_check_says_ok_and_fail_differently() {
        let dir = std::env::temp_dir().join(format!(
            "mmate-check-{}/claude-code/2.1.337/898e4a1935ae",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("claude.exe");
        std::fs::write(&binary, b"original").unwrap();

        let fail = binary_check(&binary, false);
        assert!(!fail.ok);
        assert!(
            fail.text
                .starts_with("Desktop's Claude Code 2.1.337 is not routed")
        );
        assert!(
            fail.text
                .contains("'mmate install desktop', then start a new session")
        );
        assert!(binary_check(&binary, true).ok);

        // The shim in place, the original beside it.
        std::fs::write(shim::original_of(&binary), b"the original").unwrap();
        std::fs::write(&binary, b"shim").unwrap();
        let ok = binary_check(&binary, false);
        assert!(ok.ok);
        assert_eq!(ok.text, "Desktop's Claude Code 2.1.337 runs through mmate");
        let _ = std::fs::remove_dir_all(dir.ancestors().nth(3).unwrap());
    }
}
