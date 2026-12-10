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
        say(
            !binaries.is_empty(),
            format!(
                "{} Claude Code binar{} under Claude Desktop",
                binaries.len(),
                if binaries.len() == 1 { "y" } else { "ies" }
            ),
        );
        for b in &binaries {
            let real = shim::original_of(b);
            say(
                shim::is_shim(b) && real.is_file(),
                format!(
                    "shim installed at {} (run `install` after a Desktop update)",
                    b.display()
                ),
            );
            if let Ok(bytes) = std::fs::read(&real) {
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
