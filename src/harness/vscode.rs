//! The VS Code extension (`vscode/` in this repository): the router's models in VS Code's chat model
//! picker. It is a release asset, so installing downloads `mmate.vsix` (this version's, or the latest
//! when this is a development build) and hands it to VS Code's own command line.

use super::{Check, Harness, Outcome};
use crate::config::Config;
use crate::launch;
use crate::process;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct VsCode;

pub use crate::vscode_plan::*;

/// VS Code's user `settings.json` files that exist (stable, then Insiders).
pub fn settings_files() -> Vec<PathBuf> {
    let home = crate::config::home();
    #[cfg(windows)]
    let base =
        std::env::var_os("APPDATA").map_or_else(|| home.join("AppData/Roaming"), PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = home.join("Library/Application Support");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = home.join(".config");
    ["Code", "Code - Insiders"]
        .iter()
        .map(|d| base.join(d).join("User").join("settings.json"))
        .filter(|p| p.is_file())
        .collect()
}

fn input(v: &Value) -> jsonc_parser::cst::CstInputValue {
    use jsonc_parser::cst::CstInputValue as I;
    match v {
        Value::Null => I::Null,
        Value::Bool(b) => I::Bool(*b),
        Value::Number(n) => I::Number(n.to_string()),
        Value::String(s) => I::String(s.clone()),
        Value::Array(a) => I::Array(a.iter().map(input).collect()),
        Value::Object(o) => I::Object(o.iter().map(|(k, v)| (k.clone(), input(v))).collect()),
    }
}

/// Writes `settings` into a `settings.json`, keeping its comments and everything else in it. Objects (the capability
/// overrides) are merged with what the file has, so entries of other models stay.
pub fn apply_settings(path: &Path, settings: &[Setting]) -> Result<usize, String> {
    use jsonc_parser::cst::CstRootNode;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = crate::config::without_bom(&text);
    let root = CstRootNode::parse(text, &Default::default()).map_err(|e| e.to_string())?;
    let existing: Value =
        jsonc_parser::parse_to_serde_value(text, &Default::default()).map_err(|e| e.to_string())?;
    let obj = root.object_value_or_set();
    let mut changed = 0;
    for s in settings {
        let mut value = s.value.clone();
        if let (Value::Object(new), Some(Value::Object(old))) = (&mut value, existing.get(s.key)) {
            let mut merged = old.clone();
            for (k, v) in new.iter() {
                match (merged.get_mut(k), v) {
                    (Some(Value::Object(have)), Value::Object(add)) => have.extend(add.clone()),
                    _ => {
                        merged.insert(k.clone(), v.clone());
                    }
                }
            }
            value = Value::Object(merged);
        }
        if existing.get(s.key) == Some(&value) {
            continue;
        }
        match obj.get(s.key) {
            Some(prop) => prop.set_value(input(&value)),
            None => {
                obj.append(s.key, input(&value));
            }
        }
        changed += 1;
    }
    if changed > 0 {
        std::fs::write(path, root.to_string()).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(changed)
}

/// The `enable-proposed-api` entry the extension needs in VS Code's `argv.json`: the proposed APIs it uses (the
/// completion model picker, thinking parts) work only for extensions listed there.
fn argv_files() -> Vec<PathBuf> {
    let home = crate::config::home();
    [".vscode", ".vscode-insiders"]
        .iter()
        .map(|d| home.join(d).join("argv.json"))
        .collect()
}

fn enable_proposed_api(path: &Path, on: bool) -> Result<String, String> {
    use jsonc_parser::cst::CstRootNode;
    let text = std::fs::read_to_string(path).unwrap_or_else(|_| "{}".into());
    let root = CstRootNode::parse(crate::config::without_bom(&text), &Default::default())
        .map_err(|e| e.to_string())?;
    let obj = root.object_value_or_set();
    let list = obj.array_value_or_set("enable-proposed-api");
    let present = list.elements().iter().any(|e| {
        e.as_string_lit()
            .and_then(|s| s.decoded_value().ok())
            .as_deref()
            == Some(EXTENSION)
    });
    match (on, present) {
        (true, false) => {
            list.append(jsonc_parser::json!(EXTENSION));
        }
        (false, true) => {
            for e in list.elements() {
                if e.as_string_lit()
                    .and_then(|s| s.decoded_value().ok())
                    .as_deref()
                    == Some(EXTENSION)
                {
                    e.remove();
                }
            }
        }
        _ => return Ok("already so".into()),
    }
    std::fs::write(path, root.to_string()).map_err(|e| e.to_string())?;
    Ok(if on {
        "enabled".into()
    } else {
        "removed".into()
    })
}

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

/// Runs your own editor, from the home folder: the extension is installed for you, not for the folder mmate runs in.
fn editor(name: &str, args: &[&str]) -> Result<String, String> {
    let real = launch::find_own(name)
        .ok_or_else(|| format!("{name} is not on your home folder's PATH"))?;
    let mut command = Command::new(real);
    command.args(args);
    launch::at_home(&mut command);
    // Never a console window: this runs from places that have none (a Claude session, an extension).
    let out = process::hidden(command)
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

/// While this file is there, the extension turns its inline completions and next edit suggestions off, once in each
/// editor and where you have not set them.
fn completions_off_marker() -> PathBuf {
    crate::config::state_dir().join("vscode-completions-off")
}

/// For an extension installed on the way to something else (`install claude-vscode`): it is to send nothing as you type.
pub fn leave_completions_off() -> Result<(), String> {
    let marker = completions_off_marker();
    std::fs::create_dir_all(crate::config::state_dir())
        .and_then(|()| std::fs::write(&marker, ""))
        .map_err(|e| format!("{}: {e}", marker.display()))
}

/// Whether an editor that takes the extension is on your PATH.
pub fn editor_found() -> bool {
    EDITORS.into_iter().any(|e| launch::find_own(e).is_some())
}

/// Whether the extensions folder `root` holds the extension.
pub fn installed_in(root: &Path) -> bool {
    let prefix = format!("{EXTENSION}-");
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let name = e.file_name();
            name.to_str()
                .is_some_and(|n| n.to_ascii_lowercase().starts_with(&prefix))
        })
}

/// Installs the extension into each editor, in its own extensions folder unless `extensions_dir` names another.
pub fn install_into(vsix: Option<&Path>, extensions_dir: Option<&Path>) -> Vec<Outcome> {
    let present: Vec<&str> = EDITORS
        .into_iter()
        .filter(|e| launch::find_own(e).is_some())
        .collect();
    if present.is_empty() {
        return vec![Outcome {
            target: "VS Code".into(),
            result: Err("`code` is not on your home folder's PATH".into()),
        }];
    }
    // A file named with `--vsix`, or by `MMATE_VSIX` (what `mise run install` builds), else the release's.
    let local = vsix
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("MMATE_VSIX").map(PathBuf::from));
    let file = match local {
        // The editor runs in the home folder: a relative path is from this one.
        Some(p) => std::path::absolute(&p).map_err(|e| format!("{}: {e}", p.display())),
        None => download(&vsix_url(env!("CARGO_PKG_VERSION"))),
    };
    let dir = extensions_dir.map(|d| d.display().to_string());
    let mut outcomes: Vec<Outcome> = argv_files()
        .into_iter()
        .filter(|f| f.parent().is_some_and(Path::is_dir))
        .map(|f| Outcome {
            target: format!("{} (proposed APIs)", f.display()),
            result: enable_proposed_api(&f, true),
        })
        .collect();
    outcomes.extend(present.into_iter().map(|name| Outcome {
        target: name.to_string(),
        result: file.clone().and_then(|f| {
            let file = f.display().to_string();
            let mut args = vec!["--install-extension", &file, "--force"];
            if let Some(dir) = &dir {
                args.extend(["--extensions-dir", dir]);
            }
            editor(name, &args).map(|t| t.lines().last().unwrap_or("installed").to_string())
        }),
    }));
    outcomes
}

