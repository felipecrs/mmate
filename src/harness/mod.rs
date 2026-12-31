//! The harnesses the router serves. Each brings its own way to be pointed at the router,
//! its own settings (`tools.<name>` in the config) and its own front API; providers and models
//! are shared. What `install` can put in place is a `Harness`: Desktop's shim, the band, the VS Code extension,
//! the shim in Anthropic's Claude Code extension,
//! the PATH shims and the Antigravity tools. Codex, Copilot CLI and `agy` need nothing installed: `mmate codex`,
//! `mmate copilot` and `mmate agy` start them.

pub mod agy;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod plugin;
pub mod subagent;
pub mod vscode;

use crate::config::Config;
use std::path::Path;

/// How one line of `doctor` reads: fine, worth knowing, or broken (with its fix in the text).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Ok,
    Info,
    Fail,
}

/// One line of `doctor`.
pub struct Check {
    pub state: State,
    pub text: String,
}

impl Check {
    pub fn ok(text: impl Into<String>) -> Check {
        Check {
            state: State::Ok,
            text: text.into(),
        }
    }
    pub fn info(text: impl Into<String>) -> Check {
        Check {
            state: State::Info,
            text: text.into(),
        }
    }
    pub fn fail(text: impl Into<String>) -> Check {
        Check {
            state: State::Fail,
            text: text.into(),
        }
    }
}

/// What `install` or `uninstall` did to one target (a binary, a settings file).
pub struct Outcome {
    pub target: String,
    pub result: Result<String, String>,
}

pub trait Harness {
    fn name(&self) -> &'static str;
    /// Points the harness at the router. `path` is what its path flag names: `--binary` a stand-in Claude
    /// Code binary replaced instead of Desktop's; `--from` and `--vsix` only where the band and the
    /// extension come from, still installed into your own `claude` and `code` (`launch::find_own`).
    fn install(&self, path: Option<&Path>) -> Vec<Outcome>;
    fn uninstall(&self, path: Option<&Path>) -> Vec<Outcome>;
    /// Everything that can silently stop the harness from reaching the router.
    fn doctor(&self, cfg: Option<&Config>) -> Vec<Check>;
}

/// Everything `install` can put in place, in the order it does it.
pub fn all() -> Vec<Box<dyn Harness>> {
    vec![
        Box::new(claude::Claude),
        Box::new(plugin::ClaudePlugin),
        Box::new(vscode::VsCode),
        Box::new(claude::extension::ClaudeVsCode),
        Box::new(crate::launch::Shims),
        Box::new(subagent::Antigravity),
    ]
}

pub fn named(name: &str) -> Option<Box<dyn Harness>> {
    all().into_iter().find(|h| h.name() == name)
}

/// Runs your own `program`, from the home folder, so that what it installs is yours and not that of the folder mmate
/// runs in. `folder` is the variable that moves its config folder (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`).
fn cli(program: &str, folder: &str, args: &[&str]) -> Result<String, String> {
    let real = crate::launch::find_own(program)
        .ok_or_else(|| format!("{program} is not on your home folder's PATH"))?;
    let mut command = std::process::Command::new(real);
    command.args(args).env("MMATE_BYPASS", "1");
    crate::launch::at_home(&mut command);
    crate::auth::pin_folder(&mut command, folder, std::env::var_os(folder));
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

/// Writes a file a harness reads when it starts: only when it changed, by rename, since sessions start at the same time.
fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(&temporary, text).map_err(|e| format!("{}: {e}", temporary.display()))?;
    std::fs::rename(&temporary, path).map_err(|e| format!("{}: {e}", path.display()))
}
