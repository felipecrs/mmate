//! The shim is this same binary installed where Claude Desktop keeps Claude Code. Desktop only
//! launches Mach-O files, so it cannot be a script. It starts the router when it is down, points
//! Claude Code at it, swaps an aliased model for the real one and then execs the original binary.

use crate::config::{Config, default_config_path, home};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

/// Variables this setup relies on: `doctor` looks for them in Claude Code, so a release that drops one is noticed.
pub const ENV_NAMES: [&str; 4] = [
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
];

pub const MARKER: &str = "modmate claude shim";

pub struct Rewrite {
    pub args: Vec<OsString>,
    /// Context window of the replacement model, when the config knows it.
    pub context: Option<u64>,
    /// An aliased model was swapped in.
    pub replaced: bool,
}

/// Replaces `--model <picker entry>` or `--model=<picker entry>` with the handle it stands for.
/// Claude Code then sees a model id it does not recognize, so it uses the window we give it and
/// skips Claude-only request fields.
pub fn rewrite_model_args(args: &[OsString], cfg: &Config) -> Rewrite {
    let mut out = Vec::with_capacity(args.len());
    let mut context = None;
    let mut any = false;
    let mut pending = false;
    for arg in args {
        let text = arg.to_str();
        let value = if pending {
            text
        } else {
            text.and_then(|t| t.strip_prefix("--model="))
        };
        let replaced = value
            .filter(|v| cfg.harnesses.claude.picker.contains_key(*v) || cfg.models.contains_key(*v))
            .and_then(|v| {
                cfg.resolve(
                    cfg.harnesses
                        .claude
                        .picker
                        .get(v)
                        .map(String::as_str)
                        .unwrap_or(v),
                )
            });
        match (replaced, pending) {
            (Some(r), true) => {
                context = r.model.context;
                any = true;
                out.push(OsString::from(r.handle));
            }
            (Some(r), false) => {
                context = r.model.context;
                any = true;
                out.push(OsString::from(format!("--model={}", r.handle)));
            }
            (None, _) => out.push(arg.clone()),
        }
        pending = !pending && text == Some("--model");
    }
    Rewrite {
        args: out,
        context,
        replaced: any,
    }
}

/// Adds the classifier PreToolUse hook to the `--settings` JSON Desktop passes (or appends one).
pub fn inject_hook(args: Vec<OsString>, exe: &Path) -> Vec<OsString> {
    let command = format!(
        "'{}' --modmate-hook",
        exe.display().to_string().replace('\'', "'\\''")
    );
    let hook = serde_json::json!({ "matcher": "", "hooks": [{ "type": "command", "command": command, "timeout": 60 }] });
    let mut out = args;
    let at = out.iter().position(|a| a == "--settings");
    let existing = at
        .and_then(|i| out.get(i + 1))
        .and_then(|v| v.to_str())
        .map(str::to_string);
    let mut settings = match existing.as_deref() {
        None => serde_json::json!({}),
        Some(v) if v.trim_start().starts_with('{') => serde_json::from_str(v).unwrap_or_default(),
        Some(path) => std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default(),
    };
    let hooks = &mut settings["hooks"];
    if !hooks.is_object() {
        *hooks = serde_json::json!({});
    }
    let list = &mut hooks["PreToolUse"];
    if !list.is_array() {
        *list = serde_json::json!([]);
    }
    list.as_array_mut().expect("array").push(hook);
    let value = OsString::from(settings.to_string());
    match at {
        Some(i) if i + 1 < out.len() => out[i + 1] = value,
        _ => out.extend([OsString::from("--settings"), value]),
    }
    out
}

static CHILD: AtomicI32 = AtomicI32::new(0);

extern "C" fn forward_signal(sig: libc::c_int) {
    let child = CHILD.load(Ordering::SeqCst);
    if child > 0 {
        // SAFETY: kill is async-signal-safe.
        unsafe { libc::kill(child, sig) };
    }
}

