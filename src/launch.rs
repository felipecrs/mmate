//! Starting a coding harness under mmate from the command line: `mmate claude ...`, `mmate codex ...`,
//! and shims, small launchers named like the harness, in a folder you put ahead of the real harness on the PATH
//! so that typing `claude` or `codex` does the same. The shim folder is skipped when the real harness is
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
    on_path(name).map(|path| unshim(name, path))
}

/// Like `find_real`, but never asks a version manager what is behind its shim, so it starts no process.
pub fn on_path(name: &str) -> Option<PathBuf> {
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
                return Some(path);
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

/// Whether the harness should run without mmate: `MMATE_BYPASS=1`, or its mode is `off`.
pub fn bypassed(harness: &str) -> bool {
    bypass_env() || crate::mode::at_launch(harness) == crate::mode::Mode::Off
}

/// Whether this environment leaves mmate out on purpose: `MMATE_BYPASS`, or `MMATE_MODE=off`.
pub fn bypass_env() -> bool {
    use crate::mode::Mode;
    std::env::var_os("MMATE_BYPASS").is_some_and(|v| v != "0" && !v.is_empty())
        || std::env::var("MMATE_MODE")
            .ok()
            .and_then(|v| Mode::parse(&v))
            == Some(Mode::Off)
}

/// The harnesses a PATH shim can stand in for.
pub const SHIM_TOOLS: [&str; 3] = ["claude", "codex", "copilot"];

/// Where the launcher for `harness` is.
pub fn shim_path(harness: &str) -> PathBuf {
    #[cfg(windows)]
    return shim_dir().join(format!("{harness}.cmd"));
    #[cfg(not(windows))]
    return shim_dir().join(harness);
}

/// The launcher for `harness`, which runs `<this program> <harness> <arguments>`.
fn launcher(harness: &str, me: &Path) -> String {
    #[cfg(windows)]
    return format!("@echo off\r\n\"{}\" {harness} %*\r\n", me.display());
    #[cfg(not(windows))]
    return format!("#!/bin/sh\nexec \"{}\" {harness} \"$@\"\n", me.display());
}

/// Writes the launcher for `harness` and returns where it is.
fn add_shim(harness: &str) -> Result<PathBuf, String> {
    let me = crate::process::stable(std::env::current_exe().map_err(|e| e.to_string())?);
    std::fs::create_dir_all(shim_dir()).map_err(|e| e.to_string())?;
    let path = shim_path(harness);
    std::fs::write(&path, launcher(harness, &me)).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// The shims `install shims` writes: one for each harness on the PATH that has none yet.
pub fn missing_shims() -> Vec<&'static str> {
    SHIM_TOOLS
        .into_iter()
        .filter(|t| on_path(t).is_some() && !shim_path(t).is_file())
        .collect()
}

/// PATH shims, so typing `claude`, `codex` or `copilot` runs it under mmate.
pub struct Shims;

impl crate::harness::Harness for Shims {
    fn name(&self) -> &'static str {
        "shims"
    }

    fn install(&self, _path: Option<&Path>) -> Vec<crate::harness::Outcome> {
        let found: Vec<&str> = SHIM_TOOLS
            .into_iter()
            .filter(|t| on_path(t).is_some())
            .collect();
        if found.is_empty() {
            return vec![crate::harness::Outcome {
                target: "shims".into(),
                result: Err("none of claude, codex and copilot is on the PATH".into()),
            }];
        }
        found
            .into_iter()
            .map(|t| crate::harness::Outcome {
                target: shim_path(t).display().to_string(),
                result: add_shim(t).map(|_| "written".into()),
            })
            .collect()
    }

    fn uninstall(&self, _path: Option<&Path>) -> Vec<crate::harness::Outcome> {
        SHIM_TOOLS
            .into_iter()
            .map(shim_path)
            .filter(|p| p.is_file())
            .map(|p| crate::harness::Outcome {
                target: p.display().to_string(),
                result: std::fs::remove_file(&p)
                    .map(|()| "removed".into())
                    .map_err(|e| e.to_string()),
            })
            .collect()
    }

    fn doctor(&self, _cfg: Option<&crate::config::Config>) -> Vec<crate::harness::Check> {
        use crate::harness::Check;
        SHIM_TOOLS
            .into_iter()
            .filter(|t| on_path(t).is_some())
            .map(|t| {
                if !shim_path(t).is_file() {
                    Check::info(format!(
                        "'mmate {t}' runs {t} under mmate; 'mmate install shims' makes plain `{t}` do the same"
                    ))
                } else if shim_wins(t) {
                    Check::ok(format!("typing `{t}` runs it under mmate"))
                } else {
                    Check::fail(format!(
                        "the {t} shim is not ahead of the real {t} on the PATH. Fix: {}",
                        path_command(&shim_dir())
                    ))
                }
            })
            .collect()
    }
}

