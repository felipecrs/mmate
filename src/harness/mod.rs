//! The tools the router serves (the code calls each a harness). Each brings its own way to be pointed at the router,
//! its own settings (`tools.<name>` in the config) and its own front API; providers and models
//! are shared. A new harness is a module here that implements `Harness`, a section in
//! `config::Tools`, and a front for its API in `router`.

pub mod claude;
pub mod codex;
pub mod copilot;
pub mod plugin;
pub mod vscode;

use crate::config::Config;
use std::path::Path;

/// One line of `doctor`.
pub struct Check {
    pub ok: bool,
    pub text: String,
}

/// What `install` or `uninstall` did to one target (a binary, a settings file).
pub struct Outcome {
    pub target: String,
    pub result: Result<String, String>,
}

pub trait Harness {
    fn name(&self) -> &'static str;
    /// Points the harness at the router. `target` overrides what is looked up automatically.
    fn install(&self, target: Option<&Path>) -> Vec<Outcome>;
    fn uninstall(&self, target: Option<&Path>) -> Vec<Outcome>;
    /// Everything that can silently stop the harness from reaching the router.
    fn doctor(&self, cfg: Option<&Config>) -> Vec<Check>;
}

pub fn all() -> Vec<Box<dyn Harness>> {
    vec![
        Box::new(claude::Claude),
        Box::new(codex::Codex),
        Box::new(copilot::Copilot),
        Box::new(plugin::ClaudePlugin),
        Box::new(vscode::VsCode),
    ]
}

pub fn named(name: &str) -> Option<Box<dyn Harness>> {
    all().into_iter().find(|h| h.name() == name)
}
