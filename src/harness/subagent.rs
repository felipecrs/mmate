//! The Antigravity tools in Claude Code, Codex and Copilot CLI: `mmate mcp`, registered as the MCP server `mmate`
//! through each one's own `mcp` commands, so that a task can be handed to Antigravity CLI (ADR 0052).

use super::{Check, Harness, Outcome, cli};
use crate::config::{Config, default_config_path};
use crate::mcp::{INSTALL_AGY, TIMEOUT, recent_enough};
use crate::{launch, process};
use std::path::Path;
use std::process::{Command, Stdio};

pub struct Antigravity;

/// The server's name in each harness.
const SERVER: &str = "mmate";

/// The harnesses that get the tools: the program, the variable that moves its config folder, and its name.
const HARNESSES: [(&str, &str, &str); 3] = [
    ("claude", "CLAUDE_CONFIG_DIR", "Claude Code"),
    ("codex", "CODEX_HOME", "Codex"),
    ("copilot", "COPILOT_HOME", "Copilot CLI"),
];

fn found() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    HARNESSES
        .into_iter()
        .filter(|(program, ..)| launch::find_own(program).is_some())
}

/// Whether the harness has the server.
fn has(program: &str, var: &str) -> bool {
    cli(program, var, &["mcp", "get", SERVER]).is_ok()
}

fn remove(program: &str, var: &str) -> Result<String, String> {
    // Claude Code has scopes: the server goes in, and out of, your own.
    let args: &[&str] = match program {
        "claude" => &["mcp", "remove", "--scope", "user", SERVER],
        _ => &["mcp", "remove", SERVER],
    };
    cli(program, var, args)
}

fn add(program: &str, var: &str) -> Result<String, String> {
    let text = |path: std::path::PathBuf| {
        let path = path.into_os_string().into_string();
        path.map_err(|p| format!("{p:?} is not valid Unicode"))
    };
    let exe = text(process::exe_path().map_err(|e| e.to_string())?)?;
    // The config you chose now is the one the server reads: a harness need not pass your environment on.
    let config = match std::env::var_os("MMATE_CONFIG") {
        Some(path) => Some(text(std::path::absolute(path).map_err(|e| e.to_string())?)?),
        None => None,
    };
    let wait = TIMEOUT.as_millis().to_string();
    let mut args = match program {
        "claude" => vec!["mcp", "add", "--scope", "user", SERVER, "--"],
        "codex" => vec!["mcp", "add", SERVER, "--"],
        _ => vec!["mcp", "add", "--timeout", &wait, SERVER, "--"],
    };
    args.push(&exe);
    if let Some(config) = &config {
        args.extend(["--config", config]);
    }
    args.push("mcp");
    // One from before goes first: not every harness replaces one.
    let _ = remove(program, var);
    cli(program, var, &args)?;
    if program == "codex" {
        wait_longer(&crate::chatgpt::codex_home().join("config.toml"))?;
    }
    Ok("added".into())
}

/// Codex gives up on a tool call after 60 s, and `codex mcp add` has no flag for a longer wait, so the line goes into
/// the table it just wrote.
fn wait_longer(config: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("{}: {e}", config.display());
    // Through a link, which a rename over it would replace.
    let real = std::fs::canonicalize(config).map_err(failed)?;
    let text = std::fs::read_to_string(&real).map_err(failed)?;
    let header = format!("[mcp_servers.{SERVER}]");
    let mut out = String::new();
    let mut found = false;
    for line in text.split_inclusive('\n') {
        out += line;
        if line.trim() == header {
            out += if line.ends_with('\n') { "" } else { "\n" };
            out += &format!("tool_timeout_sec = {}\n", TIMEOUT.as_secs());
            found = true;
        }
    }
    if !found {
        return Err(format!(
            "{}: no {header} to give a longer tool_timeout_sec",
            config.display()
        ));
    }
    // A copy first: the new file keeps the permissions of the old one.
    let temporary = real.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::copy(&real, &temporary)
        .and_then(|_| std::fs::write(&temporary, out))
        .and_then(|()| std::fs::rename(&temporary, &real))
        .map_err(failed)
}