impl Harness for VsCode {
    fn name(&self) -> &'static str {
        "vscode"
    }

    /// `vsix` is the file to install, instead of the release's.
    fn install(&self, vsix: Option<&Path>) -> Vec<Outcome> {
        // Asked for by name, it comes whole.
        let _ = std::fs::remove_file(completions_off_marker());
        install_into(vsix, None)
    }

    fn uninstall(&self, _target: Option<&Path>) -> Vec<Outcome> {
        let mut outcomes: Vec<Outcome> = argv_files()
            .into_iter()
            .filter(|f| f.is_file())
            .map(|f| Outcome {
                target: format!("{} (proposed APIs)", f.display()),
                result: enable_proposed_api(&f, false),
            })
            .collect();
        outcomes.extend(
            EDITORS
                .into_iter()
                .filter(|e| launch::find_own(e).is_some())
                .map(|name| Outcome {
                    target: name.to_string(),
                    result: editor(name, &["--uninstall-extension", EXTENSION])
                        .map(|t| t.lines().last().unwrap_or("removed").to_string()),
                }),
        );
        outcomes
    }

    fn doctor(&self, cfg: Option<&Config>) -> Vec<Check> {
        let found = extension_in();
        if found.is_empty() {
            return vec![Check::info(
                "VS Code is not on your home folder's PATH, so there is no extension to check",
            )];
        }
        let mut out: Vec<Check> = found
            .iter()
            .map(|(name, has)| {
                if *has {
                    Check::ok(format!("the mmate extension is installed in {name}"))
                } else {
                    Check::info(format!(
                        "the mmate extension is not installed in {name}; 'mmate install vscode' adds it"
                    ))
                }
            })
            .collect();
        // The proposed APIs matter only where the extension runs.
        if found.iter().any(|(_, has)| *has) {
            out.extend(argv_files().into_iter().filter(|f| f.is_file()).map(|f| {
                if std::fs::read_to_string(&f).is_ok_and(|t| t.contains(EXTENSION)) {
                    Check::ok(format!("{} lets the extension use proposed APIs", f.display()))
                } else {
                    Check::fail(format!("{} does not list {EXTENSION} in enable-proposed-api. Fix: run 'mmate install vscode', then restart VS Code", f.display()))
                }
            }));
            if let Some(cfg) = cfg {
                for f in settings_files() {
                    let Ok(text) = std::fs::read_to_string(&f) else {
                        continue;
                    };
                    let parsed = jsonc_parser::parse_to_serde_value(
                        crate::config::without_bom(&text),
                        &Default::default(),
                    )
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null);
                    out.extend(utility_checks(&f, &parsed, cfg));
                }
            }
        }
        out
    }
}

