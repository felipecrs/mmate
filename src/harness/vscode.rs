//! The VS Code extension (`vscode/` in this repository): the router's models in VS Code's chat model
//! picker. It is a release asset, so installing downloads `mmate.vsix` (this version's, or the latest
//! when this is a development build) and hands it to VS Code's own command line.

use super::{Check, Harness, Outcome};
use crate::config::Config;
use crate::launch;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct VsCode;

const EXTENSION: &str = "felipecrs.mmate";
/// The command lines of the editors that take the extension.
const EDITORS: [&str; 2] = ["code", "code-insiders"];

fn vsix_url(version: &str) -> String {
    let base = "https://github.com/felipecrs/mmate/releases";
    if version.contains("development") {
        format!("{base}/latest/download/mmate.vsix")
    } else {
        format!("{base}/download/v{version}/mmate.vsix")
    }
}

fn download(url: &str) -> Result<PathBuf, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let bytes = runtime.block_on(async {
        let res = reqwest::get(url).await.map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("{url}: {}", res.status()));
        }
        res.bytes().await.map_err(|e| e.to_string())
    })?;
    let path = std::env::temp_dir().join(format!("mmate-{}.vsix", std::process::id()));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

fn editor(name: &str, args: &[&str]) -> Result<String, String> {
    let real = launch::find_real(name).ok_or_else(|| format!("{name} is not on the PATH"))?;
    let out = Command::new(real)
        .args(args)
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

impl Harness for VsCode {
    fn name(&self) -> &'static str {
        "vscode"
    }

    /// `target` is a `.vsix` file to install, instead of the release's.
    fn install(&self, target: Option<&Path>) -> Vec<Outcome> {
        let present: Vec<&str> = EDITORS
            .into_iter()
            .filter(|e| launch::find_real(e).is_some())
            .collect();
        if present.is_empty() {
            return vec![Outcome {
                target: "VS Code".into(),
                result: Err("`code` is not on the PATH".into()),
            }];
        }
        let file = match target {
            Some(p) => Ok(p.to_path_buf()),
            None => download(&vsix_url(env!("CARGO_PKG_VERSION"))),
        };
        present
            .into_iter()
            .map(|name| Outcome {
                target: name.to_string(),
                result: file.clone().and_then(|f| {
                    editor(
                        name,
                        &["--install-extension", &f.display().to_string(), "--force"],
                    )
                    .map(|t| t.lines().last().unwrap_or("installed").to_string())
                }),
            })
            .collect()
    }

    fn uninstall(&self, _target: Option<&Path>) -> Vec<Outcome> {
        EDITORS
            .into_iter()
            .filter(|e| launch::find_real(e).is_some())
            .map(|name| Outcome {
                target: name.to_string(),
                result: editor(name, &["--uninstall-extension", EXTENSION])
                    .map(|t| t.lines().last().unwrap_or("removed").to_string()),
            })
            .collect()
    }

    fn doctor(&self, _cfg: Option<&Config>) -> Vec<Check> {
        let found: Vec<&str> = EDITORS
            .into_iter()
            .filter(|e| launch::find_real(e).is_some())
            .collect();
        if found.is_empty() {
            return vec![Check {
                ok: true,
                text: "VS Code is not on the PATH, so there is no extension to check".into(),
            }];
        }
        found
            .into_iter()
            .map(|name| {
                let has = editor(name, &["--list-extensions"]).is_ok_and(|t| t.lines().any(|l| l.eq_ignore_ascii_case(EXTENSION)));
                Check {
                    ok: has,
                    text: if has { format!("the mmate extension is installed in {name}") } else { format!("the mmate extension is not installed in {name} (`mmate install vscode`)") },
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_installs_its_own_extension_and_a_development_build_the_latest() {
        assert_eq!(
            vsix_url("0.3.0"),
            "https://github.com/felipecrs/mmate/releases/download/v0.3.0/mmate.vsix"
        );
        assert!(vsix_url("0.0.0-development").contains("/latest/download/"));
    }
}
