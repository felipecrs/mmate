//! Anthropic's Claude Code extension for VS Code runs the Claude Code it ships, never one on the PATH, so the shim takes
//! its place, as in Claude Desktop. Each extension update arrives in a new folder, so the router puts the shim in that
//! one too (ADR 0053).

use super::shim;
use crate::config::{home, state_dir};
use crate::harness::{Check, Harness, Outcome, vscode};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Anthropic's extension, which `install claude-vscode` points at the router.
pub struct ClaudeVsCode;

/// The extensions folders `install` keeps routed, one per line: the router reads it.
fn record() -> PathBuf {
    state_dir().join("claude-vscode")
}

fn recorded() -> Vec<PathBuf> {
    let text = std::fs::read_to_string(record()).unwrap_or_default();
    let lines = text.lines().filter(|l| !l.is_empty());
    lines.map(PathBuf::from).collect()
}

fn save(roots: &[PathBuf]) -> Result<(), String> {
    let written = if roots.is_empty() {
        std::fs::remove_file(record()).or_else(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(e),
        })
    } else {
        let lines: String = roots.iter().map(|r| format!("{}\n", r.display())).collect();
        std::fs::create_dir_all(state_dir()).and_then(|()| std::fs::write(record(), lines))
    };
    written.map_err(|e| format!("{}: {e}", record().display()))
}

/// The extensions folders of VS Code, Insiders and their remote servers that exist.
fn default_roots() -> Vec<PathBuf> {
    [
        ".vscode",
        ".vscode-insiders",
        ".vscode-server",
        ".vscode-server-insiders",
    ]
    .into_iter()
    .map(|d| home().join(d).join("extensions"))
    .filter(|d| d.is_dir())
    .collect()
}

/// The Claude Code of each version of the extension in `root`: VS Code keeps the old folder until it restarts. It
/// unpacks into a `.<uuid>` folder and renames that, so a folder of this name is complete.
fn binaries(root: &Path) -> Vec<PathBuf> {
    let name = if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    };
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let folder = e.file_name();
            folder
                .to_str()
                .is_some_and(|n| n.starts_with("anthropic.claude-code-"))
        })
        .map(|e| e.path().join("resources").join("native-binary").join(name))
        // Only the kept original: a swap that stopped half way, which `install` puts right.
        .filter(|b| b.is_file() || shim::original_of(b).is_file())
        .collect()
}

/// One spelling of a folder, however it was written.
fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.into())
}

fn label(binary: &Path) -> String {
    let version = binary
        .ancestors()
        .filter_map(|a| a.file_name()?.to_str())
        .find_map(|n| n.strip_prefix("anthropic.claude-code-"))
        .and_then(|rest| rest.split('-').next())
        .unwrap_or_default();
    format!("VS Code's Claude Code extension {version}")
}

/// Held while binaries are replaced: two at once would put the shim where the original is kept.
fn lock() -> Result<std::fs::File, String> {
    let path = state_dir().join("claude-vscode.lock");
    let open = || -> std::io::Result<std::fs::File> {
        std::fs::create_dir_all(state_dir())?;
        let mut options = std::fs::OpenOptions::new();
        let file = options
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        file.lock()?;
        Ok(file)
    };
    open().map_err(|e| format!("{}: {e}", path.display()))
}

/// Puts the shim in each version of the extension a recorded folder gained. `later` holds the ones that could not be
/// done and when to try each again, and is returned.
fn repair(mut later: HashMap<PathBuf, Instant>) -> HashMap<PathBuf, Instant> {
    if !record().is_file() {
        return later;
    }
    let Ok(_held) = lock() else { return later };
    // Read under the lock: `uninstall` forgets a folder before it restores its binaries.
    let unrouted = recorded()
        .into_iter()
        .flat_map(|r| binaries(&r))
        .filter(|b| !shim::routes(b));
    for binary in unrouted {
        if later.get(&binary).is_some_and(|at| Instant::now() < *at) {
            continue;
        }
        match shim::install(&binary, true) {
            Ok(_) => eprintln!("mmate: put the shim in {}", binary.display()),
            Err(e) => {
                eprintln!("mmate: cannot put the shim in {}: {e}", binary.display());
                // A failure can copy the whole shim each time: this one is tried much later.
                later.insert(binary, Instant::now() + Duration::from_secs(300));
            }
        }
    }
    later
}

