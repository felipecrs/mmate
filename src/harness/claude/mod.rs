//! Claude Desktop's Code tab and Claude Code: a shim replaces the `claude` binary Desktop launches,
//! runs a router for the session and points Claude Code at it.

pub mod cases;
pub mod claims;
pub mod classifier;
pub mod fit;
mod picker;
pub mod profile;
pub mod route;
pub use crate::options::claude as settings;
pub mod shim;
pub mod stuck;
pub mod window;

pub use route::{Route, route};
pub use settings::{Classifier, ClaudeIds, ClaudeSettings, DELEGATE_IDS};

use super::{Check, Harness, Outcome};
use crate::config::Config;
use std::path::Path;

/// Desktop's Claude Code, which `install desktop` replaces with the shim.
pub struct Claude;

fn targets(target: Option<&Path>) -> Vec<std::path::PathBuf> {
    target
        .map(|b| vec![b.to_path_buf()])
        .unwrap_or_else(shim::find_binaries)
}

/// Runs `act` on each binary: the stand-in `--binary` names (`true`), else Desktop's own.
fn each(
    target: Option<&Path>,
    act: fn(&Path, bool) -> Result<&'static str, String>,
) -> Vec<Outcome> {
    let binaries = targets(target);
    if binaries.is_empty() {
        return vec![Outcome {
            target: "Claude Desktop".into(),
            result: Err("no Claude Code binary found under Claude Desktop's folder".into()),
        }];
    }
    binaries
        .iter()
        .map(|b| Outcome {
            target: b.display().to_string(),
            result: act(b, target.is_some()).map(String::from),
        })
        .collect()
}

impl Harness for Claude {
    fn name(&self) -> &'static str {
        "desktop"
    }

    fn install(&self, target: Option<&Path>) -> Vec<Outcome> {
        each(target, shim::install)
    }

    fn uninstall(&self, target: Option<&Path>) -> Vec<Outcome> {
        each(target, shim::uninstall)
    }

    /// The slow checks: each routed binary's original is read for the variables mmate sets. Whether
    /// each binary is routed at all is `desktop_checks`, which `status` runs too.
    fn doctor(&self, cfg: Option<&Config>) -> Vec<Check> {
        let mut out = vec![];
        let binaries = shim::find_binaries();
        if binaries.is_empty() {
            out.push(Check::info(
                "Claude Desktop: no Claude Code under its folder (Desktop is not installed, or its Code tab was never opened)",
            ));
        }
        for b in binaries.iter().filter(|b| shim::routes(b)) {
            if let Ok(bytes) = std::fs::read(shim::original_of(b)) {
                let gone: Vec<&str> = shim::ENV_NAMES
                    .into_iter()
                    .filter(|name| !bytes.windows(name.len()).any(|w| w == name.as_bytes()))
                    .collect();
                if !gone.is_empty() {
                    out.push(Check::fail(format!(
                        "Desktop's Claude Code {} no longer reads {}, so mmate cannot choose its models. Fix: update mmate",
                        shim::version_of(b),
                        gone.join(", ")
                    )));
                }
            }
        }
        if let Some(cfg) = cfg {
            out.push(Check::info(format!(
                "Claude Code route {} (set with 'mmate mode'; sessions may override)",
                crate::mode::effective("claude", None).name()
            )));
            if crate::mode::at_launch("claude") != crate::mode::Mode::Off
                && let Some(why) = shim::launch_refusal(&cfg.listen)
            {
                out.push(Check::fail(format!(
                    "{why}, so a launch from here stops. Fix: remove it there, or leave mmate out with `mmate mode off`"
                )));
            }
            if !DELEGATE_IDS
                .iter()
                .any(|(alias, _)| cfg.harnesses.claude.delegate(alias).is_some())
            {
                out.push(Check::info(
                    "harnesses.claude.models maps no alias, so haiku, sonnet, opus and fable stay on Claude",
                ));
            }
        }
        out
    }
}

/// Whether each of Desktop's Claude Code binaries runs through mmate: two `stat`s each, so cheap
/// enough for `status`.
pub fn desktop_checks() -> Vec<Check> {
    let uninstalled = shim::uninstalled_marker().exists();
    shim::find_binaries()
        .iter()
        .map(|b| binary_check(b, uninstalled))
        .collect()
}

/// Whether Desktop's sessions from `binary` go through mmate, with the fix when they do not.
fn binary_check(binary: &Path, uninstalled: bool) -> Check {
    let version = shim::version_of(binary);
    if shim::routes(binary) {
        return Check::ok(format!(
            "Desktop's Claude Code {version} runs through mmate"
        ));
    }
    if uninstalled {
        return Check::info(format!(
            "Desktop's Claude Code {version} runs without mmate, as 'mmate uninstall desktop' left it"
        ));
    }
    Check::fail(format!(
        "Desktop's Claude Code {version} is not routed: Claude Desktop updated or restored Claude Code and mmate is not in it. Fix: run 'mmate install desktop', then start a new session"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::State;

    #[test]
    fn binary_check_says_ok_and_fail_differently() {
        let dir = std::env::temp_dir().join(format!(
            "mmate-check-{}/claude-code/2.1.337/898e4a1935ae",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("claude.exe");
        std::fs::write(&binary, b"original").unwrap();

        let fail = binary_check(&binary, false);
        assert_eq!(fail.state, State::Fail);
        assert!(
            fail.text
                .starts_with("Desktop's Claude Code 2.1.337 is not routed")
        );
        assert!(
            fail.text
                .contains("'mmate install desktop', then start a new session")
        );
        assert_eq!(binary_check(&binary, true).state, State::Info);

        // The shim in place, the original beside it.
        std::fs::write(shim::original_of(&binary), b"the original").unwrap();
        std::fs::write(&binary, b"shim").unwrap();
        let ok = binary_check(&binary, false);
        assert_eq!(ok.state, State::Ok);
        assert_eq!(ok.text, "Desktop's Claude Code 2.1.337 runs through mmate");
        let _ = std::fs::remove_dir_all(dir.ancestors().nth(3).unwrap());
    }
}
