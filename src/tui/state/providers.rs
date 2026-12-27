//! The Providers tab: add, edit and remove a provider, store, replace and forget a key. A form is a
//! popup that takes every key while it is open, so `q`, `j` and the digits are typed, not obeyed.
//!
//! A key goes from the form's field to `credentials.json` in this process, never through a command's
//! arguments (which any program of the user can list) and never into the config. ADR 0023 has the
//! choices.

use super::{App, Staged, stage_config};
use crate::tui::data::{self, ProviderRow, RowKind};
use crate::tui::input::Input;
use mmate::auth;
use mmate::config::{self, Config, ProviderEdit};
use ratatui::crossterm::event::{KeyCode, KeyEvent};
use std::collections::BTreeSet;

/// Under the key field: where the key goes, and where it does not.
const KEY_HINT: &str = "typed or pasted, shown as dots, kept in the OS keychain (or mmate's credentials.json) and never in the config";

/// The APIs a provider can speak, in the order the form cycles them.
pub const APIS: [&str; 4] = ["chat", "messages", "responses", "gemini"];

/// What the form starts from. A preset only fills fields in: every one can be changed.
pub struct Preset {
    pub title: &'static str,
    pub what: &'static str,
    pub name: &'static str,
    pub api: &'static str,
    pub base_url: &'static str,
    /// The provider needs a key, so its credential is named after it.
    pub key: bool,
    /// What the form shows beside an empty base URL.
    pub example: &'static str,
}

pub const PRESETS: [Preset; 6] = [
    Preset {
        title: "OpenRouter",
        what: "chat · hundreds of models, one key",
        name: "openrouter",
        api: "chat",
        base_url: "https://openrouter.ai/api/v1",
        key: true,
        example: "",
    },
    Preset {
        title: "Ollama",
        what: "chat · models on this machine, no key",
        name: "ollama",
        api: "chat",
        base_url: "http://localhost:11434/v1",
        key: false,
        example: "",
    },
    Preset {
        title: "Google Gemini",
        what: "gemini · Google's own API, with a key from AI Studio",
        name: "gemini",
        api: "gemini",
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        key: true,
        example: "",
    },
    Preset {
        title: "OpenAI-compatible endpoint",
        what: "chat · OpenAI, a gateway, vLLM, LM Studio: you give the URL",
        name: "",
        api: "chat",
        base_url: "",
        key: true,
        example: "https://api.openai.com/v1",
    },
    Preset {
        title: "Anthropic-compatible endpoint",
        what: "messages · a gateway that speaks Claude's API: you give the URL",
        name: "",
        api: "messages",
        base_url: "",
        key: true,
        example: "https://llm.example.com",
    },
    Preset {
        title: "Custom",
        what: "start empty and choose the API yourself (chat, messages, responses or gemini)",
        name: "",
        api: "chat",
        base_url: "",
        key: true,
        example: "",
    },
];

pub enum Popup {
    Pick(usize),
    Form(Form),
    Confirm(Confirm),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Id {
    Name,
    Api,
    Url,
    Credential,
    Key,
}

#[derive(Debug)]
pub struct Field {
    pub id: Id,
    pub label: &'static str,
    /// Shown under the field while it has the cursor.
    pub hint: String,
    pub input: Input,
    /// Shown, not typed in.
    pub locked: bool,
}

#[derive(Debug)]
pub enum Intent {
    Add,
    Edit(String),
    /// Store a key under a credential; `Some` when it is for a provider, which will name it.
    Key(Option<String>),
}

#[derive(Debug)]
pub struct Form {
    pub title: String,
    pub intent: Intent,
    pub fields: Vec<Field>,
    pub focus: usize,
    pub error: Option<String>,
    /// The credential is still the name the provider is being given: it follows what is typed.
    follows: bool,
}

pub enum Next {
    Stay,
    Cancel,
    Submit,
}

impl Form {
    fn field(&self, id: Id) -> Option<&Field> {
        self.fields.iter().find(|f| f.id == id)
    }

    /// What a field holds, trimmed; empty when the form has no such field.
    pub fn value(&self, id: Id) -> &str {
        self.field(id).map_or("", |f| f.input.text().trim())
    }

    fn focusable(&self) -> Vec<usize> {
        (0..self.fields.len())
            .filter(|i| !self.fields[*i].locked)
            .collect()
    }

    fn move_focus(&mut self, delta: isize) {
        let order = self.focusable();
        let at = order.iter().position(|i| *i == self.focus).unwrap_or(0);
        let to = (at as isize + delta).clamp(0, order.len() as isize - 1);
        if let Some(i) = order.get(to as usize) {
            self.focus = *i;
        }
    }

    fn on_last(&self) -> bool {
        self.focusable().last() == Some(&self.focus)
    }

    /// Puts the cursor on the first field that has to be filled in, else on the last, so Enter saves.
    fn focus_first_empty(&mut self) {
        let needs = |f: &Field| matches!(f.id, Id::Name | Id::Url) && f.input.is_empty();
        let order = self.focusable();
        self.focus = order
            .iter()
            .copied()
            .find(|i| needs(&self.fields[*i]))
            .or(order.last().copied())
            .unwrap_or(0);
    }

    pub fn key(&mut self, key: KeyEvent) -> Next {
        match key.code {
            KeyCode::Esc => return Next::Cancel,
            KeyCode::Tab | KeyCode::Down => self.move_focus(1),
            KeyCode::BackTab | KeyCode::Up => self.move_focus(-1),
            KeyCode::Enter if self.on_last() => return Next::Submit,
            KeyCode::Enter => self.move_focus(1),
            _ => self.edit(key),
        }
        Next::Stay
    }