/// Whether `settings` (a user's `settings.json`) point Copilot Chat's utility features at an mmate model.
/// Without them the commit-message button and other utility features never reach mmate, and fail
/// silently when there is no Copilot token.
fn utility_checks(file: &Path, settings: &Value, cfg: &Config) -> Vec<Check> {
    let wanted = roles(cfg)
        .get("utility")
        .map(|h| utility_value(h))
        .unwrap_or_else(|| format!("{VENDOR}/<model>"));
    [UTILITY_MODEL, UTILITY_SMALL_MODEL]
        .into_iter()
        .map(|key| {
            let fix = format!(
                "Fix: add \"{key}\": \"{wanted}\" to {}, or run 'mmate vscode settings --apply'",
                file.display()
            );
            match settings.get(key).and_then(Value::as_str) {
                // Only info: with a Copilot token the utility features still work, on Copilot's models.
                None => Check::info(format!(
                    "{key} is not set in {}: Copilot Chat's commit-message button and other utility features never reach mmate models, and fail without a Copilot token. {fix}",
                    file.display()
                )),
                Some(v) => match v.strip_prefix(&format!("{VENDOR}/")) {
                    Some(handle) if cfg.models.contains_key(handle) => {
                        Check::ok(format!("{key} is {v}"))
                    }
                    Some(handle) => Check::fail(format!(
                        "{key} is {v}, but mmate has no model {handle:?}. {fix}"
                    )),
                    // Another vendor's model is the user's own choice; the `name (vendor)` form is not read at all.
                    None if v.ends_with(&format!("({VENDOR})")) => Check::fail(format!(
                        "{key} is {v:?}, which VS Code ignores: these two settings read <vendor>/<id>, not \"<name> (<vendor>)\". {fix}"
                    )),
                    None => Check::info(format!("{key} is {v}, not an mmate model")),
                },
            }
        })
        .collect()
}

