//! The shim is this same binary installed where Claude Desktop keeps Claude Code. Desktop only
//! launches Mach-O files, so it cannot be a script. It starts the router when it is down, points
//! Claude Code at it and then execs the original binary: the model ids Claude Code was given
//! reach the router unchanged, which maps them per request.

use super::window;
use crate::config::{Config, default_config_path, home, state_dir};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

/// Variables this setup relies on: `doctor` looks for them in Claude Code, so a release that drops one is noticed.
pub const ENV_NAMES: [&str; 5] = [
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
];

pub const MARKER: &str = "modmate claude shim";

/// The handle behind a `--model` argument, when the router knows it: a picker entry or a handle
/// itself. The argument is left alone, so the id Claude Code was given still reaches the router,
/// which maps it per request (and can send it to Claude instead after `mode claude`).
pub fn launch_model(args: &[OsString], cfg: &Config) -> Option<String> {
    let mut pending = false;
    for arg in args {
        let text = arg.to_str();
        let value = if pending {
            text
        } else {
            text.and_then(|t| t.strip_prefix("--model="))
        };
        if let Some(v) = value
            .filter(|v| cfg.harnesses.claude.picker.contains_key(*v) || cfg.models.contains_key(*v))
        {
            return Some(
                cfg.harnesses
                    .claude
                    .picker
                    .get(v)
                    .cloned()
                    .unwrap_or_else(|| v.to_string()),
            );
        }
        pending = !pending && text == Some("--model");
    }
    None
}

/// Where `modmate` lives, recorded by `install` so the shim can export it as `MODMATE_BIN`.
fn bin_file() -> PathBuf {
    state_dir().join("bin")
}

fn record_bin() -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(dir) = bin_file().parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(bin_file(), me.display().to_string()).map_err(|e| e.to_string())
}

pub fn recorded_bin() -> Option<PathBuf> {
    std::fs::read_to_string(bin_file())
        .ok()
        .and_then(|t| (!t.trim().is_empty()).then(|| PathBuf::from(t.trim())))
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

    // UI mods run inside Claude Code and need `modmate` without relying on PATH.
    if let Some(bin) = recorded_bin() {
        command.env("MODMATE_BIN", bin);
    }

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
        let picked = launch_model(&rest, &cfg);
        if picked.is_some() && cfg.harnesses.claude.classifier.is_some() {
            rest = inject_hook(rest, &exe);
        }
        // Claude Code sizes and compacts the session from these: the smallest window among the
        // models it can reach, so a mid-session flip never outgrows the model that answers.
        let limits = window::context_limits(&cfg, picked.as_deref());
        if let Some(boundary) = limits.auto_compact_at {
            command
                .env("CLAUDE_CODE_MAX_CONTEXT_TOKENS", boundary.to_string())
                .env("CLAUDE_CODE_AUTO_COMPACT_WINDOW", boundary.to_string());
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
    record_bin()?;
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
    fn finds_the_handle_behind_a_model_argument() {
        let c = cfg();
        assert_eq!(
            launch_model(
                &os(&["--effort=low", "--model=claude-haiku-4-5-20251001", "-p"]),
                &c
            )
            .as_deref(),
            Some("glm")
        );
        assert_eq!(
            launch_model(&os(&["--model", "claude-fable-5-1", "x"]), &c).as_deref(),
            Some("flash")
        );
        assert_eq!(
            launch_model(&os(&["--model=glm"]), &c).as_deref(),
            Some("glm")
        );
    }

    #[test]
    fn other_models_and_values_are_left_alone() {
        let c = cfg();
        assert_eq!(launch_model(&os(&["--model=claude-sonnet-5-5"]), &c), None);
        assert_eq!(
            launch_model(
                &os(&[
                    "--model=claude-sonnet-5-5",
                    "--append-system-prompt",
                    "claude-fable-5-1"
                ]),
                &c
            ),
            None
        );
    }

    #[test]
    fn install_records_the_binary_where_the_shim_reads_it() {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: runs once before any assertion reads the variable back.
            unsafe {
                std::env::set_var(
                    "MODMATE_STATE",
                    std::env::temp_dir().join(format!("modmate-shim-{}", std::process::id())),
                );
            }
        });
        let _ = std::fs::remove_file(state_dir().join("bin"));
        assert_eq!(recorded_bin(), None);
        record_bin().unwrap();
        assert_eq!(recorded_bin(), std::env::current_exe().ok());
        let _ = std::fs::remove_file(state_dir().join("bin"));
    }
}