    fn edit(&mut self, key: KeyEvent) {
        let Some(field) = self.fields.get_mut(self.focus) else {
            return;
        };
        if field.locked {
            return;
        }
        let id = field.id;
        let touched = if id == Id::Api {
            let at = APIS
                .iter()
                .position(|a| *a == field.input.text())
                .unwrap_or(0);
            let to = match key.code {
                KeyCode::Left => (at + APIS.len() - 1) % APIS.len(),
                KeyCode::Right | KeyCode::Char(' ') => (at + 1) % APIS.len(),
                _ => return,
            };
            field.input = Input::new(APIS[to], false);
            true
        } else {
            field.input.key(key)
        };
        if touched {
            self.error = None;
            self.after_edit(id);
        }
    }

    pub fn paste(&mut self, text: &str) {
        let Some(field) = self.fields.get_mut(self.focus) else {
            return;
        };
        if field.locked || field.id == Id::Api {
            return;
        }
        let id = field.id;
        field.input.paste(text);
        self.error = None;
        self.after_edit(id);
    }

    /// Keeps the credential named like the provider until someone names it differently.
    fn after_edit(&mut self, id: Id) {
        match id {
            Id::Name if self.follows => {
                let name = self.value(Id::Name).to_string();
                if let Some(f) = self.fields.iter_mut().find(|f| f.id == Id::Credential) {
                    f.input = Input::new(&name, false);
                }
            }
            Id::Credential => self.follows = false,
            _ => {}
        }
    }
}

pub enum ConfirmIntent {
    /// Take a provider out of the config; `forget` also deletes the key only it used.
    Remove {
        name: String,
        forget: Option<String>,
    },
    Forget(String),
}

pub struct Confirm {
    pub title: String,
    pub lines: Vec<String>,
    pub intent: ConfirmIntent,
    pub error: Option<String>,
}

impl App {
    /// The row the cursor is on, else the first.
    pub fn provider(&self) -> Option<&ProviderRow> {
        let rows = &self.snap.providers;
        self.sel_provider
            .as_ref()
            .and_then(|k| rows.iter().find(|r| &r.key == k))
            .or_else(|| rows.first())
    }

