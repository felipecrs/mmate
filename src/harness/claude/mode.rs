//! Which models the delegation ids resolve to, switchable while sessions run.
//!
//! `mmate` (default): the aliases and mapped Claude ids run on the configured models.
//! `claude`: they run on Claude, for a session that should stay on the subscription.
//! `off`: the shim leaves Claude Code alone at launch (the router never sees it).
//! A file per session overrides the global one, so Claude itself can choose for its own session.

use crate::config::state_dir;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Mmate,
    Claude,
    Off,
}

impl Mode {
    pub fn parse(text: &str) -> Option<Mode> {
        match text.trim() {
            "mmate" => Some(Mode::Mmate),
            "claude" => Some(Mode::Claude),
            "off" => Some(Mode::Off),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Mode::Mmate => "mmate",
            Mode::Claude => "claude",
            Mode::Off => "off",
        }
    }
}

fn session_file(id: &str) -> Option<PathBuf> {
    // The id becomes a file name: only what a UUID holds.
    (!id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| state_dir().join("modes").join(id))
}

fn global_file() -> PathBuf {
    state_dir().join("mode")
}

fn read(path: &PathBuf) -> Option<Mode> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| Mode::parse(&t))
}

/// Session override, else the global file, else `mmate`. Unreadable or unknown content means the default.
pub fn effective(session: Option<&str>) -> Mode {
    session
        .and_then(session_file)
        .and_then(|f| read(&f))
        .or_else(|| read(&global_file()))
        .unwrap_or(Mode::Mmate)
}

/// Mode the shim applies at launch: the environment wins over the global file.
pub fn at_launch() -> Mode {
    std::env::var("MMATE_MODE")
        .ok()
        .and_then(|v| Mode::parse(&v))
        .unwrap_or_else(|| effective(None))
}

pub fn set(mode: Option<Mode>, session: Option<&str>) -> Result<(), String> {
    let path = match session {
        Some(id) => session_file(id).ok_or_else(|| {
            format!(
                "\"{id}\" is not a session id: one is up to 64 letters, digits and dashes, like Claude Code's 3f2b9c1e-8d4a-4b6f-9e2d-7a1c5b8e0f34"
            )
        })?,
        None => global_file(),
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
        assert_eq!(Mode::parse(" claude\n"), Some(Mode::Claude));
        assert_eq!(Mode::parse("mmate"), Some(Mode::Mmate));
        assert_eq!(Mode::parse("models"), None);
        assert_eq!(Mode::parse("nope"), None);
        let body = serde_json::json!({ "metadata": { "user_id": "{\"session_id\":\"abc\"}" } });
        assert_eq!(session_of(&body).as_deref(), Some("abc"));
        assert_eq!(session_of(&serde_json::json!({})), None);
    }

    #[test]
    fn session_ids_cannot_escape_the_state_dir() {
        assert!(session_file("../x").is_none());
        assert!(session_file("ok-1").is_some());
    }
}
