//! What `mmate run` adds to Claude Code: a header on every request that names the session's profile to the router.

use super::shim::{env_of, managed_files, settings_files};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;

/// The header `mmate run` adds; the router takes it out of the request.
pub const PROFILE_HEADER: &str = "x-mmate-profile";

/// Claude Code's variable for headers of your own, one `Name: Value` per line.
pub const HEADERS: &str = "ANTHROPIC_CUSTOM_HEADERS";

/// The profile named in `headers`, the value of `ANTHROPIC_CUSTOM_HEADERS`.
pub fn profile_in(headers: &str) -> Option<&str> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case(PROFILE_HEADER)
            .then(|| value.trim())
    })
}

/// `args` with the header of profile `name` added to `ANTHROPIC_CUSTOM_HEADERS` through `--settings`. The shell
/// variable is not enough: a settings file's `env` replaces it, and `--settings` outranks the files (2.1.358,
/// ADR 0038). Claude Code takes only the last `--settings`, so yours is merged into rather than added beside, and
/// the headers you already set stay.
///
/// shortcut: your `--settings` file is passed on as JSON, so a path in it that is relative to the file would be read
/// from the working folder, and a file of some 30 kB does not fit a Windows command line; write the merged JSON to a
/// file when someone needs either.
pub fn with_header(
    mut args: Vec<OsString>,
    name: &str,
    cwd: &Path,
    user: &Path,
    managed: &Path,
    shell: Option<String>,
) -> Result<Vec<OsString>, String> {
    // The last `--settings` before `--`, as (where, how many arguments, its value).
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let mut yours = None;
    let mut i = 0;
    while i < end {
        let arg = args[i].to_string_lossy();
        if arg == "--settings" && i + 1 < end {
            yours = Some((i, 2, args[i + 1].to_string_lossy().into_owned()));
            i += 1;
        } else if let Some(value) = arg.strip_prefix("--settings=") {
            yours = Some((i, 1, value.to_string()));
        }
        i += 1;
    }
    let mut settings = match &yours {
        None => json!({}),
        Some((_, _, value)) => {
            let text = if value.trim_start().starts_with('{') {
                value.clone()
            } else {
                std::fs::read_to_string(cwd.join(value))
                    .map_err(|e| format!("cannot read your `--settings` {value}: {e}"))?
            };
            serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .ok()
                .filter(Value::is_object)
                .ok_or("cannot add the profile to your `--settings`: it is not a JSON object")?
        }
    };

    let header_of = |file: &Path| {
        let env = env_of(&std::fs::read_to_string(file).ok()?)?;
        Some(env.get(HEADERS)?.as_str()?.to_string())
    };
    // Managed settings outrank `--settings`, so their value would replace ours.
    if let Some(file) = managed_files(managed)
        .iter()
        .find(|file| header_of(file).is_some())
    {
        return Err(format!(
            "{} sets {HEADERS}, which would replace the profile's header: a profile cannot run here",
            file.display()
        ));
    }
    let env = settings
        .as_object_mut()
        .expect("checked above")
        .entry("env")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("cannot add the profile to your `--settings`: its `env` is not an object")?;
    // The value Claude Code would have used: the highest of yours, the files' and the shell's.
    let current = env
        .get(HEADERS)
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            settings_files(cwd, user)
                .iter()
                .find_map(|file| header_of(file))
        })
        .or(shell)
        .unwrap_or_default();
    // A profile of the session this one started from is replaced, not added to.
    let mut lines: Vec<&str> = current
        .lines()
        .filter(|line| !line.trim().is_empty() && profile_in(line).is_none())
        .collect();
    let ours = format!("{PROFILE_HEADER}: {name}");
    lines.push(&ours);
    env.insert(HEADERS.into(), lines.join("\n").into());

    let merged = [OsString::from("--settings"), settings.to_string().into()];
    match yours {
        Some((at, len, _)) => {
            args.splice(at..at + len, merged);
        }
        None => {
            args.splice(0..0, merged);
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(cwd: &Path, args: &[&str], shell: Option<&str>) -> Result<(Vec<String>, Value), String> {
        let user = cwd.join("user");
        let managed = cwd.join("managed");
        let args = args.iter().map(OsString::from).collect();
        let out = with_header(args, "u", cwd, &user, &managed, shell.map(str::to_string))?;
        let out: Vec<String> = out
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let at = out
            .iter()
            .position(|a| a == "--settings")
            .expect("settings");
        let settings = serde_json::from_str(&out[at + 1]).unwrap();
        Ok((out, settings))
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mmate-profile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["user", "managed", ".claude"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        dir
    }

    #[test]
    fn the_profile_is_read_from_the_custom_headers() {
        assert_eq!(profile_in("X-A: 1\nX-Mmate-Profile:  u\n"), Some("u"));
        assert_eq!(profile_in("x-a: x-mmate-profile: u"), None);
        assert_eq!(profile_in(""), None);
    }

    #[test]
    fn the_header_keeps_the_ones_that_would_have_applied() {
        let dir = folder("merge");
        let header = |args: &[&str], shell| {
            run(&dir, args, shell).unwrap().1["env"][HEADERS]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(header(&["-p", "hi"], None), "x-mmate-profile: u");
        // The shell's, and the profile of the session this one started from is replaced.
        assert_eq!(
            header(&[], Some("A: 1\nX-Mmate-Profile: other")),
            "A: 1\nx-mmate-profile: u"
        );
        // A settings file replaces the shell's variable, and the local one outranks the shared and the user's.
        let set = |file: &str, value: &str| {
            let text = format!("\u{feff}{}", json!({ "env": { HEADERS: value } }));
            std::fs::write(dir.join(file), text).unwrap();
        };
        set("user/settings.json", "User: 1");
        assert_eq!(header(&[], Some("A: 1")), "User: 1\nx-mmate-profile: u");
        set(".claude/settings.json", "Project: 1");
        set(".claude/settings.local.json", "Local: 1");
        assert_eq!(header(&[], None), "Local: 1\nx-mmate-profile: u");
        // Yours outranks the files.
        let yours = json!({ "env": { HEADERS: "Mine: 1" } }).to_string();
        assert_eq!(
            header(&["--settings", &yours], None),
            "Mine: 1\nx-mmate-profile: u"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn your_settings_are_merged_into_not_added_beside() {
        let dir = folder("yours");
        std::fs::write(
            dir.join("s.json"),
            r#"{ "model": "m", "env": { "A": "1" } }"#,
        )
        .unwrap();
        // The last one counts, as for Claude Code, and nothing else of yours moves.
        let (args, settings) = run(
            &dir,
            &[
                "--settings",
                "{\"model\":\"ignored\"}",
                "--settings=s.json",
                "go",
                "--",
                "--settings",
                "x",
            ],
            None,
        )
        .unwrap();
        assert_eq!(settings, json!({ "model": "ignored" }));
        assert_eq!(args.len(), 8);
        let last: Value = serde_json::from_str(&args[3]).unwrap();
        assert_eq!(last["model"], "m");
        assert_eq!(last["env"]["A"], "1");
        assert_eq!(last["env"][HEADERS], "x-mmate-profile: u");
        assert_eq!(&args[4..], ["go", "--", "--settings", "x"]);
        // What cannot be merged is refused, never dropped.
        assert!(run(&dir, &["--settings", "missing.json"], None).is_err());
        assert!(run(&dir, &["--settings", "{ nope"], None).is_err());
        assert!(run(&dir, &["--settings", "{\"env\":\"x\"}"], None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn managed_settings_that_set_the_headers_stop_the_launch() {
        let dir = folder("managed");
        std::fs::write(
            dir.join("managed/managed-settings.json"),
            json!({ "env": { HEADERS: "Org: 1" } }).to_string(),
        )
        .unwrap();
        let error = run(&dir, &[], None).unwrap_err();
        assert!(error.contains("managed-settings.json"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