/// The router's watch for extension updates, which VS Code installs while it runs and applies on restart.
pub async fn keep() {
    let mut later = HashMap::new();
    loop {
        later = tokio::task::spawn_blocking(move || repair(later))
            .await
            .unwrap_or_default();
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

/// Whether each recorded Claude Code runs through mmate, and will after an update: cheap enough for `status`, like
/// `desktop_checks`.
pub fn checks() -> Vec<Check> {
    let mut out = vec![];
    for root in recorded() {
        let found = binaries(&root);
        if !found.is_empty() && !vscode::installed_in(&root) {
            out.push(Check::fail(format!(
                "mmate's VS Code extension is not in {}, so after an update of Claude Code nothing starts the router that puts mmate in it. Fix: run 'mmate install claude-vscode' where `code` is on your PATH",
                root.display()
            )));
        }
        out.extend(found.iter().map(|b| {
            let label = label(b);
            if shim::routes(b) {
                Check::ok(format!("{label} runs through mmate"))
            } else {
                // Why is left to `install`: telling a shim from Claude Code reads all of it, hundreds of MB.
                Check::fail(format!(
                    "{label} is not routed: mmate is not in it yet, or the Claude Code beside mmate's shim is gone. Fix: run 'mmate install claude-vscode', which says when to reinstall the extension, then start a new chat"
                ))
            }
        }));
    }
    out
}

/// The extension's binaries in VS Code's own folders that run without mmate, which `setup` offers to route.
pub fn unrouted() -> Vec<PathBuf> {
    default_roots()
        .iter()
        .flat_map(|r| binaries(r))
        .filter(|b| !shim::routes(b))
        .collect()
}

fn failed(error: String) -> Vec<Outcome> {
    vec![Outcome {
        target: "VS Code's Claude Code extension".into(),
        result: Err(error),
    }]
}

impl Harness for ClaudeVsCode {
    fn name(&self) -> &'static str {
        "claude-vscode"
    }

    /// `target` is `--extensions-dir`, for VS Code's folder elsewhere.
    fn install(&self, target: Option<&Path>) -> Vec<Outcome> {
        let roots = match target {
            Some(dir) if !dir.is_dir() => {
                return failed(format!("{} is not a folder", dir.display()));
            }
            // The router reads the record from another folder.
            Some(dir) => vec![std::path::absolute(dir).unwrap_or_else(|_| dir.into())],
            None => default_roots(),
        };
        if roots.is_empty() {
            return failed(
                "VS Code has no extensions folder here: name it with --extensions-dir".into(),
            );
        }
        let held = match lock() {
            Ok(held) => held,
            Err(e) => return failed(e),
        };
        let mut all = recorded();
        all.extend(roots.iter().cloned());
        all.sort_by_cached_key(|r| canonical(r));
        all.dedup_by_key(|r| canonical(r));
        if let Err(e) = save(&all) {
            return failed(e);
        }
        let mut out = vec![];
        for root in &roots {
            let found = binaries(root);
            if found.is_empty() {
                out.push(Outcome {
                    target: root.display().to_string(),
                    result: Ok("no Claude Code extension yet: the router puts mmate in it once it is installed".into()),
                });
            }
            out.extend(found.iter().map(|b| Outcome {
                target: b.display().to_string(),
                result: shim::install(b, true).map(String::from),
            }));
        }
        drop(held);
        // The router puts the shim in an update, and mmate's extension keeps the router up while VS Code runs.
        if roots.iter().any(|r| !vscode::installed_in(r)) {
            if vscode::editor_found() {
                // Claude Code is all that was asked for: an extension new to you must not start sending your code as
                // you type. Said before it is installed, as a running VS Code starts it at once.
                let new = !default_roots()
                    .iter()
                    .chain(&roots)
                    .any(|r| vscode::installed_in(r))
                    && !(target.is_none() && vscode::extension_in().iter().any(|(_, has)| *has));
                if new && let Err(e) = vscode::leave_completions_off() {
                    out.extend(failed(e));
                    return out;
                }
                let done = vscode::install_into(None, target.map(|_| roots[0].as_path()));
                let installed = done.iter().any(|o| o.result.is_ok());
                out.extend(done);
                if new && installed {
                    out.push(Outcome {
                        target: "mmate's VS Code extension".into(),
                        result: Ok("inline completions and next edit suggestions are left off, so it sends nothing as you type. To turn them on, set mmate.completions.mode and mmate.nextEdit.mode to with-copilot in VS Code's settings".into()),
                    });
                }
            } else {
                out.push(Outcome {
                    target: "mmate's VS Code extension".into(),
                    result: Ok("not installed: `code` is not on your home folder's PATH".into()),
                });
            }
        }
        out
    }

    fn uninstall(&self, target: Option<&Path>) -> Vec<Outcome> {
        let _held = match lock() {
            Ok(held) => held,
            Err(e) => return failed(e),
        };
        let roots = match target {
            Some(dir) => vec![std::path::absolute(dir).unwrap_or_else(|_| dir.into())],
            None => {
                let mut roots = recorded();
                roots.extend(default_roots());
                roots.sort_by_cached_key(|r| canonical(r));
                roots.dedup_by_key(|r| canonical(r));
                roots
            }
        };
        let mut out = vec![];
        let mut restored = vec![];
        for root in &roots {
            let mut left = false;
            for binary in binaries(root) {
                let result = shim::uninstall(&binary, true).map(String::from);
                // With the original still beside it, another try can restore it.
                left |= result.is_err() && shim::original_of(&binary).is_file();
                out.push(Outcome {
                    target: binary.display().to_string(),
                    result,
                });
            }
            if !left {
                restored.push(canonical(root));
            }
        }
        // Forgotten once restored. The router waits for the lock, so it does not put the shim back meanwhile.
        let kept: Vec<PathBuf> = recorded()
            .into_iter()
            .filter(|r| !restored.contains(&canonical(r)))
            .collect();
        if let Err(e) = save(&kept) {
            out.extend(failed(e));
        }
        if out.is_empty() {
            return vec![Outcome {
                target: "VS Code's Claude Code extension".into(),
                result: Ok("not installed".into()),
            }];
        }
        out
    }

    /// Whether each binary is routed at all is `checks`, which `status` runs too.
    fn doctor(&self, _cfg: Option<&crate::config::Config>) -> Vec<Check> {
        let recorded = recorded();
        if recorded.is_empty() {
            let found = default_roots().iter().any(|r| !binaries(r).is_empty());
            return if found {
                vec![Check::info(
                    "VS Code's Claude Code extension runs on your Claude subscription; `mmate install claude-vscode` runs it on your models",
                )]
            } else {
                vec![]
            };
        }
        recorded
            .iter()
            .flat_map(|r| binaries(r))
            .filter(|b| shim::routes(b))
            .filter_map(|b| super::env_check(&b, &label(&b)))
            .collect()
    }
}
