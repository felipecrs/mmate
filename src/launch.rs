//! Starting a coding tool under mmate from the command line: `mmate claude ...`, `mmate codex ...`,
//! and shims, small launchers named like the tool, in a folder you put ahead of the real tool on the PATH
//! so that typing `claude` or `codex` does the same. The shim folder is skipped when the real tool is
//! looked up, so a shim never starts itself.

use crate::config::state_dir;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where the launchers live.
pub fn shim_dir() -> PathBuf {
    state_dir().join("shims")
}

fn candidates(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|e| format!("{name}.{e}"))
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec![name.to_string()]
    }
}

/// The real `name` on the PATH: the first one outside the shim folder that is not this program.
/// `MMATE_REAL_<NAME>` names it outright.
pub fn find_real(name: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(format!("MMATE_REAL_{}", name.to_uppercase())) {
        return Some(PathBuf::from(p));
    }
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok());
    let shims = shim_dir().canonicalize().ok();
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        if shims.is_some() && dir.canonicalize().ok() == shims {
            continue;
        }
        for file in candidates(name) {
            let path = dir.join(file);
            if path.is_file() && path.canonicalize().ok() != me {
                return Some(unshim(name, path));
            }
        }
    }
    None
}

/// The program behind a version manager's shim (mise, asdf and the like keep their shims in a folder called `shims`).
/// A shim is a console program that starts another one: from a process with no console, that second program opens a
/// window of its own (`mise.exe` flashing up each time the router reads opencode). `mise which` names the real file.
fn unshim(name: &str, path: PathBuf) -> PathBuf {
    let in_shims = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|d| d == "shims");
    if !in_shims {
        return path;
    }
    let mut which = std::process::Command::new("mise");
    which.args(["which", name]);
    match crate::process::hidden(which).output() {
        Ok(out) if out.status.success() => {
            let real = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            if real.is_file() { real } else { path }
        }
        _ => path,
    }
}

/// Where to run `name` from, as a string for a `Command`: the real file behind any shim, else the name itself.
pub fn resolve(name: &str) -> String {
    find_real(name).map_or_else(|| name.to_string(), |p| p.display().to_string())
}

/// Whether the tool should run without mmate: `MMATE_BYPASS=1`, or mode `off`.
pub fn bypassed() -> bool {
    std::env::var_os("MMATE_BYPASS").is_some_and(|v| v != "0" && !v.is_empty())
        || crate::harness::claude::mode::at_launch() == crate::harness::claude::mode::Mode::Off
}

/// The launcher for `tool`, which runs `<this program> <tool> <arguments>`.
fn launcher(tool: &str, me: &Path) -> (String, String) {
    #[cfg(windows)]
    {
        (
            format!("{tool}.cmd"),
            format!("@echo off\r\n\"{}\" {tool} %*\r\n", me.display()),
        )
    }
    #[cfg(not(windows))]
    {
        (
            tool.to_string(),
            format!("#!/bin/sh\nexec \"{}\" {tool} \"$@\"\n", me.display()),
        )
    }
}

/// Writes the launcher for `tool` and returns where it is.
pub fn add_shim(tool: &str) -> Result<PathBuf, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let (file, text) = launcher(tool, &me);
    let dir = shim_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(file);
    std::fs::write(&path, text).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    Ok(path)
}

pub fn remove_shim(tool: &str) -> Result<String, String> {
    let mut removed = false;
    for file in candidates(tool).into_iter().chain([format!("{tool}.cmd")]) {
        let path = shim_dir().join(file);
        if path.is_file() {
            std::fs::remove_file(&path).map_err(|e| e.to_string())?;
            removed = true;
        }
    }
    Ok(if removed {
        "shim removed".into()
    } else {
        "no shim".into()
    })
}