/// Serves a router of its own on a free loopback port for as long as Claude Code runs, like a
/// wrapper does: nothing outlives the session, so nothing can be stale, shared or left behind.
/// Returns the router's URL, or `None` to run plain Claude Code.
fn start_router(cfg: &Config) -> Option<String> {
    let mut cfg = cfg.clone();
    cfg.listen = crate::config::Listen {
        host: "127.0.0.1".into(),
        port: 0,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async {
            match crate::router::spawn(cfg).await {
                Ok((addr, handle)) => {
                    let _ = tx.send(addr);
                    let _ = handle.await;
                }
                Err(_) => drop(tx),
            }
        });
    });
    rx.recv_timeout(Duration::from_secs(5))
        .ok()
        .map(|addr| format!("http://{addr}"))
}

fn refuse(reason: &str) -> ! {
    eprintln!(
        "{MARKER}: {reason}. Fix it (`modmate doctor`), or bypass the router on purpose with `modmate mode off` or MODMATE_MODE=off."
    );
    std::process::exit(78)
}

/// Never returns: it runs the original Claude Code under its own router and exits with its status.
/// A missing binary exits 127, a config or router that cannot start exits 78.
pub fn run(args: Vec<OsString>) -> ! {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(&args[0]));
    let real = PathBuf::from(format!("{}.real", exe.display()));
    let mut command = Command::new(&real);
    command.arg0(&args[0]);
    let mut rest: Vec<OsString> = args[1..].to_vec();

    // Predictable: `off` is the one way to run plain Claude Code. A broken config or router stops the
    // launch with the reason, never a silent run on the Claude subscription.
    if crate::harness::claude::mode::at_launch() != crate::harness::claude::mode::Mode::Off {
        let cfg = Config::load(&default_config_path())
            .unwrap_or_else(|e| refuse(&format!("cannot load the config: {e}")));
        let Some(url) = start_router(&cfg) else {
            refuse("the router did not start")
        };
        command
            .env("ANTHROPIC_BASE_URL", &url)
            .env("MODMATE_URL", &url);
        if let Some(delegate) = &cfg.harnesses.claude.delegate {
            // The user's own setting wins.
            for (alias, id) in super::settings::DELEGATE_IDS {
                let name = format!("ANTHROPIC_DEFAULT_{}_MODEL", alias.to_uppercase());
                if delegate.get(alias).is_some() && std::env::var_os(&name).is_none() {
                    command.env(name, id);
                }
            }
        }
        let rewrite = rewrite_model_args(&rest, &cfg);
        rest = rewrite.args;
        if rewrite.replaced && cfg.harnesses.claude.classifier.is_some() {
            rest = inject_hook(rest, &exe);
        }
        if let Some(context) = rewrite.context {
            command.env("CLAUDE_CODE_MAX_CONTEXT_TOKENS", context.to_string());
        }
    }

    let mut child = match command.args(rest).spawn() {
        Ok(c) => c,
        Err(error) => {
            eprintln!("{MARKER}: cannot start {}: {error}", real.display());
            std::process::exit(127)
        }
    };
    CHILD.store(child.id() as i32, Ordering::SeqCst);
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT] {
        // SAFETY: the handler only calls kill.
        unsafe {
            libc::signal(
                sig,
                forward_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
            )
        };
    }
    let status = loop {
        match child.wait() {
            Ok(s) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => std::process::exit(1),
        }
    };
    use std::os::unix::process::ExitStatusExt;
    std::process::exit(
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
    )
}

pub fn find_binaries() -> Vec<PathBuf> {
    let root = home().join("Library/Application Support/Claude/claude-code");
    let dirs = |p: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(p)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut found: Vec<PathBuf> = dirs(&root)
        .iter()
        .flat_map(|version| dirs(version))
        .map(|hash| hash.join("claude.app/Contents/MacOS/claude"))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found
}

