//! Where a session's requests go, switchable while sessions run.
//!
//! `on` (default): its model requests run on your models, as the config maps them.
//! `native`: the harness's own vendor answers (Claude for Claude Code, the ChatGPT plan or API key of
//! `codex login` for Codex) with its own login, through the router, so the audit log still sees it.
//! `off`: a launcher leaves the harness alone (the router never sees it).
//! A file per session overrides the one of its harness, which overrides the global one, so a
//! harness can choose for its own session.

use crate::config::state_dir;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    On,
    Native,
    Off,
}

impl Mode {
    pub fn parse(text: &str) -> Option<Mode> {
        match text.trim() {
            "on" => Some(Mode::On),
            "native" => Some(Mode::Native),
            "off" => Some(Mode::Off),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::On => "on",
            Mode::Native => "native",
            Mode::Off => "off",
        }
    }
}

fn session_file(id: &str) -> Option<PathBuf> {
    // The id becomes a file name: only what a UUID holds.
    (!id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| state_dir().join("modes").join(id))
}

fn global_file(harness: Option<&str>) -> PathBuf {
    match harness {
        Some(h) => state_dir().join(format!("mode.{h}")),
        None => state_dir().join("mode"),
    }
}

#[cfg(feature = "native")]
tokio::task_local! {
    /// The mode files one request has read.
    static READ: std::cell::RefCell<std::collections::HashMap<PathBuf, Option<Mode>>>;
}

/// Runs `request`, which reads each mode file once however often it asks: a change counts from the next request.
#[cfg(feature = "native")]
pub async fn once_per_request<F: std::future::Future>(request: F) -> F::Output {
    READ.scope(Default::default(), request).await
}

fn read(path: &PathBuf) -> Option<Mode> {
    let file = || {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| Mode::parse(&t))
    };
    #[cfg(feature = "native")]
    if let Ok(mode) =
        READ.try_with(|read| *read.borrow_mut().entry(path.clone()).or_insert_with(file))
    {
        return mode;
    }
    file()
}

/// The mode `mmate mode --session` set for this session, if it did.
pub fn of_session(session: Option<&str>) -> Option<Mode> {
    session.and_then(session_file).and_then(|f| read(&f))
}

/// The session's own mode, else its harness's, else the global one, else `on`. Unreadable or unknown
/// content means the next one.
pub fn effective(harness: &str, session: Option<&str>) -> Mode {
    of_session(session)
        .or_else(|| read(&global_file(Some(harness))))
        .or_else(|| read(&global_file(None)))
        .unwrap_or(Mode::On)
}

/// Mode a launcher applies at launch: the environment wins over the files.
pub fn at_launch(harness: &str) -> Mode {
    std::env::var("MMATE_MODE")
        .ok()
        .and_then(|v| Mode::parse(&v))
        .unwrap_or_else(|| effective(harness, None))
}

/// Sets (or, with `None`, clears) the mode of one session, of one harness, or of everything.
pub fn set(mode: Option<Mode>, harness: Option<&str>, session: Option<&str>) -> Result<(), String> {
    let path = match session {
        Some(id) => session_file(id).ok_or_else(|| {
            format!(
                "\"{id}\" is not a session id: one is up to 64 letters, digits and dashes, like Claude Code's 3f2b9c1e-8d4a-4b6f-9e2d-7a1c5b8e0f34"
            )
        })?,
        None => global_file(harness),
    };
    match mode {
        Some(m) => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, m.name()).map_err(|e| e.to_string())
        }
        None => match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        },
    }
}

/// Drops a session's own mode when it was chosen before `since`, when the session was started anew.
pub fn forget_before(session: &str, since: std::time::SystemTime) {
    if let Some(file) = session_file(session)
        && file
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|chosen| chosen < since)
    {
        let _ = std::fs::remove_file(file);
    }
}

/// Deletes the files of sessions that have not been touched for a month, so they do not pile up: their own modes,
/// and the headers `mmate run` started them with.
/// shortcut: a session still running after a month loses its headers file.
pub fn prune_sessions() {
    let month = std::time::Duration::from_secs(30 * 24 * 60 * 60);
    for folder in ["modes", "profiles"] {
        let Ok(dir) = std::fs::read_dir(state_dir().join(folder)) else {
            continue;
        };
        for f in dir.flatten() {
            let old = f
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > month));
            if old {
                let _ = std::fs::remove_file(f.path());
            }
        }
    }
}

/// `metadata.user_id` is a JSON document inside a string; the session id is in it.
pub fn session_of(body: &serde_json::Value) -> Option<String> {
    let raw = body["metadata"]["user_id"].as_str()?;
    serde_json::from_str::<serde_json::Value>(raw).ok()?["session_id"]
        .as_str()
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes_and_reads_the_session_id() {
        assert_eq!(
            Mode::parse(
                " native
"
            ),
            Some(Mode::Native)
        );
        assert_eq!(Mode::parse("on"), Some(Mode::On));
        assert_eq!(Mode::parse("claude"), None);
        assert_eq!(Mode::parse("models"), None);
        assert_eq!(Mode::parse("nope"), None);
        let body = serde_json::json!({ "metadata": { "user_id": "{\"session_id\":\"abc\"}" } });
        assert_eq!(session_of(&body).as_deref(), Some("abc"));
        assert_eq!(session_of(&serde_json::json!({})), None);
    }

    #[cfg(feature = "native")]
    #[tokio::test]
    async fn one_request_reads_a_mode_file_once() {
        let path = std::env::temp_dir().join(format!("mmate-mode-{}", std::process::id()));
        std::fs::write(&path, "native").unwrap();
        once_per_request(async {
            assert_eq!(read(&path), Some(Mode::Native));
            std::fs::write(&path, "off").unwrap();
            assert_eq!(read(&path), Some(Mode::Native));
        })
        .await;
        assert_eq!(read(&path), Some(Mode::Off));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn session_ids_cannot_escape_the_state_dir() {
        assert!(session_file("../x").is_none());
        assert!(session_file("ok-1").is_some());
    }
}
