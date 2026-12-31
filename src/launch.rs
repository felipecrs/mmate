//! Starting a coding harness under mmate from the command line: `mmate claude ...`, `mmate codex ...`,
//! and shims, small launchers named like the harness, in a folder you put ahead of the real harness on the PATH
//! so that typing `claude` or `codex` does the same. The shim folder is skipped when the real harness is
//! looked up, so a shim never starts itself.

use crate::config::state_dir;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Where the launchers live.
pub fn shim_dir() -> PathBuf {
    state_dir().join("shims")
}

fn candidates(name: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        let extensions = ["exe", "cmd", "bat"];
        // A config may name `opencode.cmd` outright.
        if Path::new(name)
            .extension()
            .is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
        {
            return vec![name.to_string()];
        }
        extensions.iter().map(|e| format!("{name}.{e}")).collect()
    }
    #[cfg(not(windows))]
    {
        vec![name.to_string()]
    }
}

/// The real `name` on the PATH: the first one outside the shim folder that is not this program.
/// `MMATE_REAL_<NAME>` names it outright.
pub fn find_real(name: &str) -> Option<PathBuf> {
    on_path(name).map(|path| unshim(name, path, None))
}

/// `find_real` for what mmate runs for itself: the programs it hands your logins or keys, and the `claude` and `code`
/// it checks and installs into. Answered as in the home folder, so that a project mmate was started in (the router
/// keeps that folder) cannot put its own program there, through a `mise` pin or a relative PATH entry.
pub fn find_own(name: &str) -> Option<PathBuf> {
    let home = crate::config::home();
    on_path_in(name, Some(&home), own_path(&home)).map(|path| unshim(name, path, Some(&home)))
}

/// Has `command`, a program of `find_own`'s, run from the home folder with the PATH it was found on: such a program
/// starts others by name (npm's `codex` starts `node`).
pub fn at_home(command: &mut std::process::Command) {
    let home = crate::config::home();
    if let Some(path) = own_path(&home) {
        command.env("PATH", path);
    }
    command.current_dir(home);
}

/// The PATH `find_own` searches. `mise activate` puts a project's pinned tools on the PATH as plain folders, so in
/// such a shell `mise` is asked for the home folder's PATH.
fn own_path(home: &Path) -> Option<OsString> {
    if std::env::var_os("__MISE_DIFF").is_none() {
        return std::env::var_os("PATH");
    }
    // `mise` takes hundreds of milliseconds to answer, and one `doctor` looks up and runs several programs. Not kept
    // for longer: the router lives on while your pins change.
    static LAST: Mutex<Option<(Instant, Option<OsString>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, path)) = &*last
        && at.elapsed() < Duration::from_secs(10)
    {
        return path.clone();
    }
    let ask = || {
        let mut env = std::process::Command::new(own_mise(home)?);
        env.args(["env", "--json"]).current_dir(home);
        let out = crate::process::hidden(env).output().ok()?;
        let vars: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
        vars["PATH"].as_str().map(OsString::from)
    };
    // The PATH from before the activation holds no project's tools either.
    let path = ask().or_else(|| std::env::var_os("__MISE_ORIG_PATH"));
    *last = Some((Instant::now(), path.clone()));
    path
}

/// The `mise` that mmate asks for itself. A project can pin a tool called `mise` too, so an activated shell's PATH
/// is read as it was before the activation. The activation adds `mise`'s own folder after saving that PATH and
/// records it apart; `mise x` records neither, so `mise`'s default folder comes last.
// shortcut: under `mise x` run inside a project, a pinned tool named `mise` would still be asked; telling them apart
// means decoding `__MISE_DIFF`.
fn own_mise(home: &Path) -> Option<PathBuf> {
    let var = std::env::var_os;
    let added = var("__MISE_ACTIVATE_DIR").map(PathBuf::from);
    let path = var("__MISE_ORIG_PATH")
        .or_else(|| var("PATH"))
        .unwrap_or_default();
    let dirs = added
        .into_iter()
        .chain(std::env::split_paths(&path))
        .chain([home.join(".local").join("bin")]);
    on_path_in("mise", Some(home), std::env::join_paths(dirs).ok())
}

/// `find_own` for a `command` that may also be a path, taken from the home folder. One that is not found gives a
/// path there, never a name the system would look up in this folder.
pub fn own_program(command: &str) -> PathBuf {
    let is_name = Path::new(command).components().nth(1).is_none();
    is_name
        .then(|| find_own(command))
        .flatten()
        .unwrap_or_else(|| crate::config::home().join(command))
}