/// The shim is a few MB; Claude Code itself is hundreds, so never read that.
pub fn is_shim(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.len() < 64 * 1024 * 1024
        && std::fs::read(path)
            .map(|bytes| bytes.windows(MARKER.len()).any(|w| w == MARKER.as_bytes()))
            .unwrap_or(false)
}

pub fn install(binary: &Path) -> Result<&'static str, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let real = PathBuf::from(format!("{}.real", binary.display()));
    let already = is_shim(binary);
    if !already {
        std::fs::rename(binary, &real)
            .map_err(|e| format!("cannot move {}: {e}", binary.display()))?;
    }
    // Replace by rename, never in place: running sessions keep the old file mapped.
    let staged = PathBuf::from(format!("{}.new", binary.display()));
    std::fs::copy(&me, &staged).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| e.to_string())?;
    let signed = Command::new("codesign")
        .args(["--force", "-s", "-"])
        .arg(&staged)
        .output();
    if !matches!(signed, Ok(ref o) if o.status.success()) {
        return Err("codesign failed".into());
    }
    std::fs::rename(&staged, binary).map_err(|e| e.to_string())?;
    Ok(if already { "updated" } else { "installed" })
}

pub fn uninstall(binary: &Path) -> Result<&'static str, String> {
    if !is_shim(binary) {
        return Ok("not installed");
    }
    let real = PathBuf::from(format!("{}.real", binary.display()));
    std::fs::rename(&real, binary).map_err(|e| e.to_string())?;
    Ok("restored")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::parse(r#"{"providers":{"g":{"format":"anthropic","baseUrl":"http://x"}},
            "models":{"glm":{"provider":"g","id":"vendor/glm","context":256000},"flash":{"provider":"g","id":"vendor/flash"}},
            "harnesses":{"claude":{"picker":{"claude-haiku-4-5-20251001":"glm","claude-fable-5-1":"flash"}}}}"#)
            .unwrap()
    }

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_hook_is_merged_into_existing_inline_settings() {
        let args = os(&["--settings", r#"{"deniedMcpServers":[1]}"#, "-p"]);
        let out = inject_hook(args, Path::new("/a b/claude"));
        assert_eq!(out[2], OsString::from("-p"));
        let v: serde_json::Value = serde_json::from_str(out[1].to_str().unwrap()).unwrap();
        assert_eq!(v["deniedMcpServers"][0], 1);
        assert_eq!(
            v["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            "'/a b/claude' --modmate-hook"
        );
    }

    #[test]
    fn the_hook_adds_settings_when_there_are_none() {
        let out = inject_hook(os(&["-p"]), Path::new("/x/claude"));
        assert_eq!(out[1], OsString::from("--settings"));
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn rewrites_the_equals_form() {
        let r = rewrite_model_args(
            &os(&["--effort=low", "--model=claude-haiku-4-5-20251001", "-p"]),
            &cfg(),
        );
        assert_eq!(r.args, os(&["--effort=low", "--model=glm", "-p"]));
        assert_eq!(r.context, Some(256000));
    }

    #[test]
    fn rewrites_the_separate_form() {
        let r = rewrite_model_args(&os(&["--model", "claude-haiku-4-5-20251001", "x"]), &cfg());
        assert_eq!(r.args, os(&["--model", "glm", "x"]));
    }

    #[test]
    fn leaves_other_models_and_values_alone() {
        let args = os(&[
            "--model=claude-sonnet-5-5",
            "--append-system-prompt",
            "claude-fable-5-1",
        ]);
        let r = rewrite_model_args(&args, &cfg());
        assert_eq!(r.args, args);
        assert_eq!(r.context, None);
    }

    #[test]
    fn a_model_without_context_sets_none() {
        let r = rewrite_model_args(&os(&["--model=claude-fable-5-1"]), &cfg());
        assert_eq!(r.args, os(&["--model=flash"]));
        assert_eq!(r.context, None);
    }
}