/// The command that puts `dir` first on the PATH for good, for the shell this runs in: PowerShell,
/// cmd (through PowerShell, since `setx` truncates a long PATH), fish, zsh, bash or another POSIX shell.
pub fn path_command(dir: &Path) -> String {
    path_command_for(
        std::env::var("SHELL").ok().as_deref(),
        std::env::var_os("PROMPT").is_some(),
        dir,
    )
}

fn path_command_for(shell: Option<&str>, cmd_prompt: bool, dir: &Path) -> String {
    let name = shell
        .map(|s| {
            s.rsplit(['/', '\\'])
                .next()
                .unwrap_or(s)
                .trim_end_matches(".exe")
        })
        .unwrap_or("");
    let text = dir.display().to_string();
    // Git Bash on Windows reads `C:\x` as `/c/x`.
    let dir = match text.as_bytes() {
        [drive, b':', b'\\', ..] if !name.is_empty() => {
            format!(
                "/{}/{}",
                (*drive as char).to_ascii_lowercase(),
                text[3..].replace('\\', "/")
            )
        }
        _ => text,
    };
    match name {
        "fish" => format!("fish_add_path '{dir}'"),
        "zsh" => {
            format!("echo 'export PATH=\"{dir}:$PATH\"' >> ~/.zshrc, then open a new terminal")
        }
        "bash" => {
            format!("echo 'export PATH=\"{dir}:$PATH\"' >> ~/.bashrc, then open a new terminal")
        }
        "" if cfg!(windows) => {
            let set = format!(
                "[Environment]::SetEnvironmentVariable('Path', '{dir};' + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')"
            );
            if cmd_prompt {
                format!("powershell -NoProfile -Command \"{set}\", then open a new terminal")
            } else {
                format!("{set}, then open a new terminal")
            }
        }
        _ => format!("echo 'export PATH=\"{dir}:$PATH\"' >> ~/.profile, then log in again"),
    }
}

/// Whether the shim folder comes before the real harness on the PATH, so typing the name runs the shim.
pub fn shim_wins(harness: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let shims = shim_dir().canonicalize().ok();
    for dir in std::env::split_paths(&path) {
        if shims.is_some() && dir.canonicalize().ok() == shims {
            return true;
        }
        if candidates(harness).iter().any(|f| dir.join(f).is_file()) {
            return false;
        }
    }
    false
}