/// Whether the shim folder comes before the real tool on the PATH, so typing the name runs the shim.
pub fn shim_wins(tool: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let shims = shim_dir().canonicalize().ok();
    for dir in std::env::split_paths(&path) {
        if shims.is_some() && dir.canonicalize().ok() == shims {
            return true;
        }
        if candidates(tool).iter().any(|f| dir.join(f).is_file()) {
            return false;
        }
    }
    false
}

/// What every harness launcher needs: the real tool, and, unless bypassed, the config and the URL of the
/// shared router (started when it is down, with this session registered so it outlives the tool).
/// Never returns on failure: the tool is not started on a silent fallback.
pub fn start(tool: &str) -> (PathBuf, Option<(crate::config::Config, String)>) {
    let Some(real) = find_real(tool) else {
        eprintln!(
            "mmate: {tool} is not on the PATH (set MMATE_REAL_{} to its path)",
            tool.to_uppercase()
        );
        std::process::exit(127)
    };
    if bypassed() {
        return (real, None);
    }
    let cfg =
        crate::config::Config::load(&crate::config::default_config_path()).unwrap_or_else(|e| {
            eprintln!("mmate: cannot load the config: {e}");
            std::process::exit(78)
        });
    let url = crate::harness::claude::shim::shared_router(&cfg).unwrap_or_else(|e| {
        eprintln!("mmate: {e}");
        std::process::exit(78)
    });
    crate::harness::claude::shim::register(url.trim_start_matches("http://"));
    (real, Some((cfg, url)))
}

/// Claude Code's subcommands, which take no `--model`.
const CLAUDE_SUBCOMMANDS: [&str; 9] = [
    "mcp",
    "plugin",
    "config",
    "doctor",
    "update",
    "install",
    "migrate-installer",
    "setup-token",
    "auth",
];

/// The arguments for `mmate claude`. Claude Code starts on Claude unless told otherwise, so a session
/// given no `--model` starts on `tools.claude.model` (else the default model), unless the route is
/// `claude`, which asks for Claude.
pub fn claude_args(
    cfg: &crate::config::Config,
    mode: crate::harness::claude::mode::Mode,
    mut args: Vec<OsString>,
) -> Vec<OsString> {
    let named = args
        .iter()
        .any(|a| a == "--model" || a.to_string_lossy().starts_with("--model="));
    let subcommand = args
        .first()
        .and_then(|a| a.to_str())
        .is_some_and(|a| CLAUDE_SUBCOMMANDS.contains(&a));
    if !named
        && !subcommand
        && mode == crate::harness::claude::mode::Mode::Mmate
        && let Some(m) = cfg.default_for(cfg.tools.claude.model.as_ref())
    {
        args.splice(0..0, ["--model".into(), m.into()]);
    }
    args
}

/// The command for the real tool. On Unix Rust forks and execs it (setting `arg0` to what it already is
/// does that) instead of using posix_spawn, which macOS answers with ENOENT for a script it has not run before.
pub fn command(real: &Path) -> std::process::Command {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut command = std::process::Command::new(real);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.arg0(real.as_os_str());
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::claude::mode::Mode;

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn claude_starts_on_your_model_unless_told_otherwise() {
        let cfg = crate::config::Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x" } },
                 "models": { "big": { "provider": "p", "id": "glm-5" }, "fast": { "provider": "p", "id": "glm-flash" } },
                 "tools": { "claude": { "model": "fast" } } }"#,
        )
        .unwrap();
        let run = |mode, a: &[&str]| claude_args(&cfg, mode, args(a));
        assert_eq!(
            run(Mode::Mmate, &["-p", "hi"]),
            args(&["--model", "custom/fast", "-p", "hi"])
        );
        for kept in [&["--model", "opus"][..], &["--model=big"], &["mcp", "list"]] {
            assert_eq!(run(Mode::Mmate, kept), args(kept));
        }
        // The route `claude` asks for Claude.
        assert_eq!(run(Mode::Claude, &["-p", "hi"]), args(&["-p", "hi"]));
    }
}
