//! The band (the Claude Code plugin of this repository: the status band and its Settings row), installed through
//! Claude Code's own `claude plugin` commands, so Claude Desktop's Code tab loads it like any other. The band
//! comes inside this binary and is written to the state folder as a marketplace of one plugin: it is always the
//! band this version of mmate was built with, and installing it fetches nothing.

use super::{Check, Harness, Outcome};
use crate::config::{Config, state_dir};
use crate::launch;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct ClaudePlugin;

const ID: &str = "mmate@mmate";

/// The files of the band, as they are in this repository.
const FILES: [(&str, &str); 6] = [
    (
        ".claude-plugin/marketplace.json",
        include_str!("../../.claude-plugin/marketplace.json"),
    ),
    (
        ".claude-plugin/plugin.json",
        include_str!("../../.claude-plugin/plugin.json"),
    ),
    ("hooks/hooks.json", include_str!("../../hooks/hooks.json")),
    (
        "hooks/register.tsx",
        include_str!("../../hooks/register.tsx"),
    ),
    ("hooks/format.ts", include_str!("../../hooks/format.ts")),
    ("types/index.d.ts", include_str!("../../types/index.d.ts")),
];

/// Writes the band to the state folder and returns the folder. The plugin's version is this program's and
/// a short hash of the files, so Claude Code sees a changed band (also in a development build) as an update.
fn unpack() -> Result<PathBuf, String> {
    let dir = state_dir().join("band");
    let mut hash = Sha256::new();
    for (_, text) in FILES {
        hash.update(text.as_bytes());
    }
    let hash: String = hash.finalize()[..4]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let version = format!("{}+{hash}", env!("CARGO_PKG_VERSION"));
    for (path, text) in FILES {
        let text = if path == ".claude-plugin/plugin.json" {
            let mut manifest: serde_json::Value =
                serde_json::from_str(text).map_err(|e| e.to_string())?;
            manifest["version"] = version.clone().into();
            serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())? + "\n"
        } else {
            text.to_string()
        };
        let file = dir.join(path);
        if std::fs::read_to_string(&file).is_ok_and(|now| now == text) {
            continue;
        }
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(file.parent().unwrap_or(&dir))?;
            std::fs::write(&file, &text)
        };
        write().map_err(|e| format!("{}: {e}", file.display()))?;
    }
    Ok(dir)
}

/// Runs your own `claude`, from the home folder: the band is installed for you, not for the folder mmate runs in.
fn claude(args: &[&str]) -> Result<String, String> {
    let real = launch::find_own("claude").ok_or("claude is not on your home folder's PATH")?;
    let mut command = Command::new(real);
    command.args(args).env("MMATE_BYPASS", "1");
    launch::at_home(&mut command);
    let var = "CLAUDE_CONFIG_DIR";
    crate::auth::pin_folder(&mut command, var, std::env::var_os(var));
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

/// Whether the band is installed (and turned on): `None` when you have no Claude Code (`launch::find_own`). Runs
/// `claude plugin list`, so only `doctor` and `setup` ask.
pub fn installed() -> Option<Result<bool, String>> {
    launch::find_own("claude")?;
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

    /// `from` is a checkout of this repository to install the band from, instead of the one in this binary.
    fn install(&self, from: Option<&Path>) -> Vec<Outcome> {
        let install = |dir: &Path| {
            claude(&[
                "plugin",
                "install",
                "mmate",
                "--marketplace",
                &dir.display().to_string(),
                "--scope",
                "user",
                "-y",
            ])
        };
        let result = from
            .map(|dir| Ok(dir.to_path_buf()))
            .unwrap_or_else(unpack)
            // `claude` runs in the home folder: a relative path is from this one.
            .and_then(|dir| std::path::absolute(dir).map_err(|e| e.to_string()))
            .and_then(|dir| {
                // Claude Code keeps one source per marketplace name: one declared before (a checkout, GitHub)
                // goes, and the install below adds this one.
                install(&dir).or_else(|e| {
                    if !e.contains("different source") {
                        return Err(e);
                    }
                    claude(&["plugin", "marketplace", "remove", "mmate"])?;
                    install(&dir)
                })
            })
            .map(|text| {
                let _ = claude(&["plugin", "update", ID]);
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
            None => Check::info(
                "Claude Code is not on your home folder's PATH, so there is no band to check",
            ),
            Some(Ok(true)) => Check::ok("the band (Claude Code plugin) is installed"),
            Some(Ok(false)) => Check::info(
                "the band (Claude Code plugin) is not installed or is turned off; 'mmate install plugin' adds it",
            ),
            Some(Err(e)) => Check::info(format!("cannot list Claude Code's plugins: {e}")),
        }]
    }
}