/// Like `find_real`, but never asks a version manager what is behind its shim, so it starts no process.
pub fn on_path(name: &str) -> Option<PathBuf> {
    on_path_from(name, None)
}

/// `on_path` as it would answer in the folder `from`, else in this one.
fn on_path_from(name: &str, from: Option<&Path>) -> Option<PathBuf> {
    on_path_in(name, from, std::env::var_os("PATH"))
}

fn on_path_in(name: &str, from: Option<&Path>, search: Option<OsString>) -> Option<PathBuf> {
    let at = |path: PathBuf| match from {
        Some(from) => from.join(path),
        None => path,
    };
    if let Some(p) = std::env::var_os(format!("MMATE_REAL_{}", name.to_uppercase())) {
        return Some(at(PathBuf::from(p)));
    }
    let me = std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok());
    let shims = shim_dir().canonicalize().ok();
    for dir in std::env::split_paths(&search?).map(at) {
        if shims.is_some() && dir.canonicalize().ok() == shims {
            continue;
        }
        for file in candidates(name) {
            let path = dir.join(file);
            // Nor is the PATH shim of another state folder: each would start the other without end.
            if path.is_file() && path.canonicalize().ok() != me && shim_forwards_to(&path).is_none()
            {
                return Some(path);
            }
        }
    }
    None
}

/// The program behind a version manager's shim (mise, asdf and the like keep their shims in a folder called `shims`).
/// A shim is a console program that starts another one: from a process with no console, that second program opens a
/// window of its own (`mise.exe` flashing up each time the router reads opencode). `mise which` names the real file.
fn unshim(name: &str, path: PathBuf, from: Option<&Path>) -> PathBuf {
    let in_shims = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|d| d == "shims");
    if !in_shims {
        return path;
    }
    // Looked up by hand: Windows would search a relative PATH entry from this folder, whatever the child's is.
    let Some(mise) = from.map_or_else(|| on_path("mise"), own_mise) else {
        return path;
    };
    let mut which = std::process::Command::new(mise);
    which.args(["which", name]);
    if let Some(from) = from {
        which.current_dir(from);
    }
    match crate::process::hidden(which).output() {
        Ok(out) if out.status.success() => {
            let real = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            if real.is_file() { real } else { path }
        }
        _ => path,
    }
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
pub const SHIM_TOOLS: [&str; 4] = ["claude", "codex", "copilot", "agy"];

/// Where the launcher for `harness` is. On Windows it is a program: Git Bash and a program that starts `claude` pass
/// over a `.cmd`, and cmd.exe reads a `.cmd`'s arguments as batch text (ADR 0042).
pub fn shim_path(harness: &str) -> PathBuf {
    shim_dir().join(format!("{harness}{}", std::env::consts::EXE_SUFFIX))
}

/// The launcher an older mmate wrote on Windows.
fn batch_shim(harness: &str) -> PathBuf {
    shim_dir().join(format!("{harness}.cmd"))
}

/// What the file beside a PATH shim on Windows starts with, before the path of the mmate the shim forwards to. A `.real`
/// file beside it is what makes this program run as a shim.
const PATH_SHIM: &str = "mmate path shim\n";

/// The mmate the PATH shim `exe` forwards to; `None` when it is not one.
pub fn shim_forwards_to(exe: &Path) -> Option<PathBuf> {
    use std::io::Read;
    // Beside Desktop's shim that file is Claude Code itself, hundreds of MB: only its start is read.
    let mut text = String::new();
    std::fs::File::open(crate::harness::claude::shim::original_of(exe))
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    Some(PathBuf::from(text.strip_prefix(PATH_SHIM)?.trim_end()))
}

/// A copy of this program, which forwards to the installed mmate, so an upgrade needs no new shim.
#[cfg(windows)]
fn write_launcher(path: &Path, harness: &str) -> std::io::Result<()> {
    use crate::harness::claude::shim;
    let me = std::env::current_exe()?;
    let installed = crate::process::stable(me.clone());
    std::fs::write(
        shim::original_of(path),
        format!("{PATH_SHIM}{}\n", installed.display()),
    )?;
    let staged = path.with_extension("new");
    std::fs::copy(me, &staged)?;
    // A session may be running the shim.
    shim::replace(&staged, path)?;
    shim::sweep_asides(path);
    let _ = std::fs::remove_file(batch_shim(harness));
    Ok(())
}

