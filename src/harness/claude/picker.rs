//! The rows mmate adds to Claude Code's `/model` picker: one for each model you named (ADR 0047).

use super::profile::{last_settings, own_file};
use crate::config::Config;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;

/// Claude Code reads these as its own aliases, never as a model of that name.
const ALIASES: [&str; 7] = [
    "default", "best", "fable", "opus", "sonnet", "haiku", "opusplan",
];

fn rows(cfg: &Config) -> Vec<Value> {
    cfg.models
        .keys()
        // Yours by name: not the thousands a provider or a source may list.
        .filter(|h| Config::is_own(h) && !h.starts_with("provider/"))
        .filter(|h| {
            let name = h.split('[').next().unwrap_or_default();
            !ALIASES.iter().any(|alias| name.eq_ignore_ascii_case(alias))
        })
        .filter_map(|h| cfg.handle(h))
        .map(|r| {
            let name = r.model.name.as_deref().unwrap_or(&r.model.id);
            let description = format!("{name} on {}, through mmate", r.provider_name);
            json!({ "model": r.handle, "label": r.handle, "description": description })
        })
        .collect()
}

/// Gives `args` a `modelPicker` that lists your models after Claude's own. A `modelPicker` of yours wins: Claude
/// Code takes the highest source that sets the key and never combines two (managed settings, `--settings`, the
/// user's file), so `args` are left alone where yours is set or cannot be read. A `--settings` file of yours is never
/// rewritten (ADR 0038).
pub fn add_rows(
    args: &mut Vec<OsString>,
    cfg: &Config,
    user: &Path,
    state: &Path,
) -> Result<(), String> {
    let rows = rows(cfg);
    let parse = |text: &str| {
        serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
            .ok()
            .filter(Value::is_object)
    };
    // A settings file that is there but cannot be read counts as set.
    let sets_it = |settings: &Option<Value>| {
        settings
            .as_ref()
            .is_none_or(|s| !s["modelPicker"].is_null())
    };
    let users = match std::fs::read_to_string(user.join("settings.json")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        read => Some(read.ok().and_then(|text| parse(&text))),
    };
    if rows.is_empty() || users.is_some_and(|settings| sets_it(&settings)) {
        return Ok(());
    }
    let picker = json!({ "options": rows });
    let Some((at, before, value)) = last_settings(args) else {
        let file = own_file(state, &json!({ "modelPicker": picker }))?;
        args.splice(0..0, [OsString::from("--settings"), file.into_os_string()]);
        return Ok(());
    };
    let inline = value.trim_start().starts_with('{');
    // `mmate run` has already put a file of mmate's own here.
    if !inline && !Path::new(&value).starts_with(state) {
        return Ok(());
    }
    let text = if inline {
        value
    } else {
        std::fs::read_to_string(&value).map_err(|e| format!("{value}: {e}"))?
    };
    let settings = parse(&text);
    if sets_it(&settings) {
        return Ok(());
    }
    let mut settings = settings.unwrap_or_default();
    settings["modelPicker"] = picker;
    args[at] = if inline {
        format!("{before}{settings}").into()
    } else {
        let mut arg = OsString::from(before);
        arg.push(own_file(state, &settings)?);
        arg
    };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn your_models_are_listed_unless_you_set_a_picker() {
        let cfg = Config::parse(
            r#"{ "sources": { "codex": false },
                 "providers": { "p": { "api": "chat", "baseUrl": "http://x", "models": { "listed": {} } } },
                 "models": { "big": { "provider": "p", "id": "glm-5" }, "haiku": { "provider": "p", "id": "glm-flash" }, "Sonnet": { "provider": "p", "id": "glm-air" } } }"#,
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!("mmate-picker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (user, state) = (dir.join("user"), dir.join("state"));
        std::fs::create_dir_all(&user).unwrap();
        let run = |args: &[&str]| -> Vec<String> {
            let mut args = args.iter().map(OsString::from).collect();
            add_rows(&mut args, &cfg, &user, &state).unwrap();
            args.iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect()
        };
        let read = |value: &str| -> Value {
            let text = match value.strip_prefix('{') {
                Some(_) => value.to_string(),
                None => std::fs::read_to_string(value).unwrap(),
            };
            serde_json::from_str(&text).unwrap()
        };
        let listed = |settings: &Value| -> Vec<String> {
            let rows = settings["modelPicker"]["options"].as_array().unwrap();
            rows.iter()
                .map(|r| r["model"].as_str().unwrap().to_string())
                .collect()
        };

        // A file of mmate's own: your names only, without the provider's list and without Claude's aliases.
        let args = run(&["-p", "hi"]);
        assert_eq!(
            (args[0].as_str(), &args[2..]),
            ("--settings", &["-p".to_string(), "hi".to_string()][..])
        );
        assert_eq!(listed(&read(&args[1])), ["big"]);
        // `mmate run`'s own file keeps what it held.
        let ours = own_file(&state, &json!({ "env": { "A": "1" } })).unwrap();
        let args = run(&["--settings", ours.to_str().unwrap()]);
        let settings = read(&args[1]);
        assert_eq!(
            (listed(&settings), &settings["env"]["A"]),
            (vec!["big".to_string()], &json!("1"))
        );
        // Yours, inline: added to it.
        let args = run(&[r#"--settings={"model":"x"}"#]);
        let settings = read(args[0].strip_prefix("--settings=").unwrap());
        assert_eq!(
            (listed(&settings), &settings["model"]),
            (vec!["big".to_string()], &json!("x"))
        );

        // Untouched: your own picker, your own file, and a picker in the user's settings.
        for kept in [
            &["--settings", r#"{"modelPicker":{"options":[]}}"#],
            &["--settings", "mine.json"],
        ] {
            std::fs::write(dir.join("mine.json"), "{}").unwrap();
            assert_eq!(run(kept), kept);
        }
        // Set, or not readable as text (UTF-16).
        for theirs in [
            r#"{ "modelPicker": { "options": [] } }"#.as_bytes(),
            b"\xff\xfe{\0}\0",
        ] {
            std::fs::write(user.join("settings.json"), theirs).unwrap();
            assert_eq!(run(&["-p", "hi"]), ["-p", "hi"]);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
