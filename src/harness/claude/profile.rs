//! What `mmate run` adds to Claude Code: headers on every request that name the session's profile to the router.

use super::shim::{env_of, managed_files, read_settings, settings_files};
use crate::auth::write_private;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The header `mmate run` adds; the router takes it out of the request.
pub const PROFILE_HEADER: &str = "x-mmate-profile";

/// When the session was started on the profile, in milliseconds since 1970: a mode chosen for it before that no
/// longer holds. The router takes this one out too.
pub const SINCE_HEADER: &str = "x-mmate-profile-since";

/// Claude Code's variable for headers of your own, one `Name: Value` per line.
pub const HEADERS: &str = "ANTHROPIC_CUSTOM_HEADERS";

/// Claude Code's switches to a cloud provider, which it would then ask around mmate.
const CLOUDS: [&str; 6] = [
    "CLAUDE_CODE_USE_ANTHROPIC_AWS",
    "CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_FOUNDRY",
    "CLAUDE_CODE_USE_MANTLE",
    "CLAUDE_CODE_USE_VERTEX",
];

/// The profile named in `headers`, the value of `ANTHROPIC_CUSTOM_HEADERS`.
pub fn profile_in(headers: &str) -> Option<&str> {
    headers.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case(PROFILE_HEADER)
            .then(|| value.trim())
    })
}

/// Whether `line` is a header `mmate run` adds.
fn added_by_mmate(line: &str) -> bool {
    line.split_once(':').is_some_and(|(name, _)| {
        [PROFILE_HEADER, SINCE_HEADER]
            .iter()
            .any(|ours| name.trim().eq_ignore_ascii_case(ours))
    })
}

/// The value Claude Code would give `variable` from a settings `env`: any JSON value as text, under any casing of
/// the name, since Windows has one variable for all of them.
fn value_of(env: &Map<String, Value>, variable: &str) -> Option<String> {
    let (_, value) = env
        .iter()
        .find(|(key, value)| key.eq_ignore_ascii_case(variable) && !value.is_null())?;
    Some(
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_string),
    )
}

/// An `env` block and where it is set.
pub(super) type Block = (String, Map<String, Value>);

/// The `env` blocks of the files that are there, each with its file's name, in the order given. `Err` names a file
/// Claude Code would read and mmate cannot.
pub(super) fn env_blocks(files: Vec<PathBuf>) -> Result<Vec<Block>, String> {
    let mut blocks = vec![];
    for file in files {
        let Some(text) = read_settings(&file) else {
            continue;
        };
        match env_of(&text) {
            Ok(env) => blocks.extend(env.map(|env| (file.display().to_string(), env))),
            Err(()) => return Err(file.display().to_string()),
        }
    }
    Ok(blocks)
}

/// Whether Claude Code reads a switch as on (2.1.358, each of `CLOUDS` and `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST`).
fn is_on(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Whether Claude Code, started by a host, takes no `variable` from settings that are not managed (2.1.358, ADR 0031):
/// under Claude Desktop no base URL, and no cloud switch from a project's files; under a host that manages the provider,
/// neither from any of them.
pub(super) fn host_ignores(
    variable: &str,
    project: bool,
    env: impl Fn(&str) -> Option<String>,
) -> bool {
    let base = variable.eq_ignore_ascii_case("ANTHROPIC_BASE_URL");
    let cloud = CLOUDS.iter().any(|c| c.eq_ignore_ascii_case(variable));
    if env("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST").is_some_and(|v| is_on(&v)) {
        return base || cloud;
    }
    let desktop = matches!(
        env("CLAUDE_CODE_ENTRYPOINT").as_deref(),
        Some("claude-desktop" | "claude-desktop-3p" | "local-agent")
    );
    desktop && (base || project && cloud)
}

/// The value in effect for `variable`, and where it is set. `blocks` are the `env` blocks, the one that wins first.
pub(super) fn set_in<'a>(
    blocks: impl IntoIterator<Item = &'a (String, Map<String, Value>)>,
    variable: &str,
) -> Option<(&'a str, String)> {
    blocks
        .into_iter()
        .find_map(|(source, env)| Some((source.as_str(), value_of(env, variable)?)))
}