fn outcome(harness: &str, result: Result<String, String>) -> Outcome {
    Outcome {
        target: match harness {
            "" => "the antigravity tools".into(),
            _ => format!("the antigravity tools in {harness}"),
        },
        result,
    }
}

impl Harness for Antigravity {
    fn name(&self) -> &'static str {
        "antigravity"
    }

    fn install(&self, _path: Option<&Path>) -> Vec<Outcome> {
        let path = default_config_path();
        // No config yet is the same as off.
        let on = path.exists().then(|| Config::load(&path)).transpose();
        match on.map(|cfg| cfg.is_some_and(|cfg| cfg.antigravity_subagent)) {
            Err(e) => vec![outcome("", Err(e))],
            Ok(false) => vec![outcome(
                "",
                Ok("off: set \"antigravitySubagent\": true in the config to have it".into()),
            )],
            Ok(true) => {
                let added: Vec<Outcome> = found()
                    .map(|(program, var, name)| outcome(name, add(program, var)))
                    .collect();
                if added.is_empty() {
                    return vec![outcome(
                        "",
                        Err("no claude, codex or copilot on your home folder's PATH".into()),
                    )];
                }
                added
            }
        }
    }

    fn uninstall(&self, _path: Option<&Path>) -> Vec<Outcome> {
        let removed: Vec<Outcome> = found()
            .filter(|(program, var, _)| has(program, var))
            .map(|(program, var, name)| {
                outcome(name, remove(program, var).map(|_| "removed".into()))
            })
            .collect();
        if removed.is_empty() {
            return vec![outcome("", Ok("in no harness".into()))];
        }
        removed
    }

    /// Nothing to say while it is off.
    fn doctor(&self, cfg: Option<&Config>) -> Vec<Check> {
        if !cfg.is_some_and(|cfg| cfg.antigravity_subagent) {
            return vec![];
        }
        let Some(agy) = launch::find_own("agy") else {
            return vec![Check::fail(format!(
                "antigravitySubagent is on and agy, the Antigravity CLI, is not installed: {INSTALL_AGY}"
            ))];
        };
        let signed_in = || {
            let mut command = Command::new(&agy);
            command.args(["login", "--status"]);
            launch::at_home(&mut command);
            // The exit code alone: the output names your account.
            process::hidden(command)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        };
        // Asked twice: it needs the network, and has said no once with the sign-in in place.
        let mut checks = vec![if signed_in() || signed_in() {
            Check::ok("agy, the Antigravity CLI, is installed and signed in")
        } else {
            Check::fail("agy, the Antigravity CLI, says it is not signed in: run 'agy login'")
        }];
        if let Err(why) = recent_enough(&agy) {
            checks.push(Check::fail(why));
        }
        checks.extend(found().map(|(program, var, name)| {
            if has(program, var) {
                Check::ok(format!("{name} has the antigravity tools"))
            } else {
                Check::info(format!(
                    "{name} does not have the antigravity tools; 'mmate install antigravity' adds it"
                ))
            }
        }));
        checks
    }
}

#[cfg(test)]
mod tests {
    use super::wait_longer;

    #[test]
    fn codex_is_told_to_wait_in_the_table_of_the_server_alone() {
        let config = std::env::temp_dir().join(format!("mmate-wait-{}.toml", std::process::id()));
        let write = |text: &str| std::fs::write(&config, text).unwrap();
        let read = || std::fs::read_to_string(&config).unwrap();
        // The header last, with no newline after it.
        write("[mcp_servers.other]\ncommand = \"o\"\n\n[mcp_servers.mmate]");
        wait_longer(&config).unwrap();
        assert_eq!(
            read(),
            "[mcp_servers.other]\ncommand = \"o\"\n\n[mcp_servers.mmate]\ntool_timeout_sec = 3600\n"
        );
        write("[mcp_servers.other]\ncommand = \"o\"\n");
        assert!(wait_longer(&config).is_err());
        assert_eq!(read(), "[mcp_servers.other]\ncommand = \"o\"\n");
        std::fs::remove_file(&config).unwrap();
    }
}