    pub(super) fn providers_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('a') => self.popup = Some(Popup::Pick(0)),
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Char('e') | KeyCode::Enter => self.open_edit(),
            KeyCode::Char('s') => self.open_key(),
            KeyCode::Char('S') => self.open_forget(),
            KeyCode::Char('x') | KeyCode::Delete => self.open_remove(),
            _ => {}
        }
    }

    /// The row to change, or why it cannot be changed here.
    fn row_to_change(&mut self, what: &str) -> Option<ProviderRow> {
        let Some(row) = self.provider().cloned() else {
            self.say("no provider yet: press a to add one", true);
            return None;
        };
        if let RowKind::Brought(from) = row.kind {
            self.say(
                format!("{} comes from {from}: {what} there", row.name),
                true,
            );
            return None;
        }
        Some(row)
    }

    fn open_edit(&mut self) {
        let Some(row) = self.row_to_change("change it") else {
            return;
        };
        if row.kind == RowKind::KeyOnly {
            return self.open_key();
        }
        let stored = self.credential_note(&row);
        let mut form = Form {
            title: format!("Edit provider {}", row.name),
            intent: Intent::Edit(row.name.clone()),
            fields: vec![
                field(
                    Id::Name,
                    "Name",
                    "a name cannot change: models point at it",
                    &row.name,
                    true,
                ),
                field(
                    Id::Api,
                    "API",
                    "←/→ chooses: chat, responses (OpenAI), messages (Claude) or gemini",
                    row.api,
                    false,
                ),
                field(
                    Id::Url,
                    "Base URL",
                    "the root the API's paths are added to",
                    &row.base_url,
                    false,
                ),
                field(
                    Id::Credential,
                    "Credential",
                    "the name its key is stored under; empty for no key",
                    row.credential.as_deref().unwrap_or(""),
                    false,
                ),
                secret(&stored),
            ],
            focus: 0,
            error: None,
            follows: false,
        };
        form.focus = 2;
        self.popup = Some(Popup::Form(form));
    }

    fn open_key(&mut self) {
        let Some(row) = self.row_to_change("sign in") else {
            return;
        };
        let (credential, locked) = match &row.credential {
            Some(c) => (c.clone(), true),
            None => (row.name.clone(), false),
        };
        if auth::reserved(&credential) {
            self.say(
                format!("{credential} is a login of another program: sign in there"),
                true,
            );
            return;
        }
        let owner = (row.kind == RowKind::Yours).then(|| row.name.clone());
        let stored = self.credential_note(&row);
        let title = if row.stored.is_some() {
            format!("Replace the key {credential}")
        } else {
            format!("Store a key for {}", row.name)
        };
        let mut form = Form {
            title,
            intent: Intent::Key(owner),
            fields: vec![
                field(
                    Id::Credential,
                    "Credential",
                    "the name the key is stored under",
                    &credential,
                    locked,
                ),
                secret(&stored),
            ],
            focus: 0,
            error: None,
            follows: false,
        };
        form.focus = form.fields.len() - 1;
        self.popup = Some(Popup::Form(form));
    }

    /// What the key field says about the key already stored: its value never.
    fn credential_note(&self, row: &ProviderRow) -> String {
        match &row.stored {
            Some(c) if c.has_key => format!(
                "a key is stored as \"{}\": paste another to replace it, leave empty to keep it",
                c.name
            ),
            _ => KEY_HINT.to_string(),
        }
    }

    fn open_forget(&mut self) {
        let Some(row) = self.row_to_change("sign out") else {
            return;
        };
        let Some(credential) = row.credential.clone().filter(|_| row.stored.is_some()) else {
            self.say(format!("{} has no stored key to forget", row.name), true);
            return;
        };
        if auth::reserved(&credential) {
            self.say(
                format!("{credential} is a login of another program: sign out there"),
                true,
            );
            return;
        }
        let mut lines = vec![format!(
            "Forget the key stored as \"{credential}\"? It cannot be recovered."
        )];
        lines.extend(users_line(&row.users));
        self.popup = Some(Popup::Confirm(Confirm {
            title: "Forget a key".into(),
            lines,
            intent: ConfirmIntent::Forget(credential),
            error: None,
        }));
    }

    fn open_remove(&mut self) {
        let Some(row) = self.row_to_change("remove it") else {
            return;
        };
        if row.kind == RowKind::KeyOnly {
            return self.open_forget();
        }
        let mut lines = vec![format!("Remove provider {} from the config?", row.name)];
        // The models it lists go with it; one of yours that names it makes the config refuse.
        let yours: Vec<&str> = self
            .snap
            .models
            .iter()
            .filter(|m| m.provider == row.name && m.source == "yours")
            .map(|m| m.handle.as_str())
            .collect();
        if !yours.is_empty() {
            lines.push(format!(
                "Models of yours name it: {}. The config refuses to lose them, so change or remove them first.",
                yours.join(", ")
            ));
        } else if row.models > 0 {
            lines.push(format!("Its {} models go with it.", row.models));
        }
        // The key goes with it only when nothing else uses it and it is a key mmate stores.
        let forget = row.credential.clone().filter(|c| {
            row.stored.is_some() && row.users == [row.name.clone()] && !auth::reserved(c)
        });
        if let Some(c) = &forget {
            lines.push(format!("Its key \"{c}\" is used by no other provider."));
        } else if row.users.len() > 1 {
            lines.extend(users_line(&row.users));
        }
        self.popup = Some(Popup::Confirm(Confirm {
            title: "Remove a provider".into(),
            lines,
            intent: ConfirmIntent::Remove {
                name: row.name,
                forget,
            },
            error: None,
        }));
    }

    pub(super) fn open_form(&mut self, preset: &Preset) {
        let credential = if preset.key { preset.name } else { "" };
        let mut form = Form {
            title: format!("Add a provider: {}", preset.title),
            intent: Intent::Add,
            fields: vec![
                field(
                    Id::Name,
                    "Name",
                    "how its models are named: provider/<name>/<id>. Letters, digits, . _ -",
                    preset.name,
                    false,
                ),
                field(
                    Id::Api,
                    "API",
                    "←/→ chooses: chat, responses (OpenAI), messages (Claude) or gemini",
                    preset.api,
                    false,
                ),
                field(
                    Id::Url,
                    "Base URL",
                    &if preset.example.is_empty() {
                        "the root the API's paths are added to".to_string()
                    } else {
                        format!(
                            "the root the API's paths are added to, like {}",
                            preset.example
                        )
                    },
                    preset.base_url,
                    false,
                ),
                field(
                    Id::Credential,
                    "Credential",
                    "the name its key is stored under; empty for no key",
                    credential,
                    false,
                ),
                secret(KEY_HINT),
            ],
            focus: 0,
            error: None,
            follows: preset.key,
        };
        form.focus_first_empty();
        self.popup = Some(Popup::Form(form));
    }

    /// Every key while a popup is open.
    pub(super) fn popup_key(&mut self, key: KeyEvent) {
        match self.popup.take() {
            None => {}
            Some(Popup::Pick(at)) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Up | KeyCode::Char('k') => {
                    self.popup = Some(Popup::Pick(at.saturating_sub(1)))
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.popup = Some(Popup::Pick((at + 1).min(PRESETS.len() - 1)));
                }
                KeyCode::Char(c @ '1'..='9') if (c as usize - '1' as usize) < PRESETS.len() => {
                    self.open_form(&PRESETS[c as usize - '1' as usize]);
                }
                KeyCode::Enter => self.open_form(&PRESETS[at]),
                _ => self.popup = Some(Popup::Pick(at)),
            },
            Some(Popup::Form(mut form)) => match form.key(key) {
                Next::Stay => self.popup = Some(Popup::Form(form)),
                Next::Cancel => {}
                Next::Submit => match self.apply_form(&form) {
                    Ok(done) => self.say(done, false),
                    Err(e) => {
                        form.error = Some(e);
                        self.popup = Some(Popup::Form(form));
                    }
                },
            },
            Some(Popup::Confirm(mut c)) => {
                let can_forget = matches!(
                    &c.intent,
                    ConfirmIntent::Remove {
                        forget: Some(_),
                        ..
                    }
                );
                let forget_too = match key.code {
                    // Not Enter: what is lost here cannot be recovered, and a pasted line ends with one.
                    KeyCode::Char('y' | 'Y') => false,
                    KeyCode::Char('k' | 'K') if can_forget => true,
                    KeyCode::Char('n' | 'N') | KeyCode::Esc => return,
                    _ => {
                        self.popup = Some(Popup::Confirm(c));
                        return;
                    }
                };
                match self.apply_confirm(&c.intent, forget_too) {
                    Ok(done) => self.say(done, false),
                    Err(e) => {
                        c.error = Some(e);
                        self.popup = Some(Popup::Confirm(c));
                    }
                }
            }
        }
    }

    /// A paste goes to the field that has the cursor, and nowhere else: pasted text is never a command.
    pub fn paste(&mut self, text: &str) {
        match &mut self.popup {
            Some(Popup::Form(form)) => form.paste(text),
            Some(_) => {}
            None if self.filtering => self.filter.extend(text.chars().filter(|c| !c.is_control())),
            None => {}
        }
    }

    /// The providers the config file or the loaded config knows, for a name that is taken.
    fn known_providers(&self) -> BTreeSet<String> {
        let mut known = std::fs::read_to_string(&self.config_path)
            .map(|t| config::own_provider_names(&t))
            .unwrap_or_default();
        if let Ok(cfg) = &self.snap.config {
            known.extend(cfg.providers.keys().cloned());
        }
        known
    }

    fn apply_form(&mut self, form: &Form) -> Result<String, String> {
        let credential = form.value(Id::Credential);
        let raw_key = form.field(Id::Key).map_or("", |f| f.input.text());
        let key = if raw_key.trim().is_empty() {
            None
        } else {
            Some(auth::valid_key(raw_key)?.to_string())
        };
        let check_credential = || -> Result<(), String> {
            if !credential.is_empty() {
                auth::valid_name(credential).map_err(|e| format!("credential: {e}"))?;
            }
            if key.is_some() {
                if credential.is_empty() {
                    return Err(
                        "name the credential the key is stored under, or leave the key empty"
                            .into(),
                    );
                }
                if auth::reserved(credential) {
                    return Err(format!(
                        "{credential} is a login of another program, so a key cannot be stored under it"
                    ));
                }
            }
            Ok(())
        };
        match &form.intent {
            Intent::Key(owner) => {
                check_credential()?;
                let Some(key) = key else {
                    return Err("paste the key, or press Esc to cancel".into());
                };
                // A provider that names no key yet comes to name this one; its other settings are not rewritten.
                let names_it = owner.as_ref().filter(|name| {
                    self.snap.providers.iter().any(|r| {
                        &&r.name == name
                            && r.kind == RowKind::Yours
                            && r.credential.as_deref() != Some(credential)
                    })
                });
                let change = names_it.map(|name| {
                    let (name, credential) = (name.clone(), credential.to_string());
                    move |text: &str| config::set_credential(text, &name, &credential)
                });
                self.write(change, Some((credential, &key)))?;
                self.after_write(true);
                Ok(format!("stored the key \"{credential}\""))
            }
            Intent::Add | Intent::Edit(_) => {
                let name = match &form.intent {
                    Intent::Edit(n) => n.as_str(),
                    _ => form.value(Id::Name),
                };
                if matches!(form.intent, Intent::Add) {
                    auth::valid_name(name).map_err(|e| format!("name: {e}"))?;
                    if self.known_providers().contains(name) {
                        return Err(format!("a provider named \"{name}\" already exists"));
                    }
                }
                let url = form.value(Id::Url);
                check_url(url)?;
                check_credential()?;
                if key.is_some() {
                    self.refuse_taken_key(name, credential)?;
                }
                let edit = ProviderEdit {
                    api: form.value(Id::Api),
                    base_url: url,
                    credential: (!credential.is_empty()).then_some(credential),
                };
                let change = |text: &str| config::set_provider(text, name, &edit);
                self.write(Some(change), key.as_deref().map(|k| (credential, k)))?;
                self.after_write(true);
                let verb = if matches!(form.intent, Intent::Add) {
                    "added"
                } else {
                    "changed"
                };
                let stored = match (&key, edit_credential_stored(self, credential)) {
                    (Some(_), _) => format!(" and stored the key \"{credential}\""),
                    (None, false) if !credential.is_empty() => {
                        format!(": no key stored as \"{credential}\" yet, press s")
                    }
                    _ => String::new(),
                };
                Ok(format!(
                    "{verb} provider {name}{stored}; loading its models"
                ))
            }
        }
    }

    /// A key typed with the name of a credential that holds one would replace it for every provider that
    /// uses it, with a word in a toast to say so: that is what `s` on the provider is for.
    fn refuse_taken_key(&self, provider: &str, credential: &str) -> Result<(), String> {
        let stored = self.snap.providers.iter().find(|r| {
            r.stored
                .as_ref()
                .is_some_and(|c| c.name == credential && c.has_key)
        });
        let own = self
            .snap
            .providers
            .iter()
            .find(|r| r.name == provider && r.kind == RowKind::Yours)
            .and_then(|r| r.credential.as_deref());
        match stored {
            Some(row) if own != Some(credential) => Err(format!(
                "a key is already stored as \"{credential}\"{}: leave the key empty to use it, or name another credential. \
                 To replace it, press s on a provider that uses it",
                match row.users.as_slice() {
                    [] => String::new(),
                    users => format!(" and {} use it", users.join(", ")),
                }
            )),
            _ => Ok(()),
        }
    }

    fn apply_confirm(
        &mut self,
        intent: &ConfirmIntent,
        forget_too: bool,
    ) -> Result<String, String> {
        match intent {
            ConfirmIntent::Remove { name, forget } => {
                // The config first: it is tried, and refused when a model of yours still names the provider.
                let staged = stage_config(&self.config_path, |text| {
                    config::remove_provider(text, name)
                })?;
                if let Some(s) = staged {
                    s.commit()?;
                }
                let mut said = format!("removed provider {name}");
                if let (true, Some(c)) = (forget_too, forget) {
                    // The provider is gone either way; its key is then a row of its own, to forget with S.
                    match auth::remove_at(&self.credentials_path, c) {
                        Ok(_) => said += &format!(" and its key \"{c}\""),
                        Err(e) => self.warning = Some(format!("key \"{c}\": {e}")),
                    }
                }
                self.after_write(false);
                Ok(said)
            }
            ConfirmIntent::Forget(credential) => {
                let removed = auth::remove_at(&self.credentials_path, credential);
                // Even after an error: the file may have changed before the keychain failed.
                self.after_write(false);
                if !removed? {
                    return Err(format!("no key is stored as \"{credential}\""));
                }
                Ok(format!("forgot the key \"{credential}\""))
            }
        }
    }

    /// The config change first, tried on a copy, then the key, then the config in place: a change the
    /// config refuses stores no key, and a key that cannot be stored leaves the config as it was.
    fn write(
        &mut self,
        change: Option<impl FnOnce(&str) -> Result<String, String>>,
        key: Option<(&str, &str)>,
    ) -> Result<(), String> {
        let staged: Option<Staged> = match change {
            Some(change) => stage_config(&self.config_path, change)?,
            None => None,
        };
        if let Some((credential, key)) = key {
            let stored = auth::save_at(&self.credentials_path, credential, auth::from_key(key))?;
            self.warning = stored;
        }
        match staged {
            Some(s) => s.commit(),
            None => Ok(()),
        }
    }

    /// Shows what was written at once, drops what `doctor` found about keys, and asks the providers for
    /// their models, which is what a new provider or a new key is for.
    fn after_write(&mut self, models: bool) {
        let _ = std::fs::remove_file(self.credentials_path.with_file_name("doctor.json"));
        self.wrote_at = mmate::router::now_ms();
        self.reload();
        if models {
            self.refresh();
        }
    }

    /// Reads the config and the credentials again, so a change shows now and not with the next snapshot.
    pub(super) fn reload(&mut self) {
        let config = Config::load(&self.config_path);
        let mut files = data::Files::read(&self.config_path, &self.credentials_path);
        files.list_errors = config
            .as_ref()
            .ok()
            .map(data::list_errors)
            .unwrap_or_default();
        let path = self.credentials_path.clone();
        let no_key = move |cfg: &Config, name: &str| {
            let p = cfg.providers.get(name)?;
            auth::missing_key_at(&path, name, p)
        };
        if let Ok(cfg) = &config {
            self.snap.models = data::models(cfg, &self.snap.reqs, &no_key);
            self.snap.providers = data::providers(cfg, &files, &no_key);
        } else {
            self.snap.models.clear();
            self.snap.providers.clear();
        }
        self.snap.credentials_error = files.credentials_error;
        self.snap.config = config;
    }
}

