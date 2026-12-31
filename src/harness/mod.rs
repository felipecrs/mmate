//! The harnesses the router serves. Each brings its own way to be pointed at the router,
//! its own settings (`tools.<name>` in the config) and its own front API; providers and models
//! are shared. What `install` can put in place is a `Harness`: Desktop's shim, the band, the VS Code extension
//! and the PATH shims. Codex, Copilot CLI and `agy` need nothing installed: `mmate codex`, `mmate copilot` and
//! `mmate agy` start them.

pub mod agy;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod plugin;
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
        Box::new(crate::launch::Shims),
    ]
}

pub fn named(name: &str) -> Option<Box<dyn Harness>> {
    all().into_iter().find(|h| h.name() == name)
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