/// What every harness launcher needs: the real harness, and, unless bypassed, the config and the URL of the
/// shared router (started when it is down, with this session registered so it outlives the harness).
/// Never returns on failure: the harness is not started on a silent fallback.
pub fn start(harness: &str) -> (PathBuf, Option<(crate::config::Config, String)>) {
    let Some(real) = find_real(harness) else {
        eprintln!(
            "mmate: {harness} is not on the PATH (set MMATE_REAL_{} to its path)",
            harness.to_uppercase()
        );
        std::process::exit(127)
    };
    if bypassed(harness) {
        return (real, None);
    }
    // A harness without a native route fails with the reason, not by running on your models.
    if crate::mode::at_launch(harness) == crate::mode::Mode::Native
        && !["claude", "codex"].contains(&harness)
    {
        eprintln!(
            "mmate: {harness} has no native route yet. Run it on your models with 'mmate mode on --harness {harness}', or leave mmate out with 'mmate mode off --harness {harness}'."
        );
        std::process::exit(78)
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

fn names_model<'a>(args: impl IntoIterator<Item = &'a OsString>) -> bool {
    args.into_iter()
        .any(|a| a == "--model" || a.to_string_lossy().starts_with("--model="))
}

pub(crate) fn is_subcommand(args: &[OsString]) -> bool {
    args.first()
        .and_then(|a| a.to_str())
        .is_some_and(|a| CLAUDE_SUBCOMMANDS.contains(&a))
}

/// The arguments for `mmate run`: `--model` with the profile's model (unless its `args` or yours name one), then its
/// `args`, then yours.
pub fn profile_args(profile: &crate::config::Profile, args: Vec<OsString>) -> Vec<OsString> {
    let theirs: Vec<OsString> = profile.args.iter().map(OsString::from).collect();
    let mut out = vec![];
    if !names_model(theirs.iter().chain(&args)) && !is_subcommand(&args) {
        out.extend(["--model".into(), OsString::from(&profile.model)]);
    }
    out.extend(theirs);
    out.extend(args);
    out
}

/// The arguments for `mmate claude`. A session given no `--model` keeps Claude Code's own choice,
/// which `harnesses.claude.models` may map to your models, unless `harnesses.claude.model` names the model
/// to start on. The route `claude` asks for Claude.
pub fn claude_args(
    cfg: &crate::config::Config,
    mode: crate::mode::Mode,
    mut args: Vec<OsString>,
) -> Vec<OsString> {
    if !names_model(&args)
        && !is_subcommand(&args)
        && mode == crate::mode::Mode::On
        && let Some(m) = &cfg.harnesses.claude.model
    {
        args.splice(0..0, ["--model".into(), m.into()]);
    }
    args
}

/// The command for the real harness. On Unix Rust forks and execs it (setting `arg0` to what it already is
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
    use crate::mode::Mode;

    #[test]
    fn a_profile_puts_its_model_and_args_before_yours() {
        let profile: crate::config::Profile =
            serde_json::from_str(r#"{ "model": "u", "args": ["--yolo"] }"#).unwrap();
        let out = |a: &[&str]| profile_args(&profile, args(a));
        assert_eq!(out(&[]), args(&["--model", "u", "--yolo"]));
        assert_eq!(
            out(&["-p", "x"]),
            args(&["--model", "u", "--yolo", "-p", "x"])
        );
        assert_eq!(out(&["--model", "y"]), args(&["--yolo", "--model", "y"]));
        assert_eq!(out(&["--model=y"]), args(&["--yolo", "--model=y"]));
        assert_eq!(out(&["mcp", "list"]), args(&["--yolo", "mcp", "list"]));
    }

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_path_command_fits_the_shell() {
        let unix = Path::new("/home/me/.local/state/mmate/shims");
        assert_eq!(
            path_command_for(Some("/bin/zsh"), false, unix),
            "echo 'export PATH=\"/home/me/.local/state/mmate/shims:$PATH\"' >> ~/.zshrc, then open a new terminal"
        );
        assert!(path_command_for(Some("/usr/bin/fish"), false, unix).starts_with("fish_add_path"));
        assert!(path_command_for(Some("/bin/dash"), false, unix).contains("~/.profile"));
        let windows = Path::new(r"C:\Users\me\AppData\Local\mmate\shims");
        assert!(
            path_command_for(Some("/usr/bin/bash"), false, windows).starts_with(
                "echo 'export PATH=\"/c/Users/me/AppData/Local/mmate/shims:$PATH\"' >> ~/.bashrc"
            )
        );
        if cfg!(windows) {
            assert!(path_command_for(None, false, windows).starts_with("[Environment]::SetEnvironmentVariable('Path', 'C:\\Users\\me\\AppData\\Local\\mmate\\shims;'"));
            assert!(
                path_command_for(None, true, windows)
                    .starts_with("powershell -NoProfile -Command \"[Environment]")
            );
        }
    }

    #[test]
    fn claude_starts_on_your_model_unless_told_otherwise() {
        let cfg = crate::config::Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x" } },
                 "models": { "big": { "provider": "p", "id": "glm-5" }, "fast": { "provider": "p", "id": "glm-flash" } },
                 "harnesses": { "claude": { "model": "fast" } } }"#,
        )
        .unwrap();
        let run = |mode, a: &[&str]| claude_args(&cfg, mode, args(a));
        assert_eq!(
            run(Mode::On, &["-p", "hi"]),
            args(&["--model", "fast", "-p", "hi"])
        );
        for kept in [&["--model", "opus"][..], &["--model=big"], &["mcp", "list"]] {
            assert_eq!(run(Mode::On, kept), args(kept));
        }
        // The route `claude` asks for Claude.
        assert_eq!(run(Mode::Native, &["-p", "hi"]), args(&["-p", "hi"]));
        // Without `harnesses.claude.model`, not even `defaultModel` is put on the command line.
        let plain = crate::config::Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://x" } },
                 "models": { "big": { "provider": "p", "id": "glm-5" } }, "defaultModel": "big" }"#,
        )
        .unwrap();
        assert_eq!(
            claude_args(&plain, Mode::On, args(&["-p", "hi"])),
            args(&["-p", "hi"])
        );
    }
}