fn edit_credential_stored(app: &App, credential: &str) -> bool {
    app.snap.providers.iter().any(|r| {
        r.stored
            .as_ref()
            .is_some_and(|c| c.name == credential && c.has_key)
    })
}

fn field(id: Id, label: &'static str, hint: &str, value: &str, locked: bool) -> Field {
    Field {
        id,
        label,
        hint: hint.to_string(),
        input: Input::new(value, false),
        locked,
    }
}

fn secret(hint: &str) -> Field {
    Field {
        id: Id::Key,
        label: "Key",
        hint: hint.to_string(),
        input: Input::new("", true),
        locked: false,
    }
}

fn users_line(users: &[String]) -> Option<String> {
    (!users.is_empty()).then(|| {
        format!(
            "Used by: {}. They report a missing key until another is stored.",
            users.join(", ")
        )
    })
}

/// `http://` or `https://` and a host, with no space in it: the rest is for the router to find out.
fn check_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or("base URL: it starts with http:// or https://")?;
    if rest.is_empty() || rest.starts_with('/') || url.chars().any(char::is_whitespace) {
        return Err("base URL: it needs a host and has no spaces".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests_support::{app, press};
    use super::super::{Msg, Tab};
    use super::*;
    use crate::tui::data::KeyState;
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState, KeyModifiers};
    use std::path::Path;

    /// What the tests type as a key; nothing else in a test looks like it.
    const SECRET: &str = "sk-or-v1-S3cr3tK3y-0123456789";
    const BASE: &str = r#"{
  // mine
  "sources": { "codex": false, "opencode": false },
  "providers": {
    "gw": { "api": "messages", "baseUrl": "https://gw.example.com", "auth": { "credential": "gw" }, "headers": { "x-user": "me" } }
  },
  "models": { "a": { "provider": "gw", "id": "LARGE" } }
}"#;

    fn app_with(config: &str) -> App {
        let mut a = app("");
        std::fs::write(&a.config_path, config).unwrap();
        a.reload();
        a.key(press(KeyCode::Char('4')));
        assert_eq!(a.tab, Tab::Providers);
        a
    }

    fn typed(a: &mut App, text: &str) {
        for c in text.chars() {
            a.key(press(KeyCode::Char(c)));
        }
    }

    fn ctrl(a: &mut App, c: char) {
        a.key(KeyEvent {
            code: KeyCode::Char(c),
            modifiers: KeyModifiers::CONTROL,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        });
    }

    fn config_of(a: &App) -> String {
        std::fs::read_to_string(&a.config_path).unwrap()
    }

    fn key_of(a: &App, name: &str) -> Option<String> {
        auth::stored_key_at(&a.credentials_path, name)
    }

    /// The error a form shows, or a failure that says what is on screen instead.
    fn form_error(a: &App) -> String {
        match &a.popup {
            Some(Popup::Form(f)) => f
                .error
                .clone()
                .unwrap_or_else(|| format!("no error: {f:?}")),
            Some(Popup::Confirm(c)) => c.error.clone().unwrap_or_else(|| "no error".into()),
            _ => "no form is open".into(),
        }
    }

    /// Opens the Custom form and fills it: a name, a URL, a credential (`None` keeps the one that
    /// follows the name; `Some("")` clears it) and a key, then asks to save.
    fn add(a: &mut App, name: &str, url: &str, credential: Option<&str>, key: &str) {
        a.key(press(KeyCode::Char('a')));
        a.key(press(KeyCode::Char('5')));
        typed(a, name);
        a.key(press(KeyCode::Tab));
        a.key(press(KeyCode::Tab));
        typed(a, url);
        a.key(press(KeyCode::Tab));
        if let Some(c) = credential {
            ctrl(a, 'u');
            typed(a, c);
        }
        a.key(press(KeyCode::Tab));
        typed(a, key);
        a.key(press(KeyCode::Enter));
    }

    /// Every file under `dir` whose bytes hold `needle`.
    fn files_with(dir: &Path, needle: &str) -> Vec<String> {
        let mut found = vec![];
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(files_with(&path, needle));
            } else if std::fs::read(&path)
                .is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle.as_bytes()))
            {
                found.push(path.file_name().unwrap().to_string_lossy().into_owned());
            }
        }
        found
    }

    #[test]
    fn a_provider_is_added_from_a_preset_with_its_key_and_only_the_credentials_file_holds_the_key()
    {
        let mut a = app_with(BASE);
        a.key(press(KeyCode::Char('a')));
        assert!(matches!(a.popup, Some(Popup::Pick(0))));
        a.key(press(KeyCode::Enter));
        // OpenRouter fills in the name, the API, the URL and the credential: the cursor waits on the key.
        let Some(Popup::Form(form)) = &a.popup else {
            panic!("no form");
        };
        assert_eq!(form.fields[form.focus].id, Id::Key);
        assert_eq!(form.value(Id::Credential), "openrouter");
        typed(&mut a, SECRET);
        a.key(press(KeyCode::Enter));
        assert!(a.popup.is_none(), "{}", form_error(&a));

        let text = config_of(&a);
        assert!(
            text.contains("// mine") && text.contains("x-user"),
            "{text}"
        );
        let cfg = Config::load(&a.config_path).unwrap();
        let p = &cfg.providers["openrouter"];
        assert_eq!(
            (p.base_url.as_str(), p.auth.credential.as_deref()),
            ("https://openrouter.ai/api/v1", Some("openrouter"))
        );
        assert_eq!(key_of(&a, "openrouter").as_deref(), Some(SECRET));
        let row = a
            .snap
            .providers
            .iter()
            .find(|r| r.name == "openrouter")
            .unwrap();
        assert_eq!(
            (row.state.clone(), row.kind),
            (KeyState::Stored, RowKind::Yours)
        );
        assert!(a.busy.contains("refresh"), "its models are asked for");
        // The key is in one file of the whole folder, and nowhere a person or a log can read it.
        let root = a.config_path.parent().unwrap();
        assert_eq!(files_with(root, SECRET), ["credentials.json"]);
        let said = a.toast().unwrap().text.clone();
        assert!(
            !said.contains(SECRET) && said.contains("added provider openrouter"),
            "{said}"
        );
        assert!(!format!("{:?}", a.snap).contains(SECRET));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&a.credentials_path)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_first_provider_creates_the_config_and_its_folder() {
        let mut a = app("");
        a.config_path = a
            .config_path
            .parent()
            .unwrap()
            .join("new")
            .join("config.jsonc");
        a.reload();
        assert!(a.snap.config.is_err());
        a.key(press(KeyCode::Char('4')));
        a.key(press(KeyCode::Char('a')));
        a.key(press(KeyCode::Char('2')));
        // Ollama needs no key: Enter saves.
        a.key(press(KeyCode::Enter));
        assert!(a.popup.is_none(), "{}", form_error(&a));
        let cfg = Config::load(&a.config_path).unwrap();
        assert_eq!(
            cfg.providers["ollama"].base_url,
            "http://localhost:11434/v1"
        );
        assert!(cfg.providers["ollama"].auth.credential.is_none());
        assert!(
            auth::list_at(&a.credentials_path).unwrap().is_empty(),
            "no key was given, so nothing is stored"
        );
    }

    #[test]
    fn a_form_that_would_break_the_config_or_the_key_is_refused_and_nothing_is_written() {
        let mut a = app_with(BASE);
        let before = config_of(&a);
        let cases: [(&str, &str, Option<&str>, &str, &str); 6] = [
            ("gw", "https://x.example.com", None, "", "already exists"),
            ("a b", "https://x.example.com", None, "", "name:"),
            ("x", "ftp://x.example.com", None, "", "http://"),
            ("x", "https://", None, "", "needs a host"),
            (
                "x",
                "https://x.example.com",
                Some(""),
                SECRET,
                "name the credential",
            ),
            (
                "x",
                "https://x.example.com",
                None,
                "sk-or-v1-S3cr3tK3y 0123",
                "space",
            ),
        ];
        for (name, url, credential, key, want) in cases {
            add(&mut a, name, url, credential, key);
            let e = form_error(&a);
            assert!(e.contains(want), "{name} {url}: {e}");
            assert!(
                !e.contains("S3cr3tK3y"),
                "an error never quotes the key: {e}"
            );
            assert!(
                matches!(a.popup, Some(Popup::Form(_))),
                "the form stays open to be fixed"
            );
            assert_eq!(config_of(&a), before);
            assert!(auth::list_at(&a.credentials_path).unwrap().is_empty());
            assert!(!a.config_path.with_extension("jsonc.tmp").exists());
            a.key(press(KeyCode::Esc));
            assert!(a.popup.is_none());
        }
        // A credential name that is a login of another program takes no key.
        add(
            &mut a,
            "x",
            "https://x.example.com",
            Some("claude-code"),
            SECRET,
        );
        assert!(form_error(&a).contains("login of another program"));
        assert!(
            !a.busy.contains("refresh"),
            "a refused change asks for nothing"
        );
    }

    #[test]
    fn a_provider_is_edited_with_its_other_settings_kept_and_the_key_left_alone_when_empty() {
        let mut a = app_with(BASE);
        auth::save_at(&a.credentials_path, "gw", auth::from_key(SECRET)).unwrap();
        a.reload();
        a.key(press(KeyCode::Char('e')));
        let Some(Popup::Form(form)) = &a.popup else {
            panic!("no form");
        };
        assert_eq!(
            form.fields[form.focus].id,
            Id::Url,
            "the name cannot change"
        );
        assert!(form.fields[0].locked);
        ctrl(&mut a, 'u');
        typed(&mut a, "https://gw2.example.com/");
        // The API cycles with the arrow keys; the key field is left empty.
        a.key(press(KeyCode::BackTab));
        a.key(press(KeyCode::Right));
        a.key(press(KeyCode::Tab));
        a.key(press(KeyCode::Tab));
        a.key(press(KeyCode::Tab));
        a.key(press(KeyCode::Enter));
        assert!(a.popup.is_none(), "{}", form_error(&a));
        let text = config_of(&a);
        assert!(
            text.contains("x-user") && text.contains("// mine"),
            "{text}"
        );
        let cfg = Config::load(&a.config_path).unwrap();
        assert_eq!(cfg.providers["gw"].base_url, "https://gw2.example.com");
        assert_eq!(
            key_of(&a, "gw").as_deref(),
            Some(SECRET),
            "an empty key keeps the stored one"
        );
        assert!(a.busy.contains("refresh"));
    }

    #[test]
    fn a_provider_a_model_still_names_is_not_removed_and_one_nothing_names_goes_with_its_key() {
        let mut a = app_with(BASE);
        auth::save_at(&a.credentials_path, "gw", auth::from_key(SECRET)).unwrap();
        a.reload();
        let before = config_of(&a);
        a.key(press(KeyCode::Char('x')));
        let Some(Popup::Confirm(c)) = &a.popup else {
            panic!("no question");
        };
        assert!(
            c.lines
                .iter()
                .any(|l| l.contains("\"gw\" is used by no other provider")),
            "{:?}",
            c.lines
        );
        a.key(press(KeyCode::Char('k')));
        let e = form_error(&a);
        assert!(
            e.contains("not written") && e.contains("models.a.provider"),
            "{e}"
        );
        assert_eq!(config_of(&a), before, "the config is as it was");
        assert_eq!(
            key_of(&a, "gw").as_deref(),
            Some(SECRET),
            "and the key stays"
        );
        a.key(press(KeyCode::Esc));

        // The model goes (by hand, here), and the provider can go with its key.
        std::fs::write(
            &a.config_path,
            before.replace(
                r#""models": { "a": { "provider": "gw", "id": "LARGE" } }"#,
                r#""models": {}"#,
            ),
        )
        .unwrap();
        a.reload();
        a.key(press(KeyCode::Char('x')));
        a.key(press(KeyCode::Char('k')));
        assert!(a.popup.is_none(), "{}", form_error(&a));
        assert!(Config::load(&a.config_path).unwrap().providers.is_empty());
        assert!(config_of(&a).contains("// mine"));
        assert_eq!(key_of(&a, "gw"), None);
        assert!(a.snap.providers.is_empty());
    }

    #[test]
    fn a_key_is_set_replaced_and_forgotten_and_the_provider_comes_to_name_it() {
        let mut a = app_with(
            r#"{ "sources": { "codex": false, "opencode": false },
                 "providers": { "ollama": { "api": "chat", "baseUrl": "http://localhost:11434/v1", "discover": false } } }"#,
        );
        assert_eq!(a.provider().unwrap().state, KeyState::NotNeeded);
        // `S` has nothing to forget yet.
        a.key(press(KeyCode::Char('S')));
        assert!(a.popup.is_none() && a.toast().unwrap().error);
        a.key(press(KeyCode::Char('s')));
        let Some(Popup::Form(form)) = &a.popup else {
            panic!("no form");
        };
        assert_eq!(
            form.value(Id::Credential),
            "ollama",
            "named like the provider"
        );
        assert!(!form.fields[0].locked);
        a.key(press(KeyCode::Enter));
        assert!(
            form_error(&a).contains("paste the key"),
            "an empty key is refused"
        );
        typed(&mut a, SECRET);
        a.key(press(KeyCode::Enter));
        assert!(a.popup.is_none(), "{}", form_error(&a));
        assert_eq!(key_of(&a, "ollama").as_deref(), Some(SECRET));
        let cfg = Config::load(&a.config_path).unwrap();
        assert_eq!(
            cfg.providers["ollama"].auth.credential.as_deref(),
            Some("ollama")
        );
        assert_eq!(a.provider().unwrap().state, KeyState::Stored);

        // Replaced by a paste, which a terminal that marks it sends as one event.
        a.key(press(KeyCode::Char('s')));
        let Some(Popup::Form(form)) = &a.popup else {
            panic!("no form");
        };
        assert!(form.title.starts_with("Replace") && form.fields[0].locked);
        a.paste("sk-NEW-0000\r\n");
        a.key(press(KeyCode::Enter));
        assert_eq!(key_of(&a, "ollama").as_deref(), Some("sk-NEW-0000"));

        a.key(press(KeyCode::Char('S')));
        assert!(matches!(a.popup, Some(Popup::Confirm(_))));
        a.key(press(KeyCode::Char('y')));
        assert_eq!(key_of(&a, "ollama"), None);
        assert!(matches!(a.provider().unwrap().state, KeyState::Missing(_)));
        assert!(a.toast().unwrap().text.contains("forgot"));
    }

    #[test]
    fn a_stored_key_no_provider_names_is_listed_replaced_and_forgotten() {
        let mut a = app_with(BASE);
        auth::save_at(
            &a.credentials_path,
            "claude-console",
            auth::from_key(SECRET),
        )
        .unwrap();
        auth::save_at(&a.credentials_path, "codex", auth::from_key(SECRET)).unwrap();
        a.reload();
        let rows: Vec<(&str, RowKind)> = a
            .snap
            .providers
            .iter()
            .map(|r| (r.name.as_str(), r.kind))
            .collect();
        // A name the logins of other programs answer to is not a key of ours.
        assert_eq!(
            rows,
            [("gw", RowKind::Yours), ("claude-console", RowKind::KeyOnly)]
        );
        a.key(press(KeyCode::Char('j')));
        a.key(press(KeyCode::Char('e')));
        assert!(matches!(&a.popup, Some(Popup::Form(f)) if f.title.starts_with("Replace")));
        a.key(press(KeyCode::Esc));
        a.key(press(KeyCode::Char('x')));
        assert!(matches!(&a.popup, Some(Popup::Confirm(c)) if c.title == "Forget a key"));
        a.key(press(KeyCode::Char('y')));
        assert_eq!(key_of(&a, "claude-console"), None);
        assert_eq!(a.snap.providers.len(), 1);
    }

    #[test]
    fn what_another_program_brings_is_read_only_here() {
        let mut a = app_with(BASE);
        a.snap.providers[0].kind = RowKind::Brought("opencode");
        for code in ['e', 's', 'S', 'x'] {
            a.key(press(KeyCode::Char(code)));
            assert!(a.popup.is_none(), "{code}");
            let said = a.toast().unwrap();
            assert!(
                said.error && said.text.contains("comes from opencode"),
                "{}",
                said.text
            );
        }
    }

    #[test]
    fn a_form_takes_every_key_as_text_and_a_paste_outside_one_is_never_a_command() {
        let mut a = app_with(BASE);
        a.key(press(KeyCode::Char('a')));
        a.key(press(KeyCode::Char('5')));
        // Keys that would leave, switch tab or move the cursor are letters here.
        typed(&mut a, "q4j?k1/");
        assert!(!a.quit && a.tab == Tab::Providers && !a.help);
        let Some(Popup::Form(form)) = &a.popup else {
            panic!("no form");
        };
        assert_eq!(form.value(Id::Name), "q4j?k1/");
        assert_eq!(form.value(Id::Credential), "q4j?k1/", "it follows the name");
        ctrl(&mut a, 'c');
        assert!(a.quit, "Ctrl-C still leaves");

        let mut a = app_with(BASE);
        a.paste("q4x\n");
        assert!(!a.quit && a.tab == Tab::Providers && a.popup.is_none());
        // A paste into the Models filter lands in the filter.
        a.key(press(KeyCode::Char('3')));
        a.key(press(KeyCode::Char('/')));
        a.paste("vend\nor");
        assert_eq!(a.filter, "vendor");
    }

    #[test]
    fn a_finished_reload_shows_the_models_the_provider_listed() {
        let mut a = app_with(BASE);
        assert_eq!(a.provider().unwrap().models, 1);
        // The router's list lands in the config the next time it is read.
        std::fs::write(
            &a.config_path,
            BASE.replace(
                r#""models": { "a""#,
                r#""models": { "b": { "provider": "gw", "id": "B" }, "a""#,
            ),
        )
        .unwrap();
        a.msg(Msg::Refreshed(Ok(
            "model lists reloaded (1 providers)".into()
        )));
        assert_eq!(a.provider().unwrap().models, 2);
    }

    #[test]
    fn text_pasted_as_keys_outside_a_form_is_dropped_and_inside_one_it_is_the_key() {
        let key = |c: char| press(KeyCode::Char(c));
        let run: Vec<KeyEvent> = SECRET.chars().map(key).collect();
        let mut a = app_with(BASE);
        auth::save_at(&a.credentials_path, "gw", auth::from_key("sk-OLD-0000")).unwrap();
        a.reload();
        // A key pasted while the list has the cursor would have opened a form with its `s`, forgotten
        // with `S` and answered `y`: nothing happens, and the way to paste is said.
        a.keys(run.clone());
        assert!(a.popup.is_none() && !a.quit && a.tab == Tab::Providers);
        assert_eq!(key_of(&a, "gw").as_deref(), Some("sk-OLD-0000"));
        assert!(a.toast().unwrap().error && a.toast().unwrap().text.contains("ignored"));
        assert_eq!(config_of(&a), BASE);
        // A few keys together are typing, as when the machine was busy for a moment.
        a.keys(vec![key('a')]);
        assert!(matches!(a.popup, Some(Popup::Pick(_))));
        a.keys(vec![key('5')]);
        // With a form open the same run is the key.
        a.keys(vec![
            press(KeyCode::Tab),
            press(KeyCode::Tab),
            press(KeyCode::Tab),
            press(KeyCode::Tab),
        ]);
        a.keys(run);
        let Some(Popup::Form(form)) = &a.popup else {
            panic!("no form");
        };
        assert_eq!(form.fields[form.focus].id, Id::Key);
        assert_eq!(form.fields[form.focus].input.text(), SECRET);
    }

    #[test]
    fn what_cannot_be_recovered_is_not_confirmed_by_enter() {
        let mut a = app_with(BASE);
        auth::save_at(&a.credentials_path, "gw", auth::from_key(SECRET)).unwrap();
        a.reload();
        a.key(press(KeyCode::Char('S')));
        a.key(press(KeyCode::Enter));
        assert!(
            matches!(a.popup, Some(Popup::Confirm(_))),
            "Enter does not answer yes"
        );
        assert!(key_of(&a, "gw").is_some());
        a.key(press(KeyCode::Char('y')));
        assert!(key_of(&a, "gw").is_none());
    }

    #[test]
    fn a_key_typed_over_the_name_of_one_that_is_stored_is_refused_and_s_is_how_to_replace_it() {
        let mut a = app_with(BASE);
        auth::save_at(&a.credentials_path, "gw", auth::from_key("sk-OLD-0000")).unwrap();
        a.reload();
        let before = config_of(&a);
        // A new provider that names the credential `gw` and brings a key.
        add(&mut a, "other", "https://o.example.com", Some("gw"), SECRET);
        let e = form_error(&a);
        assert!(
            e.contains("already stored as \"gw\"") && e.contains("gw use it"),
            "{e}"
        );
        assert!(!e.contains("S3cr3t"));
        assert_eq!(key_of(&a, "gw").as_deref(), Some("sk-OLD-0000"));
        assert_eq!(config_of(&a), before);
        // The same name with the key left empty shares the key that is there.
        a.key(press(KeyCode::Tab));
        ctrl(&mut a, 'u');
        a.key(press(KeyCode::Enter));
        assert!(a.popup.is_none(), "{}", form_error(&a));
        assert_eq!(key_of(&a, "gw").as_deref(), Some("sk-OLD-0000"));
        assert_eq!(
            a.snap
                .providers
                .iter()
                .find(|r| r.name == "gw")
                .unwrap()
                .users,
            ["gw", "other"]
        );
    }

    #[test]
    fn storing_a_key_for_a_provider_changes_its_credential_and_nothing_else() {
        let mut a = app_with(
            r#"{ "sources": { "codex": false, "opencode": false },
                 "providers": { "p": { "api": "chat", "baseUrl": "http://x/v1/", "discover": false } } }"#,
        );
        a.key(press(KeyCode::Char('s')));
        typed(&mut a, SECRET);
        a.key(press(KeyCode::Enter));
        assert!(a.popup.is_none(), "{}", form_error(&a));
        let text = config_of(&a);
        assert!(
            text.contains(r#""baseUrl": "http://x/v1/""#),
            "the slash was not rewritten: {text}"
        );
        assert!(text.contains("credential"));
    }

    #[test]
    fn a_refresh_asked_for_while_one_runs_goes_again_when_it_is_done() {
        let mut a = app_with(BASE);
        a.refresh();
        assert!(a.busy.contains("refresh") && !a.refresh_pending);
        a.refresh();
        assert!(a.refresh_pending);
        a.msg(Msg::Refreshed(Ok("done".into())));
        assert!(
            a.busy.contains("refresh") && !a.refresh_pending,
            "it started again"
        );
    }
}