/// What would send Claude Code around mmate, as where it is set and the variable: a base URL that does not reach it,
/// else a switch to a cloud provider. `set_by` gives a variable's value in the settings, `shell` in the environment: the
/// launcher replaces the environment's base URL, and leaves its cloud switches.
pub(super) fn sends_around<'a>(
    set_by: impl Fn(&str) -> Option<(&'a str, String)>,
    shell: impl Fn(&str) -> Option<String>,
    reaches: impl Fn(&str) -> bool,
) -> Option<(&'a str, &'static str)> {
    if let Some((source, url)) = set_by("ANTHROPIC_BASE_URL")
        && !reaches(&url)
    {
        return Some((source, "ANTHROPIC_BASE_URL"));
    }
    CLOUDS.into_iter().find_map(|variable| {
        let (source, value) =
            set_by(variable).or_else(|| Some(("your environment", shell(variable)?)))?;
        is_on(&value).then_some((source, variable))
    })
}

/// The `--settings` Claude Code would take, the last one before `--`: the argument that holds its value, what stands
/// before the value in it, and the value.
pub(super) fn last_settings(args: &[OsString]) -> Option<(usize, &'static str, String)> {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    (0..end).rev().find_map(|i| {
        let arg = args[i].to_string_lossy();
        if let Some(value) = arg.strip_prefix("--settings=") {
            return Some((i, "--settings=", value.to_string()));
        }
        (i > 0 && args[i - 1] == "--settings").then(|| (i, "", arg.into_owned()))
    })
}

/// Writes `settings` to a file of mmate's own, named by what it holds, so a session never reads another's. The
/// router deletes these after a month (`prune_sessions`).
pub(super) fn own_file(state: &Path, settings: &Value) -> Result<PathBuf, String> {
    let text = settings.to_string();
    let digest: String = Sha256::digest(text.as_bytes())
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let file = state.join("profiles").join(format!("{digest}.json"));
    write_private(&file, &text)?;
    Ok(file)
}

/// What to start Claude Code with so that its requests name the profile.
pub struct Named {
    pub args: Vec<OsString>,
    /// `ANTHROPIC_CUSTOM_HEADERS` for its environment, when no `--settings` carries it.
    pub headers: Option<String>,
}