#[cfg(not(windows))]
fn write_launcher(path: &Path, harness: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let me = crate::process::stable(std::env::current_exe()?);
    // `--`, or `mmate claude` takes a first `--` of the caller's for its own.
    let script = format!("#!/bin/sh\nexec \"{}\" {harness} -- \"$@\"\n", me.display());
    std::fs::write(path, script)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// Writes the launcher for `harness` and returns where it is.
fn add_shim(harness: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(shim_dir()).map_err(|e| e.to_string())?;
    let path = shim_path(harness);
    write_launcher(&path, harness).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Removes a launcher and the file beside it.
fn remove_shim(path: &Path) -> std::io::Result<()> {
    use crate::harness::claude::shim;
    // Windows lets a running program be renamed, not removed (ADR 0006).
    std::fs::remove_file(path).or_else(|e| {
        if cfg!(windows) {
            std::fs::rename(path, shim::aside(path))
        } else {
            Err(e)
        }
    })?;
    shim::sweep_asides(path);
    let _ = std::fs::remove_file(shim::original_of(path));
    Ok(())
}

/// The shims `install shims` writes: one for each harness on the PATH that has none yet.
pub fn missing_shims() -> Vec<&'static str> {
    SHIM_TOOLS
        .into_iter()
        .filter(|t| on_path(t).is_some() && !shim_path(t).is_file())
        .collect()
}

/// PATH shims, so typing `claude`, `codex`, `copilot` or `agy` runs it under mmate.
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
                result: Err("none of claude, codex, copilot and agy is on the PATH".into()),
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
            .flat_map(|t| [shim_path(t), batch_shim(t)])
            .filter(|p| p.is_file())
            .map(|p| crate::harness::Outcome {
                target: p.display().to_string(),
                result: remove_shim(&p)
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
                if !shim_path(t).is_file() && batch_shim(t).is_file() {
                    Check::fail(format!(
                        "the {t} shim is from an older mmate: Git Bash and programs run {t} without mmate. Fix: mmate install shims"
                    ))
                } else if !shim_path(t).is_file() {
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
    // `agy`'s native route is its own Google sign-in, which needs nothing from mmate: it runs as it is.
    if bypassed(harness)
        || harness == "agy" && crate::mode::at_launch(harness) == crate::mode::Mode::Native
    {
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
// Not `agents`: it takes a `--model` of its own, and one in front of it was accepted before.
const CLAUDE_SUBCOMMANDS: [&str; 30] = [
    "accept-program",
    "attach",
    "auth",
    "auto-mode",
    "config",
    "daemon",
    "doctor",
    "gateway",
    "import",
    "install",
    "kill",
    "logs",
    "mcp",
    "migrate-installer",
    "plugin",
    "plugins",
    "project",
    "purge",
    "rc",
    "remote-control",
    "respawn",
    "rm",
    "self-hosted-agent-proxy",
    "self-hosted-runner",
    "setup-token",
    "stop",
    "ultrareview",
    "update",
    "upgrade",
    "workspace-trust",
];

/// Read as subcommands only as the first argument: with an option in front, `stop abc` is a prompt and
/// `remote-control` refuses to start (2.1.358; `daemon` minds only `--settings`, and `respawn --all` neither).
const FIRST_ONLY: [&str; 11] = [
    "attach",
    "daemon",
    "kill",
    "logs",
    "rc",
    "remote-control",
    "respawn",
    "rm",
    "self-hosted-agent-proxy",
    "self-hosted-runner",
    "stop",
];

/// The commands about background sessions, which ask no model: the only ones `mmate run` takes with no profile.
pub const BACKGROUND: [&str; 4] = ["stop", "kill", "logs", "rm"];

/// Whether Claude Code does `args` without asking a model (2.1.358, each run against a stand-in), so where it would ask
/// one does not matter. A command not listed counts as one that does: `auth login` opens a browser and was not run.
pub fn asks_no_model(args: &[OsString]) -> bool {
    const AUTH: &str = " --help -h help logout status ";
    const MCP: &str = " --help -h add add-from-claude-desktop add-json get help list login logout remove reset-project-choices ";
    const PLUGIN: &str = " --help -h autoremove configure disable enable help i init install list marketplace new prune remove restore-set-aside tag uninstall update validate ";
    let word = |i: usize| args.get(i).and_then(|a| a.to_str()).unwrap_or_default();
    let listed = |list: &str| word(1).is_empty() || list.split(' ').any(|w| w == word(1));
    // `--bg` starts a session in the background, whatever stands in front of it.
    if args.iter().any(|a| a == "--bg" || a == "--background") {
        return false;
    }
    // A flag that only prints, also behind the `--model` that `mmate claude` puts first.
    let flag = word(if word(0) == "--model" { 2 } else { 0 });
    matches!(flag, "--version" | "-v" | "--help" | "-h")
        || match word(0) {
            "update" | "upgrade" => true,
            "auth" => listed(AUTH),
            "mcp" => listed(MCP),
            "plugin" | "plugins" => listed(PLUGIN),
            first => BACKGROUND.contains(&first),
        }
}

/// The subcommand `args` start with that nothing may be put in front of.
pub fn first_only(args: &[OsString]) -> Option<&'static str> {
    let first = args.first()?.to_str()?;
    FIRST_ONLY.into_iter().find(|sub| *sub == first)
}

fn names_model<'a>(args: impl IntoIterator<Item = &'a OsString>) -> bool {
    args.into_iter()
        .any(|a| a == "--model" || a.to_string_lossy().starts_with("--model="))
}

fn is_subcommand(args: &[OsString]) -> bool {
    args.first()
        .and_then(|a| a.to_str())
        .is_some_and(|a| CLAUDE_SUBCOMMANDS.contains(&a))
}

/// Whether Claude Code would take `args` for a session, which alone has a `/model`. In front of a subcommand
/// `--settings` breaks it: `remote-control` refuses to start and `stop` is read as a prompt (2.1.358). A bare word
/// first may be a subcommand this list does not know yet. `--desktop` refuses every other flag, and
/// `--initialize-fields=settings` refuses `--settings`.
pub(crate) fn opens_session(args: &[OsString]) -> bool {
    let elsewhere = |a: &OsString| {
        a.to_str().is_some_and(|a| {
            matches!(a, "--desktop" | "agents")
                || a.starts_with("--initialize-fields")
                || CLAUDE_SUBCOMMANDS.contains(&a)
        })
    };
    !args.iter().take_while(|a| *a != "--").any(elsewhere)
        && args
            .first()
            .and_then(|a| a.to_str())
            .is_none_or(|a| a.starts_with(['-', '/']) || a.contains(char::is_whitespace))
}

/// The arguments for `mmate run`: `--model` with the profile's model (unless its `args` or yours name one), then its
/// `args`, then yours. A subcommand that must come first gets neither.
pub fn profile_args(profile: &crate::config::Profile, args: Vec<OsString>) -> Vec<OsString> {
    if first_only(&args).is_some() {
        return args;
    }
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

/// The program, and its script, that a `.cmd` npm wrote (cmd-shim) runs; `None` for any other file.
#[cfg(windows)]
fn behind_npm_cmd(cmd: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    if !cmd.extension()?.eq_ignore_ascii_case("cmd") {
        return None;
    }
    let text = std::fs::read_to_string(cmd).ok()?;
    // A shebang that sets variables or gives node flags is not read: such a `.cmd` starts as it is.
    if text.lines().any(|line| line.starts_with("@SET ")) {
        return None;
    }
    // The last line is `"%dp0%\…\x.exe" %*`, or `… & "%_prog%"  "%dp0%\…\x.js" %*`.
    let line = text.trim_end().lines().next_back()?;
    let (run, target) = line
        .strip_suffix("%*")?
        .trim_end()
        .strip_suffix('"')?
        .rsplit_once("\"%dp0%\\")?;
    let dir = cmd.parent()?;
    let target = dir.join(target);
    if !target.is_file() {
        return None;
    }
    let run = run.trim_end();
    if run.is_empty() {
        let exe = target.extension()?.eq_ignore_ascii_case("exe");
        return exe.then_some((target, None));
    }
    if !run.ends_with("\"%_prog%\"") || !text.contains("SET \"_prog=node\"") {
        return None;
    }
    let beside = dir.join("node.exe");
    let node = if beside.is_file() {
        beside
    } else {
        // cmd.exe may find a `node.cmd` first, which only it can run.
        on_path("node").filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))?
    };
    Some((node, Some(target)))
}

/// The command for the real harness. On Unix Rust forks and execs it (setting `arg0` to what it already is
/// does that) instead of using posix_spawn, which macOS answers with ENOENT for a script it has not run before.
/// On Windows npm installs a harness as a `.cmd`, which cannot be handed a line break: what it runs is started.
pub fn command(real: &Path) -> std::process::Command {
    #[cfg(windows)]
    if let Some((program, script)) = behind_npm_cmd(real) {
        let mut command = std::process::Command::new(program);
        command.args(script);
        return command;
    }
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
        assert_eq!(out(&["stop", "1f"]), args(&["stop", "1f"]));
    }

    #[test]
    fn a_program_of_mmates_own_is_never_left_for_this_folder_to_supply() {
        let home = crate::config::home();
        for command in ["tools/opencode", "mmate-no-such-program"] {
            assert_eq!(own_program(command), home.join(command));
        }
        // A config may name `opencode.cmd` outright, which must not become `opencode.cmd.exe`.
        assert_eq!(candidates("opencode.cmd"), ["opencode.cmd"]);
    }

    fn args(a: &[&str]) -> Vec<OsString> {
        a.iter().map(OsString::from).collect()
    }

    /// The `.cmd` files as npm 12.2.3 writes them, for a script and for a program.
    #[cfg(windows)]
    #[test]
    fn what_an_npm_cmd_runs_is_found() {
        let dir = std::env::temp_dir().join(format!("mmate-npm-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        for file in [r"bin\x.js", r"bin\x.exe", "node.exe"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        let behind = |name: &str, body: &str| {
            let head = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n";
            let path = dir.join(name);
            std::fs::write(&path, format!("{head}{body}\r\n")).unwrap();
            behind_npm_cmd(&path)
        };
        let script = |prog: &str, flags: &str| {
            format!(
                "\r\nIF EXIST \"%dp0%\\{prog}.exe\" (\r\n  SET \"_prog=%dp0%\\{prog}.exe\"\r\n) ELSE (\r\n  SET \"_prog={prog}\"\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & set PATHEXT=%PATHEXT:;.JS;=;% & \"%_prog%\" {flags} \"%dp0%\\bin\\x.js\" %*"
            )
        };
        assert_eq!(
            behind("x.cmd", &script("node", "")),
            Some((dir.join("node.exe"), Some(dir.join(r"bin\x.js"))))
        );
        assert_eq!(
            behind("x.cmd", "\"%dp0%\\bin\\x.exe\"   %*"),
            Some((dir.join(r"bin\x.exe"), None))
        );
        // What says more than which file to run is left to cmd.exe.
        for body in [
            script("node", "--no-warnings"),
            format!("@SET FOO=1\r\n{}", script("node", "")),
            script("bash", ""),
            "\"%dp0%\\bin\\x.js\"   %*".into(),
            "\"%dp0%\\bin\\gone.exe\"   %*".into(),
            "\"C:\\x\\mmate.exe\" claude %*".into(),
        ] {
            assert_eq!(behind("x.cmd", &body), None, "{body}");
        }
        assert_eq!(behind("x.bat", "\"%dp0%\\bin\\x.exe\"   %*"), None);
        std::fs::remove_dir_all(dir).unwrap();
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
    fn a_command_that_asks_no_model_is_told_apart() {
        let args = |a: &str| a.split(' ').map(OsString::from).collect::<Vec<_>>();
        for a in [
            "--version",
            "-h",
            "--model m --version",
            "auth status",
            "auth logout",
            "mcp list",
            "mcp",
            "plugin marketplace list",
            "update",
            "stop abc",
        ] {
            assert!(asks_no_model(&args(a)), "{a}");
        }
        for a in [
            "-p hi",
            "--model m stop",
            "auth login",
            "mcp serve",
            "mcp --debug serve",
            "plugin eval",
            "plugin test",
            "doctor",
            "remote-control",
            "agents",
            "-p --version",
            "plugin details p@m",
            "--version --bg hi",
            "mcp list --background",
        ] {
            assert!(!asks_no_model(&args(a)), "{a}");
        }
        assert!(!asks_no_model(&[]));
    }

    #[test]
    fn a_session_is_told_from_a_subcommand() {
        for a in [
            &[][..],
            &["-p", "hi"],
            &["fix the bug"],
            &["/init"],
            &["--", "stop"],
        ] {
            assert!(opens_session(&args(a)), "{a:?}");
        }
        for a in [
            &["remote-control"][..],
            &["stop", "1f"],
            &["a-new-one"],
            &["--debug", "logs", "1f"],
            &["--debug", "agents"],
            &["--desktop"],
            &["--initialize-fields=settings"],
            &["--setting-sources", "user", "workspace-trust", "--json"],
        ] {
            assert!(!opens_session(&args(a)), "{a:?}");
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
