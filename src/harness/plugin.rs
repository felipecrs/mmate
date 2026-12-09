//! The Claude Code plugin of this repository (the status band and its Settings row), installed through
//! Claude Code's own `claude plugin` commands from the repository's marketplace, so Claude Code keeps it
//! up to date and Claude Desktop's Code tab loads it like any other.

use super::{Check, Harness, Outcome};
use crate::config::Config;
use crate::launch;
use std::path::Path;
use std::process::Command;

pub struct ClaudePlugin;

const MARKETPLACE: &str = "felipecrs/mmate";
const ID: &str = "mmate@mmate";

fn claude(args: &[&str]) -> Result<String, String> {
    let real = launch::find_real("claude").ok_or("claude is not on the PATH")?;
    let mut command = Command::new(real);
    command.args(args).env("MMATE_BYPASS", "1");
    // Never a console window: this runs from places that have none.
    let out = crate::process::hidden(command)
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(text)
    } else {
        Err(
            format!("{text} {}", String::from_utf8_lossy(&out.stderr).trim())
                .trim()
                .to_string(),
        )
    }
}

impl Harness for ClaudePlugin {
    fn name(&self) -> &'static str {
        "plugin"
    }

    /// `target` is a checkout of this repository to install from, instead of GitHub.
    fn install(&self, target: Option<&Path>) -> Vec<Outcome> {
        let source = target.map_or_else(|| MARKETPLACE.to_string(), |p| p.display().to_string());
        // A marketplace the user's settings already declare under this name wins; the repository's is added
        // only when there is none (Claude Code refuses a second source for the same name).
        let _ = claude(&["plugin", "marketplace", "update", "mmate"]);
        let first = claude(&["plugin", "install", ID, "--scope", "user", "-y"]).or_else(|_| {
            claude(&[
                "plugin",
                "install",
                "mmate",
                "--marketplace",
                &source,
                "--scope",
                "user",
                "-y",
            ])
        });
        let result = first.map(|text| {
            let _ = claude(&["plugin", "update", ID]);
            let _ = claude(&["plugin", "enable", ID]);
            text.lines().next().unwrap_or("installed").to_string()
        });
        vec![Outcome {
            target: "Claude Code plugin".into(),
            result,
        }]
    }

    fn uninstall(&self, _target: Option<&Path>) -> Vec<Outcome> {
        let result = claude(&["plugin", "uninstall", ID])
            .map(|t| t.lines().next().unwrap_or("removed").to_string());
        vec![Outcome {
            target: "Claude Code plugin".into(),
            result,
        }]
    }

    fn doctor(&self, _cfg: Option<&Config>) -> Vec<Check> {
        let listed = claude(&["plugin", "list"]);
        let state = listed
            .as_ref()
            .ok()
            .and_then(|t| t.split("mmate@mmate").nth(1))
            .map(|rest| rest.lines().take(8).collect::<Vec<_>>().join(" "));
        vec![Check {
            ok: state
                .as_deref()
                .is_some_and(|s| s.contains("enabled") && !s.contains("disabled")),
            text: match state {
                Some(s) if s.contains("disabled") => {
                    "the Claude Code plugin is installed but disabled (`mmate install plugin`)"
                        .into()
                }
                Some(_) => "the Claude Code plugin (status band) is installed".into(),
                None => "the Claude Code plugin is not installed (`mmate install plugin`)".into(),
            },
        }]
    }
}