/// Adds the headers of profile `name` to `ANTHROPIC_CUSTOM_HEADERS`, keeping the ones you set, and refuses settings that
/// would take the session past mmate.
///
/// A settings file's `env` replaces the shell's variable, and `--settings` outranks the files (2.1.358, ADR 0038), so
/// mmate passes a `--settings` file of its own that holds this one variable: no value of yours goes on the command line.
/// Remote Control gets none, only the environment, so it is refused when any `env` block sets the variable.
/// Claude Code takes only one `--settings`. With one of yours, the header is written into it when it is JSON that sets
/// the variable, and goes in the environment when nothing sets the variable. A file of yours is never rewritten: the
/// `/path` rules in it are relative to its folder.
pub fn with_header(
    mut args: Vec<OsString>,
    name: &str,
    cwd: &Path,
    user: &Path,
    managed: &Path,
    state: &Path,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Named, String> {
    let sub = crate::launch::first_only(&args);
    let remote = matches!(sub, Some("remote-control" | "rc"));
    // Anywhere before `--`: it is still read as the subcommand behind the profile's `args` or a flag of yours. With
    // `-p` it is a prompt.
    let before = || args.iter().take_while(|a| *a != "--");
    if before().any(|a| a == "ultrareview") && !before().any(|a| a == "-p" || a == "--print") {
        return Err("`claude ultrareview` runs in Anthropic's cloud, which no profile reaches: run `mmate claude ultrareview`".into());
    }
    match sub {
        // No model answers these.
        Some(sub) if crate::launch::BACKGROUND.contains(&sub) => {
            return Ok(Named {
                args,
                headers: None,
            });
        }
        Some(sub) if !remote => {
            return Err(format!(
                "no profile reaches `claude {sub}`, so it would run on other models: run `mmate claude {sub}`"
            ));
        }
        _ => {}
    }
    let yours = last_settings(&args);
    let inline = yours
        .as_ref()
        .is_some_and(|(_, _, value)| value.trim_start().starts_with('{'));
    let mut settings = match &yours {
        None => json!({}),
        Some((_, _, value)) => {
            let text = if inline {
                value.clone()
            } else {
                std::fs::read_to_string(cwd.join(value))
                    .map_err(|e| format!("cannot read your `--settings` {value}: {e}"))?
            };
            serde_json::from_str(text.trim_start_matches('\u{feff}'))
                .ok()
                .filter(Value::is_object)
                .ok_or("cannot read your `--settings`: it is not a JSON object")?
        }
    };
    let yours_env = match settings.get("env") {
        None => None,
        Some(Value::Object(env)) => Some(env.clone()),
        Some(_) => return Err("cannot read your `--settings`: its `env` is not an object".into()),
    };

    // The `env` blocks that apply, the one that wins first: managed, `--settings`, the project's files, the user's,
    // the global config's.
    let read = |files| {
        env_blocks(files).map_err(|file| {
            format!("cannot read {file}, which Claude Code reads: a profile cannot run with it")
        })
    };
    let managed = read(managed_files(managed))?;
    let files = read(settings_files(
        cwd,
        user,
        env("CLAUDE_CONFIG_DIR").is_some(),
        &args,
    ))?;
    let yours_block = yours_env.map(|env| ("your `--settings`".to_string(), env));
    let set_by =
        |variable: &str| set_in(managed.iter().chain(&yours_block).chain(&files), variable);

    let refused = |source: &str, variable: &str| {
        format!(
            "{source} sets {variable}, which would take the session past mmate: a profile cannot run with it"
        )
    };
    // No base URL of a setting's is taken on a profile.
    if let Some((source, variable)) = sends_around(set_by, &env, |_| false) {
        return Err(refused(source, variable));
    }
    // Managed settings outrank `--settings`, so their value would replace ours.
    if let Some((source, _)) = managed
        .iter()
        .find(|(_, env)| value_of(env, HEADERS).is_some())
    {
        return Err(format!(
            "{source} sets {HEADERS}, which would replace the profile's header: a profile cannot run here"
        ));
    }

    // The value Claude Code would have used, plus ours. A profile of the session this one started from is replaced.
    let current = set_by(HEADERS)
        .map(|(_, value)| value)
        .or_else(|| env(HEADERS))
        .unwrap_or_default();
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let ours = [
        format!("{PROFILE_HEADER}: {name}"),
        format!("{SINCE_HEADER}: {since}"),
    ];
    let headers = current
        .lines()
        .filter(|line| !line.trim().is_empty() && !added_by_mmate(line))
        .chain(ours.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n");

    // Remote Control takes `--settings` only as a file, and given one it leaves out its own, which turns on auto-compact
    // for the sessions it starts from a project (ADR 0038). So the header goes in the environment they inherit, which
    // any `env` block would replace.
    if remote {
        let mut all = yours_block.iter().chain(&files);
        return match all.find(|(_, env)| value_of(env, HEADERS).is_some()) {
            Some((source, _)) => Err(format!(
                "{source} sets {HEADERS}, which would replace the profile's header in the sessions Remote Control starts: set those headers in your environment instead"
            )),
            None => Ok(Named {
                args,
                headers: Some(headers),
            }),
        };
    }

    let in_yours = yours_block
        .as_ref()
        .is_some_and(|(_, env)| value_of(env, HEADERS).is_some());
    match yours {
        Some((at, before, _)) if in_yours => {
            if !inline {
                return Err(format!(
                    "your `--settings` file sets {HEADERS}, and mmate does not rewrite a file of yours: pass those settings as JSON"
                ));
            }
            if let Some(env) = settings["env"].as_object_mut() {
                env.retain(|key, _| !key.eq_ignore_ascii_case(HEADERS));
                env.insert(HEADERS.into(), headers.into());
            }
            args[at] = format!("{before}{settings}").into();
            Ok(Named {
                args,
                headers: None,
            })
        }
        Some(_) => {
            if let Some((source, _)) = files
                .iter()
                .find(|(_, env)| value_of(env, HEADERS).is_some())
            {
                return Err(format!(
                    "{source} sets {HEADERS}, and Claude Code takes only one `--settings`: move those headers into your `--settings` JSON, or drop `--settings`"
                ));
            }
            Ok(Named {
                args,
                headers: Some(headers),
            })
        }
        None => {
            let file = own_file(state, &json!({ "env": { HEADERS: &headers } }))?;
            args.splice(0..0, [OsString::from("--settings"), file.into_os_string()]);
            Ok(Named {
                args,
                headers: None,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The arguments, the headers for the environment, and the headers Claude Code would end up with.
    fn run(
        cwd: &Path,
        args: &[&str],
        shell: &[(&str, &str)],
    ) -> Result<(Vec<String>, Option<String>, String), String> {
        let args = args.iter().map(OsString::from).collect();
        let env = |k: &str| {
            let found = shell.iter().find(|(name, _)| *name == k)?;
            Some(found.1.to_string())
        };
        let (user, managed, state) = (cwd.join("user"), cwd.join("managed"), cwd.join("state"));
        let named = with_header(args, "u", cwd, &user, &managed, &state, env)?;
        let args: Vec<String> = named
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let mut headers = named.headers.clone().unwrap_or_else(|| {
            let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
            let at = args[..end]
                .iter()
                .rposition(|a| a.starts_with("--settings"))
                .unwrap();
            let value = match args[at].strip_prefix("--settings=") {
                Some(value) => value.to_string(),
                None => args[at + 1].clone(),
            };
            let text = if value.starts_with('{') {
                value
            } else {
                std::fs::read_to_string(value).unwrap()
            };
            let settings: Value = serde_json::from_str(&text).unwrap();
            settings["env"][HEADERS].as_str().unwrap().to_string()
        });
        // The time differs each run: checked here, then left out of what the tests compare.
        let since = format!("\n{SINCE_HEADER}: ");
        let at = headers.rfind(&since).expect("a time");
        assert!(headers[at + since.len()..].parse::<u128>().unwrap() > 0);
        headers.truncate(at);
        let mut environment = named.headers;
        if let Some(value) = &mut environment {
            value.truncate(value.rfind(&since).expect("a time"));
        }
        Ok((args, environment, headers))
    }

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("mmate-profile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["user", "managed", ".claude"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        dir
    }

    fn set(dir: &Path, file: &str, env: Value) {
        let text = format!("\u{feff}{}", json!({ "env": env }));
        std::fs::write(dir.join(file), text).unwrap();
    }

    #[test]
    fn the_profile_is_read_from_the_custom_headers() {
        assert_eq!(profile_in("X-A: 1\nX-Mmate-Profile:  u\n"), Some("u"));
        assert_eq!(profile_in("x-a: x-mmate-profile: u"), None);
        assert_eq!(profile_in(""), None);
    }

    #[test]
    fn the_header_goes_in_a_file_of_mmates_own_with_the_ones_that_would_have_applied() {
        let dir = folder("merge");
        let headers = |shell: &[(&str, &str)]| run(&dir, &["-p", "hi"], shell).unwrap();
        let (args, env, value) = headers(&[]);
        assert_eq!((env, value.as_str()), (None, "x-mmate-profile: u"));
        // Nothing but the path is on the command line.
        assert_eq!(args.len(), 4);
        assert!(!args[1].contains('{'), "{}", args[1]);
        // The shell's, and the profile of the session this one started from is replaced.
        let shell = [(HEADERS, "A: 1\nX-Mmate-Profile: other")];
        assert_eq!(headers(&shell).2, "A: 1\nx-mmate-profile: u");
        // So does the global config's, which any settings file outranks.
        set(&dir, ".claude.json", json!({ HEADERS: "Global: 1" }));
        assert_eq!(
            headers(&[(HEADERS, "A: 1")]).2,
            "Global: 1\nx-mmate-profile: u"
        );
        // With a `--settings` of yours that sets none, the profile's header would be lost to it.
        let why = run(&dir, &["--settings", "{}"], &[]).unwrap_err();
        assert!(why.contains(".claude.json sets"), "{why}");
        // A settings file replaces the shell's variable, and the local one outranks the shared and the user's.
        set(&dir, "user/settings.json", json!({ HEADERS: "User: 1" }));
        assert_eq!(
            headers(&[(HEADERS, "A: 1")]).2,
            "User: 1\nx-mmate-profile: u"
        );
        set(
            &dir,
            ".claude/settings.json",
            json!({ HEADERS: "Project: 1" }),
        );
        set(
            &dir,
            ".claude/settings.local.json",
            json!({ HEADERS: "Local: 1" }),
        );
        assert_eq!(headers(&[]).2, "Local: 1\nx-mmate-profile: u");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_subcommand_takes_the_profile_where_it_can_or_is_refused() {
        let dir = folder("subcommands");
        // Remote Control gets no `--settings`, which would cost auto-compact: the header is only in the environment.
        for verb in ["rc", "remote-control"] {
            let (args, env, _) = run(&dir, &[verb, "--name", "x"], &[(HEADERS, "A: 1")]).unwrap();
            assert_eq!(args, [verb, "--name", "x"]);
            assert_eq!(env.as_deref(), Some("A: 1\nx-mmate-profile: u"));
        }
        let plain = |args: &[&str]| {
            let args = args.iter().map(OsString::from).collect::<Vec<_>>();
            let named = with_header(args.clone(), "u", &dir, &dir, &dir, &dir, |_| None);
            named.map(|named| named.args == args && named.headers.is_none())
        };
        assert_eq!(plain(&["stop", "1f"]), Ok(true));
        for sub in ["attach", "respawn", "daemon", "ultrareview"] {
            assert!(plain(&[sub]).unwrap_err().contains(sub), "{sub}");
        }
        // As `mmate run` passes it for a profile with `args`.
        assert!(plain(&["--yolo", "ultrareview"]).is_err());
        assert!(run(&dir, &["-p", "ultrareview"], &[]).is_ok());
        // Any `env` block would replace the header Remote Control's sessions inherit: yours, a settings file's, or the
        // global config's, which is beside `~/.claude` and inside `CLAUDE_CONFIG_DIR`.
        let none: &[(&str, &str)] = &[];
        for (file, shell, args) in [
            ("mine.json", none, &["rc", "--settings", "mine.json"][..]),
            ("user/settings.json", none, &["rc"][..]),
            (".claude.json", none, &["rc"][..]),
            (
                "user/.claude.json",
                &[("CLAUDE_CONFIG_DIR", "user")][..],
                &["rc"][..],
            ),
        ] {
            set(&dir, file, json!({ HEADERS: "Mine: 1" }));
            let why = run(&dir, args, shell).unwrap_err();
            assert!(why.ends_with("in your environment instead"), "{why}");
            std::fs::remove_file(dir.join(file)).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_settings_of_yours_is_kept_as_it_is_unless_it_is_json_that_sets_the_headers() {
        let dir = folder("yours");
        let rules = r#"{ "permissions": { "deny": ["Read(/secrets/**)"] } }"#;
        std::fs::write(dir.join("s.json"), rules).unwrap();
        // Nothing sets the variable: your file is passed on, the header goes in the environment.
        for args in [&["--settings", "s.json"][..], &["--settings=s.json"][..]] {
            let (out, env, value) = run(&dir, args, &[(HEADERS, "A: 1")]).unwrap();
            assert_eq!(out, args);
            assert_eq!(env.as_deref(), Some("A: 1\nx-mmate-profile: u"));
            assert_eq!(value, "A: 1\nx-mmate-profile: u");
        }
        // Yours sets it, as JSON: the last one counts, as for Claude Code, and nothing else moves.
        let mine = json!({ "model": "m", "env": { HEADERS: "Mine: 1" } }).to_string();
        let args = [
            "--settings",
            "s.json",
            "--settings",
            &mine,
            "--",
            "--settings",
            "x",
        ];
        let (out, env, _) = run(&dir, &args, &[]).unwrap();
        assert_eq!(env, None);
        assert_eq!(
            (&out[..3], &out[4..]),
            (
                &["--settings", "s.json", "--settings"].map(String::from)[..],
                &["--", "--settings", "x"].map(String::from)[..]
            )
        );
        let merged: Value = serde_json::from_str(&out[3]).unwrap();
        assert_eq!(merged["model"], "m");
        let written = merged["env"][HEADERS].as_str().unwrap();
        let ours = "Mine: 1\nx-mmate-profile: u\nx-mmate-profile-since: ";
        assert!(written.starts_with(ours), "{written}");
        // A file of yours that sets it is not rewritten.
        set(&dir, "h.json", json!({ HEADERS: "Mine: 1" }));
        assert!(run(&dir, &["--settings", "h.json"], &[]).is_err());
        // A settings file sets it and you pass your own: only one `--settings` counts.
        set(&dir, "user/settings.json", json!({ HEADERS: "User: 1" }));
        assert!(run(&dir, &["--settings", "s.json"], &[]).is_err());
        // What cannot be read is refused, never dropped.
        assert!(run(&dir, &["--settings", "missing.json"], &[]).is_err());
        assert!(run(&dir, &["--settings", "{ nope"], &[]).is_err());
        assert!(run(&dir, &["--settings", "{\"env\":\"x\"}"], &[]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_that_would_take_the_session_past_mmate_stop_the_launch() {
        let dir = folder("past");
        let error = |args: &[&str], shell: &[(&str, &str)]| run(&dir, args, shell).unwrap_err();
        // Set to nothing, or switched off, is not set.
        let off = [
            ("CLAUDE_CODE_USE_BEDROCK", "0"),
            ("CLAUDE_CODE_USE_VERTEX", ""),
        ];
        assert!(run(&dir, &[], &off).is_ok());
        assert!(error(&[], &[("CLAUDE_CODE_USE_BEDROCK", "1")]).contains("your environment"));
        let base =
            json!({ "env": { "ANTHROPIC_BASE_URL": "https://api.anthropic.com" } }).to_string();
        assert!(error(&["--settings", &base], &[]).contains("ANTHROPIC_BASE_URL"));
        // Empty is not unset: Claude Code then asks Anthropic over HTTPS, around mmate (2.1.358).
        let empty = json!({ "env": { "ANTHROPIC_BASE_URL": "" } }).to_string();
        assert!(error(&["--settings", &empty], &[]).contains("ANTHROPIC_BASE_URL"));
        set(
            &dir,
            "user/settings.json",
            json!({ "CLAUDE_CODE_USE_VERTEX": "true" }),
        );
        assert!(error(&[], &[]).contains("CLAUDE_CODE_USE_VERTEX"));
        // A higher file that switches it off wins.
        set(
            &dir,
            ".claude/settings.json",
            json!({ "CLAUDE_CODE_USE_VERTEX": "" }),
        );
        assert!(run(&dir, &[], &[]).is_ok());
        // As Claude Code reads them: a number is its text, and Windows takes any casing of the name.
        for env in [
            json!({ "CLAUDE_CODE_USE_BEDROCK": 1 }),
            json!({ "claude_code_use_bedrock": true }),
        ] {
            let settings = json!({ "env": env }).to_string();
            assert!(error(&["--settings", &settings], &[]).contains("CLAUDE_CODE_USE_BEDROCK"));
        }
        // The global config too: beside `~/.claude`, or inside `CLAUDE_CONFIG_DIR`, where a `.config.json`, even an
        // empty one, is read instead of it.
        set(
            &dir,
            ".claude.json",
            json!({ "ANTHROPIC_BASE_URL": "http://x" }),
        );
        assert!(error(&[], &[]).contains(".claude.json sets ANTHROPIC_BASE_URL"));
        let moved = [("CLAUDE_CONFIG_DIR", "user")];
        assert!(run(&dir, &[], &moved).is_ok());
        set(
            &dir,
            "user/.claude.json",
            json!({ "ANTHROPIC_BASE_URL": "http://x" }),
        );
        assert!(error(&[], &moved).contains("ANTHROPIC_BASE_URL"));
        set(&dir, "user/.config.json", json!({}));
        assert!(run(&dir, &[], &moved).is_ok());
        assert!(run(&dir, &[], &[]).is_ok());
        set(
            &dir,
            "managed/managed-settings.json",
            json!({ HEADERS: "Org: 1" }),
        );
        assert!(error(&[], &[]).contains("managed-settings.json"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
