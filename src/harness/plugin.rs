//! The band (the Claude Code plugin of this repository: the status band and its Settings row), installed through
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

/// Whether the band is installed (and turned on): `None` when Claude Code is not on the PATH. Runs
/// `claude plugin list`, so only `doctor` and `setup` ask.
pub fn installed() -> Option<Result<bool, String>> {
    launch::find_real("claude")?;
    Some(claude(&["plugin", "list"]).map(|listed| {
        listed
            .split(ID)
            .nth(1)
            .map(|rest| rest.lines().take(8).collect::<Vec<_>>().join(" "))
            .is_some_and(|s| s.contains("enabled") && !s.contains("disabled"))
    }))
}

impl Harness for ClaudePlugin {
    fn name(&self) -> &'static str {
        "plugin"
    }

    /// `from` is a checkout of this repository to install from, and then only from there.
    fn install(&self, from: Option<&Path>) -> Vec<Outcome> {
        let from_marketplace = |source: &str| {
            claude(&[
                "plugin",
                "install",
                "mmate",
                "--marketplace",
                source,
                "--scope",
                "user",
                "-y",
            ])
        };
        let first = match from {
            Some(dir) => from_marketplace(&dir.display().to_string()),
            // A marketplace the user's settings already declare under this name wins; the repository's is
            // added only when there is none (Claude Code refuses a second source for the same name).
            None => {
                let _ = claude(&["plugin", "marketplace", "update", "mmate"]);
                claude(&["plugin", "install", ID, "--scope", "user", "-y"])
                    .or_else(|_| from_marketplace(MARKETPLACE))
                    .inspect(|_| {
                        let _ = claude(&["plugin", "update", ID]);
                    })
            }
        };
        let result = first.map(|text| {
            let _ = claude(&["plugin", "enable", ID]);
            text.lines().next().unwrap_or("installed").to_string()
        });
        vec![Outcome {
            target: "the band (Claude Code plugin)".into(),
            result,
        }]
    }

    fn uninstall(&self, _target: Option<&Path>) -> Vec<Outcome> {
        let result = claude(&["plugin", "uninstall", ID])
            .map(|t| t.lines().next().unwrap_or("removed").to_string());
        vec![Outcome {
            target: "the band (Claude Code plugin)".into(),
            result,
        }]
    }

    fn doctor(&self, _cfg: Option<&Config>) -> Vec<Check> {
        vec![match installed() {
            None => Check::info("Claude Code is not on the PATH, so there is no band to check"),
            Some(Ok(true)) => Check::ok("the band (Claude Code plugin) is installed"),
            Some(Ok(false)) => Check::info(
                "the band (Claude Code plugin) is not installed or is turned off; 'mmate install plugin' adds it",
            ),
            Some(Err(e)) => Check::info(format!("cannot list Claude Code's plugins: {e}")),
        }]
    }
}