/// Each VS Code command line on your PATH, and whether the extension is installed in it. Asks each
/// editor (`--list-extensions`), so only `doctor` and `setup` call it.
pub fn extension_in() -> Vec<(&'static str, bool)> {
    EDITORS
        .into_iter()
        .filter(|e| launch::find_own(e).is_some())
        .map(|name| {
            let has = editor(name, &["--list-extensions"])
                .is_ok_and(|t| t.lines().any(|l| l.eq_ignore_ascii_case(EXTENSION)));
            (name, has)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config() -> Config {
        Config::parse(
            r#"{ "sources": { "codex": false }, "harnesses": { "vscode": { "roles": { "chat": "big" } } },
                 "providers": { "gw": { "api": "messages", "baseUrl": "http://x" }, "other": { "api": "messages", "baseUrl": "http://y" } },
                 "models": { "big": { "provider": "gw", "id": "vendor/claude-opus-4-8", "name": "GLM-5.3", "reasoning": { "levels": ["low", "high"] } },
                             "quick": { "provider": "gw", "id": "claude-haiku-4-5-20251001" },
                             "twin": { "provider": "other", "id": "vendor/glm", "name": "GLM-5.3", "reasoning": { "off": "none" } } } }"#,
        )
        .unwrap()
    }

    #[test]
    fn labels_are_the_name_then_the_model_and_unique() {
        let c = config();
        assert_eq!(label("big", &c.models["big"]), "GLM-5.3 · big");
        assert_eq!(label("twin", &c.models["twin"]), "GLM-5.3 · twin");
        // A model with no name shows the last part of the upstream id; never the provider.
        assert_eq!(
            label("quick", &c.models["quick"]),
            "claude-haiku-4-5-20251001 · quick"
        );
        let mut m = c.models["quick"].clone();
        m.id = "z-ai/glm-5".into();
        assert_eq!(
            label("opencode/zen/glm-5", &m),
            "glm-5 · opencode/zen/glm-5"
        );
        // A name that is the model itself is not said twice.
        m.name = Some("opencode/zen/glm-5".into());
        assert_eq!(label("opencode/zen/glm-5", &m), "opencode/zen/glm-5");
        assert_eq!(describe("big", &c.models["big"])["label"], "GLM-5.3 · big");
    }

    #[test]
    fn the_settings_name_models_the_way_vs_code_reads_them() {
        let s = settings_json(&settings(&config()));
        // Asked for by a short name in the config, written as the model's label with VS Code's vendor once.
        assert_eq!(
            s["github.copilot.chat.askAgent.model"],
            "GLM-5.3 · big (mmate)"
        );
        assert_eq!(s["chat.defaultModel"], "GLM-5.3 · big (mmate)");
        assert_eq!(
            s["github.copilot.chat.exploreAgent.model"],
            "claude-haiku-4-5-20251001 · quick (mmate)"
        );
        // Unset, so the extension follows the router's role when the config changes.
        assert!(s.get("mmate.completions.model").is_none());
        assert!(s.get("mmate.nextEdit.model").is_none());
        // Families of the models in use only, not of every model there is.
        let overrides = s["github.copilot.chat.modelCapabilityOverrides"]
            .as_object()
            .unwrap();
        assert_eq!(overrides["big"]["family"], "claude-opus-4.8");
        assert_eq!(overrides["quick"]["family"], "claude-haiku-4.5");
        assert!(!overrides.contains_key("twin"));
    }

    #[test]
    fn the_utility_settings_read_vendor_slash_id_and_doctor_names_each_mistake() {
        let c = config();
        let s = settings_json(&settings(&c));
        // The role `utility` is a small model, written the way these two settings read it.
        assert_eq!(s[UTILITY_MODEL], "mmate/quick");
        assert_eq!(s[UTILITY_SMALL_MODEL], "mmate/quick");
        let states = |v: Value| {
            utility_checks(Path::new("settings.json"), &v, &c)
                .into_iter()
                .map(|k| (k.state, k.text))
                .collect::<Vec<_>>()
        };
        let [(unset, text), _] = &states(json!({}))[..] else {
            panic!()
        };
        assert!(*unset == super::super::State::Info && text.contains("\"mmate/quick\""));
        let bad = states(
            json!({ UTILITY_MODEL: "claude-haiku-4-5-20251001 · quick (mmate)", UTILITY_SMALL_MODEL: "mmate/gone" }),
        );
        assert!(bad[0].1.contains("<vendor>/<id>") && bad[1].1.contains("no model \"gone\""));
        assert!(bad.iter().all(|(s, _)| *s == super::super::State::Fail));
        let good = states(
            json!({ UTILITY_MODEL: "mmate/big", UTILITY_SMALL_MODEL: "copilot/gpt-5-mini" }),
        );
        assert!(good[0].0 == super::super::State::Ok && good[1].0 == super::super::State::Info);
    }

    #[test]
    fn applying_keeps_the_comments_merges_the_overrides_and_is_done_once() {
        let dir = std::env::temp_dir().join(format!("mmate-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(
            &file,
            "{\n  // mine\n  \"editor.fontSize\": 14,\n  \"chat.defaultModel\": \"Old (x)\",\n  \"github.copilot.chat.modelCapabilityOverrides\": { \"other-model\": { \"family\": \"keep\" }, \"big\": { \"thinkingInHistory\": true } }\n}\n",
        )
        .unwrap();
        let wanted = settings(&config());
        let first = apply_settings(&file, &wanted).unwrap();
        assert!(first > 0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("// mine") && text.contains("\"editor.fontSize\": 14"),
            "{text}"
        );
        let v: Value = jsonc_parser::parse_to_serde_value(&text, &Default::default()).unwrap();
        assert_eq!(v["chat.defaultModel"], "GLM-5.3 · big (mmate)");
        let o = &v["github.copilot.chat.modelCapabilityOverrides"];
        assert_eq!(o["other-model"]["family"], "keep");
        assert_eq!(o["big"]["thinkingInHistory"], true);
        assert_eq!(o["big"]["family"], "claude-opus-4.8");
        assert_eq!(
            apply_settings(&file, &wanted).unwrap(),
            0,
            "a second apply changes nothing"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_release_installs_its_own_extension_and_a_development_build_the_latest() {
        assert_eq!(
            vsix_url("0.3.0"),
            "https://github.com/felipecrs/mmate/releases/download/v0.3.0/mmate.vsix"
        );
        assert!(vsix_url("0.0.0-development").contains("/latest/download/"));
    }

    #[test]
    fn the_models_endpoint_says_the_reasoning_levels() {
        let c = config();
        // The levels of the effort menu, and whether thinking can be switched off.
        assert_eq!(
            describe("big", &c.models["big"])["reasoning"],
            json!({ "levels": ["low", "high"], "off": false })
        );
        assert_eq!(
            describe("twin", &c.models["twin"])["reasoning"],
            json!({ "levels": [], "off": true })
        );
        // A model with no reasoning setup has none.
        assert_eq!(
            describe("quick", &c.models["quick"])["reasoning"],
            Value::Null
        );
    }

    #[test]
    fn a_model_with_an_image_model_says_it_takes_images() {
        let mut blind = config().models["big"].clone();
        blind.vision = false;
        assert_eq!(describe("b", &blind)["vision"], false);
        blind.image_model = Some("quick".into());
        assert_eq!(describe("b", &blind)["vision"], true);
    }

    #[test]
    fn a_family_is_the_known_name_without_vendor_or_date() {
        assert_eq!(family_of("claude-haiku-4-5-20251001"), "claude-haiku-4.5");
        assert_eq!(family_of("vendor/claude-opus-4-8"), "claude-opus-4.8");
        assert_eq!(family_of("gpt-5.4"), "gpt-5.4");
        assert_eq!(family_of("gemini-3-flash"), "gemini-3-flash");
    }

    #[test]
    fn small_models_are_told_by_whole_words() {
        for small in [
            "claude-haiku-4-5",
            "gpt-5-mini",
            "gemini-3-flash",
            "vendor/gpt-5.4-nano",
            "o4-mini",
        ] {
            assert!(is_small(small), "{small}");
        }
        for large in [
            "claude-opus-4-8",
            "gemini-3-pro",
            "gemini-2.5-pro",
            "minimax-m2",
            "breakfast-1",
        ] {
            assert!(!is_small(large), "{large}");
        }
    }

    #[test]
    fn every_role_gets_a_model_and_unknown_roles_are_refused() {
        let r = roles(&config());
        assert_eq!(r["chat"], "big");
        assert_eq!(r["implement"], "big");
        assert_eq!(r["completions"], "quick");
        assert_eq!(r["nextEdit"], "quick");
        assert_eq!(r.len(), 8);
        let e = Config::parse(r#"{ "harnesses": { "vscode": { "roles": { "nes": "x" } } } }"#)
            .unwrap_err();
        assert!(
            e.starts_with("harnesses.vscode.roles") && e.contains("unknown field `nes`"),
            "{e}"
        );
    }

    #[test]
    fn a_settings_file_with_a_byte_order_mark_is_edited_not_refused() {
        let dir = std::env::temp_dir().join(format!("mmate-settings-bom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.json");
        std::fs::write(
            &file,
            "\u{feff}{\r\n  // mine\r\n  \"editor.fontSize\": 14\r\n}\r\n",
        )
        .unwrap();
        assert!(apply_settings(&file, &settings(&config())).unwrap() > 0);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("// mine") && text.contains("\"editor.fontSize\": 14"),
            "{text}"
        );
        assert!(enable_proposed_api(&file, true).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
