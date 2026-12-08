//! Which model a Claude Code request is for: a delegate id, a picker entry, or a handle.

use super::mode::{self, Mode};
use super::settings::DELEGATE_IDS;
use crate::config::Config;
use serde_json::Value;

pub enum Route {
    /// Claude itself, with the model id to send (`None`: as the client asked).
    Native(Option<String>),
    /// A configured model, and the Claude model to answer from if its provider fails (opt-in).
    Tap {
        handle: String,
        fallback: Option<String>,
    },
}

pub fn route(cfg: &Config, body: &Value) -> Route {
    let model = body["model"].as_str().unwrap_or("");
    let s = &cfg.harnesses.claude;
    if let Some((alias, _)) = DELEGATE_IDS.iter().find(|(_, id)| *id == model) {
        let claude = s.native.get(alias).cloned().expect("known alias");
        let session = mode::session_of(body);
        let target = s
            .delegate
            .as_ref()
            .and_then(|d| d.get(alias))
            .filter(|_| mode::effective(session.as_deref()) != Mode::Claude);
        return match target {
            Some(handle) => Route::Tap {
                handle: handle.clone(),
                fallback: s.fallback_to_claude.then_some(claude),
            },
            None => Route::Native(Some(claude)),
        };
    }
    let handle = s.picker.get(model).map(String::as_str).unwrap_or(model);
    Route::Tap {
        handle: handle.into(),
        fallback: None,
    }
}
