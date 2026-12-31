//! Signing in to Anthropic Console with OAuth, and the API key it mints for a provider.
//!
//! The Console is the pay-as-you-go side of Anthropic: it holds API credits, separate from a
//! Claude subscription. Claude Code's own Console login is an OAuth flow (PKCE, public client)
//! whose only scope is `org:create_api_key`: the token is not used to call the API, it mints an
//! API key. `mmate auth login console` does the same, so a provider can be pointed at the Console without
//! anyone pasting a key into the config or the environment.
//!
//! The key that endpoint mints belongs to a workspace of its own, so it cannot spend the API
//! credits a Claude plan grants (that workspace is what the Console shows as a legacy key). Those
//! credits need a key made on the Console's API keys page instead, which `mmate auth add`
//! stores.

use crate::keychain::{self, STORE};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The credential `mmate auth login console` stores unless `--name` says otherwise.
pub const DEFAULT_NAME: &str = "claude-console";

/// Claude Code's public Console OAuth client (PKCE, no secret).
const CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const AUTHORIZE_URL: &str = "https://platform.claude.com/oauth/authorize";
const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const API_KEY_URL: &str = "https://api.anthropic.com/api/oauth/claude_cli/create_api_key";
const ROLES_URL: &str = "https://api.anthropic.com/api/oauth/claude_cli/roles";
const MANUAL_REDIRECT: &str = "https://platform.claude.com/oauth/code/callback";
const SCOPES: &str = "org:create_api_key user:profile";
/// How long the browser flow waits before suggesting the manual one.
const WAIT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Credential {
    /// The key the Console minted, sent as the provider's API key. Empty when the keychain has it,
    /// and then left out: an mmate from before the keychain requires it, so it refuses the file
    /// instead of writing it back without the reference to the entry.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    /// The account of the keychain entry that holds the key (ADR 0041).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keychain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// Unix milliseconds, for `mmate auth list`.
    #[serde(default)]
    pub created_at: u64,
}

/// Never prints the key: a `{:?}` in a log, a panic message or a test failure must not carry it.
impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credential")
            .field("api_key", &"<hidden>")
            .field("keychain", &self.keychain)
            .field("organization", &self.organization)
            .field("created_at", &self.created_at)
            .finish()
    }
}

/// What the dashboard lists about a stored credential: everything but the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialInfo {
    pub name: String,
    pub organization: Option<String>,
    /// Unix milliseconds.
    pub created_at: u64,
    /// The entry holds a key, in the file or in the keychain (an entry with an empty one counts as
    /// none, as `api_key` does). The keychain is not asked.
    pub has_key: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default = "version")]
    version: u32,
    /// `mmate auth keychain on|off`. Unset, the default: the keychain while it can be used without
    /// asking for anything, else this file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    keychain: Option<bool>,
    #[serde(default)]
    credentials: BTreeMap<String, Credential>,
    /// Keychain entries no key names any more that could not be deleted, as with a locked keyring.
    /// Every later change to the file tries them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unused: Vec<String>,
}

fn version() -> u32 {
    1
}

/// Where stored credentials live: `~/.local/state/mmate/credentials.json`.
pub fn path() -> PathBuf {
    crate::config::state_dir().join("credentials.json")
}

pub fn load() -> Result<BTreeMap<String, Credential>, String> {
    load_at(&path())
}

/// A credentials file that other users can read is refused: the keys in it are the user's alone.
#[cfg(unix)]
fn check_private(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(m) if m.permissions().mode() & 0o077 != 0 => Err(format!(
            "{}: other users can read it (mode {:o}); run 'chmod 600 {}'",
            path.display(),
            m.permissions().mode() & 0o777,
            path.display()
        )),
        _ => Ok(()),
    }
}

#[cfg(not(unix))]
fn check_private(_: &Path) -> Result<(), String> {
    Ok(())
}

/// Where a credentials file is wrong, without serde's wording: for a value of the wrong type it
/// quotes the value, and in this file that is a key.
fn parse_error(path: &Path, e: &serde_json::Error) -> String {
    format!(
        "{}: not a credentials file (line {}, column {})",
        path.display(),
        e.line(),
        e.column()
    )
}

fn read_file(path: &Path) -> Result<Option<File>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str::<File>(crate::config::without_bom(&text))
            .map(Some)
            .map_err(|e| parse_error(path, &e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn load_at(path: &Path) -> Result<BTreeMap<String, Credential>, String> {
    check_private(path)?;
    Ok(read_file(path)?.map(|f| f.credentials).unwrap_or_default())
}

/// The stored credentials without their keys, by name.
pub fn list_at(path: &Path) -> Result<Vec<CredentialInfo>, String> {
    Ok(load_at(path)?
        .into_iter()
        .map(|(name, c)| CredentialInfo {
            name,
            organization: c.organization,
            created_at: c.created_at,
            has_key: c.keychain.is_some() || !c.api_key.is_empty(),
        })
        .collect())
}

/// The key stored under `name`, or `None` when there is none (or the file cannot be read). A Claude
/// or Codex login about to expire is renewed first, which runs that tool: call it only to send a
/// request, and `stored_key` to ask whether there is a key.
pub fn api_key(name: &str) -> Option<String> {
    key_of(name, true)
}

/// The key stored under `name`, as it is: an expiring login is not renewed, so no program starts.
pub fn stored_key(name: &str) -> Option<String> {
    key_of(name, false)
}

/// `stored_key` for a credentials file that is not the default one.
pub fn stored_key_at(path: &Path, name: &str) -> Option<String> {
    key_of_at(path, name, false)
}

fn key_of(name: &str, renew: bool) -> Option<String> {
    key_of_at(&path(), name, renew)
}

fn key_of_at(path: &Path, name: &str, renew: bool) -> Option<String> {
    if name == CLAUDE_CODE {
        return claude_code_token(renew);
    }
    if name == CODEX {
        return codex_login(renew).map(|l| l.0);
    }
    if name == CODEX_API_KEY {
        return codex_api_key();
    }
    let credentials = load_at(path).ok()?;
    secret(credentials.get(name)?)
        .ok()
        .filter(|k| !k.is_empty())
}

/// The key of a stored credential, from the file or from the keychain. The router asks on every
/// request, so a key read from the keychain is kept for the life of the process: an entry is never
/// written twice. A read that failed answers for a few seconds.
pub fn secret(credential: &Credential) -> Result<String, String> {
    const RETRY: Duration = Duration::from_secs(10);
    type Answers = BTreeMap<String, (Instant, Result<String, String>)>;
    static READ: Mutex<Answers> = Mutex::new(BTreeMap::new());
    static ASKING: Mutex<()> = Mutex::new(());
    let Some(account) = &credential.keychain else {
        return Ok(credential.api_key.clone());
    };
    let known = || {
        let read = READ.lock().unwrap_or_else(|e| e.into_inner());
        let (at, answer) = read.get(account)?;
        (answer.is_ok() || at.elapsed() < RETRY).then(|| answer.clone())
    };
    if let Some(answer) = known() {
        return answer;
    }
    off_the_workers(|| {
        // One at a time: whoever waited takes the answer of the one that asked.
        let _asking = ASKING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(answer) = known() {
            return answer;
        }
        let answer = keychain::get(account);
        let mut read = READ.lock().unwrap_or_else(|e| e.into_inner());
        read.insert(account.clone(), (Instant::now(), answer.clone()));
        answer
    })
}

/// Runs what can wait (a locked keyring, a login's renewal) without holding up the router's other requests.
fn off_the_workers<T>(blocking: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current() {
        Ok(h) if h.runtime_flavor() == RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(blocking)
        }
        _ => blocking(),
    }
}

/// `upstream::missing_key` for the stored credentials, saying so when the key is in a keychain that
/// cannot be read: storing it again is not the fix then.
pub fn missing_key(name: &str, provider: &crate::config::Provider) -> Option<String> {
    missing_key_at(&path(), name, provider)
}

pub fn missing_key_at(
    path: &Path,
    name: &str,
    provider: &crate::config::Provider,
) -> Option<String> {
    let stored = |c: &str| stored_key_at(path, c);
    let missing = crate::upstream::missing_key(name, provider, &env, &stored)?;
    let unreadable = provider.auth.credential.as_deref().and_then(|c| {
        let credential = load_at(path).ok()?.remove(c)?;
        Some((c, secret(&credential).err()?))
    });
    Some(match unreadable {
        Some((c, e)) => format!(
            "provider \"{name}\" has no key: \"{c}\" is in the {STORE}, which could not be read: {e}"
        ),
        None => missing,
    })
}

pub use crate::config::{CLAUDE_CODE, CODEX, CODEX_API_KEY};

/// Environment lookup for provider settings: the variable, or the account id of the Codex login for
/// `CODEX_ACCOUNT_ID` (the ChatGPT backend wants it in a header next to the token). The account id
/// does not change when the token is renewed, so reading it never renews.
pub fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().or_else(|| {
        (name == "CODEX_ACCOUNT_ID")
            .then(|| codex_login(false))
            .flatten()
            .map(|l| l.1)
    })
}

/// The login `read` gives (with when it ends, in ms), after `renewal` when it is about to. One renewal of a login
/// runs at a time: whoever waited reads what it wrote. After one that renewed nothing the login is given out as it
/// is for a minute, since each try is a request to the model. `failed` is the login's own.
fn renewed<T>(
    failed: &Mutex<Option<Instant>>,
    read: impl Fn() -> Option<(T, u64)>,
    renewal: impl FnOnce() -> Option<std::process::Command>,
) -> Option<T> {
    // A CLI that has not ended by now is stuck.
    const LIMIT: Duration = Duration::from_secs(60);
    const RETRY: Duration = Duration::from_secs(60);
    let fresh = |ends: u64| ends > now_ms() + 120_000;
    let (login, ends) = read()?;
    if fresh(ends) {
        return Some(login);
    }
    off_the_workers(|| {
        let mut failed = failed.lock().unwrap_or_else(|e| e.into_inner());
        let (login, ends) = read()?;
        if fresh(ends) || failed.is_some_and(|at| at.elapsed() < RETRY) {
            return Some(login);
        }
        if let Some(command) = renewal() {
            crate::process::run_within(command, LIMIT);
        }
        let after = read();
        *failed = (!after.as_ref().is_some_and(|a| fresh(a.1))).then(Instant::now);
        after.map(|a| a.0)
    })
}

/// The ChatGPT access token and account id of the Codex CLI, from its own file. The token lasts days;
/// when it is about to end and `renew` is set, `codex` is run so it renews it (its refresh token
/// rotates).
fn codex_login(renew: bool) -> Option<(String, String)> {
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    let file = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::home().join(".codex"))
        .join("auth.json");
    let read = || -> Option<((String, String), u64)> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
        let t = &v["tokens"];
        let token = t["access_token"].as_str().filter(|t| !t.is_empty())?;
        let payload = token.split('.').nth(1)?;
        let claims: Value = serde_json::from_slice(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(payload.trim_end_matches('='))
                .ok()?,
        )
        .ok()?;
        let account = t["account_id"].as_str().unwrap_or_default();
        Some((
            (token.into(), account.into()),
            claims["exp"]
                .as_u64()
                .unwrap_or(u64::MAX)
                .saturating_mul(1000),
        ))
    };
    if !renew {
        return read().map(|r| r.0);
    }
    renewed(&FAILED, read, || {
        crate::launch::find_own("codex").map(codex_renewal)
    })
}

fn codex_renewal(real: PathBuf) -> std::process::Command {
    let mut renew = std::process::Command::new(real);
    renew
        // `exec` may write to a folder Codex trusts, and the renewal asks for no work: here that is the home folder.
        .args([
            "exec",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            ".",
        ])
        .env("MMATE_BYPASS", "1")
        .stdin(std::process::Stdio::null());
    // Not the folder that started the router: `exec` sends that project's `AGENTS.md` to the model, and runs
    // its MCP servers when the folder is trusted.
    crate::launch::at_home(&mut renew);
    pin_folder(&mut renew, "CODEX_HOME", std::env::var_os("CODEX_HOME"));
    renew
}

/// The API key in Codex's login file, when it was signed in with one.
pub fn codex_api_key() -> Option<String> {
    let file = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::home().join(".codex"))
        .join("auth.json");
    let v: Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    v["OPENAI_API_KEY"]
        .as_str()
        .filter(|k| !k.is_empty())
        .map(str::to_string)
}

/// The access token of Claude Code's own login, read from its file each time: Claude Code renews it
/// (its refresh token rotates, so mmate never does) and a copy would go stale.
fn claude_code_token(renew: bool) -> Option<String> {
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    let file = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::home().join(".claude"))
        .join(".credentials.json");
    let read = || -> Option<(String, u64)> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
        let o = &v["claudeAiOauth"];
        Some((
            o["accessToken"].as_str().filter(|t| !t.is_empty())?.into(),
            o["expiresAt"].as_u64().unwrap_or(u64::MAX),
        ))
    };
    if !renew {
        return read().map(|r| r.0);
    }
    // Claude Code renews its login when it runs, and its refresh token rotates, so mmate asks it to
    // with a one-word question instead of keeping a copy of the secret. The shim is told to step aside.
    renewed(&FAILED, read, || {
        crate::launch::find_own("claude").map(claude_renewal)
    })
}

fn claude_renewal(real: PathBuf) -> std::process::Command {
    let mut renew = std::process::Command::new(real);
    renew
        .args(["-p", ".", "--model", "haiku", "--tools", ""])
        .env("MMATE_BYPASS", "1")
        .env("MMATE_MODE", "off")
        // A router restarted inside a session has its `http://api.anthropic.com`: the login would go in clear text.
        .env_remove("ANTHROPIC_BASE_URL")
        .stdin(std::process::Stdio::null());
    // Not the folder that started the router: `-p` asks for no trust, so that project's settings would run its
    // hooks and could send the login elsewhere.
    crate::launch::at_home(&mut renew);
    pin_folder(
        &mut renew,
        "CLAUDE_CONFIG_DIR",
        std::env::var_os("CLAUDE_CONFIG_DIR"),
    );
    renew
}

/// A relative folder of yours is from where mmate runs, where it reads the login too: it must not move with a program
/// that runs in the home folder.
pub(crate) fn pin_folder(
    command: &mut std::process::Command,
    var: &str,
    dir: Option<std::ffi::OsString>,
) {
    if let Some(Ok(dir)) = dir.map(std::path::absolute) {
        command.env(var, dir);
    }
}

/// A credential from a key that already exists (created on the Console's API keys page), as
/// opposed to one `login` mints.
pub fn from_key(key: &str) -> Credential {
    Credential {
        api_key: key.trim().to_string(),
        created_at: now_ms(),
        ..Credential::default()
    }
}

pub fn save(name: &str, credential: Credential) -> Result<(), String> {
    if let Some(warning) = save_at(&path(), name, credential)? {
        eprintln!("mmate: {warning}");
    }
    Ok(())
}

/// Held while the file is read, changed and written back, as the router, `mmate auth` and the
/// dashboard all do: a change lost between them could leave a key in neither the file nor the keychain.
fn lock(path: &Path) -> Result<std::fs::File, String> {
    let lock = path.with_extension("lock");
    let open = || -> std::io::Result<std::fs::File> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut options = std::fs::OpenOptions::new();
        let file = options
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock)?;
        file.lock()?;
        Ok(file)
    };
    open().map_err(|e| format!("{}: {e}", lock.display()))
}

/// Deletes the entry of a key that `file`, as saved, no longer names. One that cannot be deleted is
/// noted in the file, and what to tell the user is returned.
fn retire(path: &Path, file: &mut File, account: String) -> Option<String> {
    let e = keychain::delete(&account).err()?;
    // Short, and the reason before the name: the dashboard has one line for it.
    let said = format!("old keychain entry not deleted ({e}): mmate:{account}");
    file.unused.push(account);
    Some(match write_file(path, file) {
        Ok(()) => format!("{said}; a later key change tries again"),
        Err(e) => format!("{said}; delete it by hand, as that could not be noted: {e}"),
    })
}

/// Deletes entries the file never came to name, adding to `error` any that could not be.
fn discard(entries: &[String], error: String) -> String {
    entries
        .iter()
        .fold(error, |said, account| match keychain::delete(account) {
            Ok(()) => said,
            Err(e) => format!("{said}; could not delete mmate:{account} from the {STORE}: {e}"),
        })
}

/// Stores the key, and returns what the user should know although it was stored.
pub fn save_at(path: &Path, name: &str, credential: Credential) -> Result<Option<String>, String> {
    // The router saves opencode's keys, and a locked keyring can take its time.
    off_the_workers(|| store(path, name, credential))
}

/// Puts each key still in the file into a new keychain entry: a new one each time, so the one the
/// file names stays whole until the file names this one. Returns the names moved, their entries, and
/// why the first key that could not be moved could not; such a key stays as it was.
fn move_in(file: &mut File) -> (Vec<String>, Vec<String>, Result<(), String>) {
    let (mut moved, mut entries, mut failed) = (Vec::new(), Vec::new(), Ok(()));
    for (name, c) in &mut file.credentials {
        if c.api_key.is_empty() {
            continue;
        }
        match keychain::account(name).and_then(|a| keychain::set(&a, &c.api_key).map(|()| a)) {
            Ok(account) => {
                c.api_key.clear();
                c.keychain = Some(account.clone());
                moved.push(name.clone());
                entries.push(account);
            }
            Err(e) => {
                failed = failed.and(Err(format!("cannot store \"{name}\" in the {STORE}: {e}")))
            }
        }
    }
    (moved, entries, failed)
}

/// Whether the default moves keys now: the user never chose, the file has a key, and the keychain
/// can be used without asking for anything.
fn by_default(file: &File) -> bool {
    file.keychain.is_none()
        && file.credentials.values().any(|c| !c.api_key.is_empty())
        && keychain::usable().is_ok()
}

fn store(path: &Path, name: &str, credential: Credential) -> Result<Option<String>, String> {
    let _lock = lock(path)?;
    let mut file = read_file(path)?.unwrap_or_default();
    let old = file.credentials.get(name).and_then(|c| c.keychain.clone());
    file.credentials.insert(name.to_string(), credential);
    let mut new = Vec::new();
    if file.keychain == Some(true) || by_default(&file) {
        let (_, entries, failed) = move_in(&mut file);
        // Asked for: never to the file instead. By default a key that cannot be moved stays there.
        if let (Some(true), Err(e)) = (file.keychain, failed) {
            return Err(discard(&entries, format!("{e}; nothing was stored")));
        }
        new = entries;
    }
    let named = file.credentials[name].keychain.clone();
    if let Err(e) = write_file(path, &mut file) {
        return Err(discard(&new, e));
    }
    let old = old.filter(|a| Some(a) != named.as_ref());
    let warning = old.and_then(|account| retire(path, &mut file, account));
    Ok(warning.map(|warning| match named {
        Some(_) => warning,
        None => format!("the new key is in credentials.json; {warning}"),
    }))
}

/// The default's move for keys nothing stores again (ADR 0041), which the router makes when it
/// starts: those an mmate from before, or a session without a keychain, left in the file.
pub fn adopt() -> Result<Vec<String>, String> {
    adopt_at(&path())
}

pub fn adopt_at(path: &Path) -> Result<Vec<String>, String> {
    check_private(path)?;
    let _lock = lock(path)?;
    let Some(mut file) = read_file(path)? else {
        return Ok(Vec::new());
    };
    if !by_default(&file) {
        return Ok(Vec::new());
    }
    let (moved, entries, failed) = move_in(&mut file);
    if let Err(e) = write_file(path, &mut file) {
        return Err(discard(&entries, e));
    }
    if let Err(e) = failed {
        eprintln!("mmate: {e}; it stays in {}", path.display());
    }
    Ok(moved)
}

/// What the user chose with `mmate auth keychain`: `None` is the default.
pub fn keychain_choice() -> Result<Option<bool>, String> {
    Ok(read_file(&path())?.and_then(|f| f.keychain))
}

/// Where the key stored under `name` is, in words.
pub fn place(name: &str) -> String {
    match load().ok().and_then(|mut c| c.remove(name)?.keychain) {
        Some(_) => STORE.to_string(),
        None => path().display().to_string(),
    }
}

pub fn set_keychain(on: bool) -> Result<Vec<String>, String> {
    set_keychain_at(&path(), on)
}

/// Moves every stored key into the keychain (`on`) or back into the file, and returns their names.
/// New keys follow, and the choice is kept. All or nothing: when a key cannot be moved, the file
/// stays as it was.
pub fn set_keychain_at(path: &Path, on: bool) -> Result<Vec<String>, String> {
    check_private(path)?;
    let _lock = lock(path)?;
    let mut file = read_file(path)?.unwrap_or_default();
    if on {
        keychain::check()
            .map_err(|e| format!("no keychain here: {e}. Keys stay in {}", path.display()))?;
    }
    // The entries: written here when moving in, to be emptied once the file is saved when moving out.
    let (mut moved, mut entries, mut result) = (Vec::new(), Vec::new(), Ok(()));
    if on {
        let failed;
        (moved, entries, failed) = move_in(&mut file);
        result = failed.map_err(|e| format!("{e}. Nothing was moved"));
    } else {
        for (name, c) in &mut file.credentials {
            let Some(account) = c.keychain.take() else {
                continue;
            };
            match keychain::get(&account) {
                Ok(key) => c.api_key = key,
                Err(e) => {
                    result = Err(format!(
                        "cannot read \"{name}\": {e}. Nothing was moved ('mmate auth remove {name}' forgets it)"
                    ));
                }
            }
            entries.push(account);
            if result.is_err() {
                break;
            }
            moved.push(name.clone());
        }
    }
    file.keychain = Some(on);
    match result.and_then(|()| write_file(path, &mut file)) {
        // The new entries of a failed move in are a second copy of keys still in the file.
        Err(e) if on => return Err(discard(&entries, e)),
        // After a failed move out the entries are still the only copy.
        Err(e) => return Err(e),
        // The old entries of a move out that worked.
        Ok(()) if !on => {
            for account in entries {
                if let Some(warning) = retire(path, &mut file, account) {
                    eprintln!("mmate: {warning}");
                }
            }
        }
        Ok(()) => {}
    }
    Ok(moved)
}

fn write_file(path: &Path, file: &mut File) -> Result<(), String> {
    file.version = version();
    // What could not be deleted before, where that now asks nothing.
    // shortcut: an entry someone deleted by hand stays listed, as `delete` fails on a missing one;
    // drop it from the list once the stores can tell "not there" from "cannot read".
    file.unused
        .retain(|account| keychain::delete_unasked(account).is_err());
    let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())? + "\n";
    write_private(path, &text)
}

/// Writes `text` beside `path` first and renames it there, created private so a key in it is never in a file others can
/// read, not even for a moment.
pub(crate) fn write_private(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    // Two launches can write the same file at once.
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)
            .and_then(|mut f| f.write_all(text.as_bytes()))
            .map_err(|e| format!("{}: {e}", temporary.display()))?;
    }
    #[cfg(not(unix))]
    std::fs::write(&temporary, text).map_err(|e| format!("{}: {e}", temporary.display()))?;
    std::fs::rename(&temporary, path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn remove(name: &str) -> Result<bool, String> {
    remove_at(&path(), name)
}

/// Forgets the credential `name`; `false` when there was none.
pub fn remove_at(path: &Path, name: &str) -> Result<bool, String> {
    let _lock = lock(path)?;
    let Some(mut file) = read_file(path)? else {
        return Ok(false);
    };
    let Some(removed) = file.credentials.remove(name) else {
        return Ok(false);
    };
    write_file(path, &mut file)?;
    if let Some(account) = removed.keychain
        && let Some(warning) = retire(path, &mut file, account)
    {
        return Err(format!("\"{name}\" is forgotten, but {warning}"));
    }
    Ok(true)
}

/// The names the logins of other programs answer to: `key_of` reads those from their own files, so a
/// key stored under one would never be used.
pub fn reserved(name: &str) -> bool {
    [CLAUDE_CODE, CODEX, CODEX_API_KEY].contains(&name) || name.starts_with("opencode:")
}

/// What a name a provider can point at looks like: letters, digits, `.`, `_` and `-`.
pub fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err("a name is 1 to 64 characters".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("a name has letters, digits, '.', '_' and '-' only".into());
    }
    Ok(())
}

/// A key that can be stored: no API key has a space or a character that is not ASCII, so a value
/// that has one is a paste of more than the key. Never quotes the value.
pub fn valid_key(key: &str) -> Result<&str, String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("the key is empty".into());
    }
    if !key.chars().all(|c| c.is_ascii_graphic()) {
        return Err(
            "the key has a space or a non-ASCII character in it, which no API key has; paste the key alone".into(),
        );
    }
    Ok(key)
}

pub struct SignedIn {
    pub name: String,
    pub organization: Option<String>,
}

/// Runs the Console sign-in and stores the API key it mints. `manual` skips the local callback
/// (for a machine where the browser cannot reach `127.0.0.1`) and asks for the pasted code;
/// `open_browser` only controls whether it tries to launch one, the URL is always printed.
pub async fn login(name: &str, manual: bool, open_browser: bool) -> Result<SignedIn, String> {
    // Before a key is made at the Console that there would be nowhere to keep.
    if keychain_choice()? == Some(true) {
        keychain::check().map_err(|e| format!("cannot use the {STORE}: {e}"))?;
    }
    let verifier = random_token()?;
    let state = random_token()?;
    let challenge = code_challenge(&verifier);

    let (redirect, code) = if manual {
        let redirect = MANUAL_REDIRECT.to_string();
        let url = authorize_url(&redirect, &challenge, &state);
        println!("Sign in to Anthropic Console (the account with API credits):\n\n{url}\n");
        if open_browser {
            open(&url);
        }
        let pasted = read_manual()?;
        let (code, pasted_state) = pasted_code(&pasted)?;
        if pasted_state != state {
            return Err(
                "the pasted code belongs to a different sign-in; run 'mmate auth login console' again".into(),
            );
        }
        (redirect, code)
    } else {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|e| format!("cannot open a local callback port: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("cannot read the callback port: {e}"))?
            .port();
        let redirect = format!("http://localhost:{port}/callback");
        let url = authorize_url(&redirect, &challenge, &state);
        println!(
            "Sign in to Anthropic Console (the account with API credits) in your browser:\n\n{url}\n"
        );
        if open_browser {
            open(&url);
        }
        println!("Waiting for the sign-in to finish (Ctrl+C to cancel)...");
        (redirect, wait_for_code(listener, &state).await?)
    };

    let access_token = exchange(&code, &redirect, &verifier, &state).await?;
    let organization = roles(&access_token).await;
    let key = create_api_key(&access_token).await?;
    save(
        name,
        Credential {
            api_key: key,
            organization: organization.clone(),
            created_at: now_ms(),
            ..Credential::default()
        },
    )?;
    Ok(SignedIn {
        name: name.to_string(),
        organization,
    })
}

fn authorize_url(redirect: &str, challenge: &str, state: &str) -> String {
    let params = [
        ("code", "true"),
        ("client_id", CLIENT_ID),
        ("response_type", "code"),
        ("redirect_uri", redirect),
        ("scope", SCOPES),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256"),
        ("state", state),
    ];
    let query = params
        .iter()
        .map(|(k, v)| format!("{k}={}", percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    format!("{AUTHORIZE_URL}?{query}")
}

/// The code and state the Console shows after a manual sign-in: `<code>#<state>`, or the whole
/// callback URL.
fn pasted_code(text: &str) -> Result<(String, String), String> {
    let text = text.trim();
    if let Some((code, state)) = text.split_once('#') {
        return Ok((code.trim().to_string(), state.trim().to_string()));
    }
    let query = text.split_once('?').map(|(_, q)| q).unwrap_or(text);
    match (query_param(query, "code"), query_param(query, "state")) {
        (Some(code), Some(state)) if !code.is_empty() => Ok((code, state)),
        _ => Err("paste the code the page shows (it looks like <code>#<state>)".into()),
    }
}

async fn exchange(
    code: &str,
    redirect: &str,
    verifier: &str,
    state: &str,
) -> Result<String, String> {
    let body = json!({
        "grant_type": "authorization_code",
        "code": code,
        "redirect_uri": redirect,
        "client_id": CLIENT_ID,
        "code_verifier": verifier,
        "state": state,
    });
    let answer = post(TOKEN_URL, body, None).await?;
    answer["access_token"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "the Console sign-in returned no access token".to_string())
}

/// The organization the sign-in landed on, so `mmate auth list` can show it. Optional: a
/// failure here does not stop the login.
async fn roles(access_token: &str) -> Option<String> {
    let res = client()
        .get(ROLES_URL)
        .header("authorization", format!("Bearer {access_token}"))
        .send()
        .await
        .ok()?;
    let text = res.text().await.ok()?;
    let answer: Value = serde_json::from_str(&text).ok()?;
    answer["organization_name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The Console token's only useful scope: mint an API key for the account.
async fn create_api_key(access_token: &str) -> Result<String, String> {
    let res = client()
        .post(API_KEY_URL)
        .header("authorization", format!("Bearer {access_token}"))
        .header("user-agent", user_agent())
        .send()
        .await
        .map_err(|e| format!("cannot reach Anthropic Console: {e}"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "Anthropic Console refused to create an API key ({status}): {}",
            text.trim()
        ));
    }
    let answer: Value =
        serde_json::from_str(&text).map_err(|e| format!("unreadable answer: {e}"))?;
    answer["raw_key"]
        .as_str()
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "Anthropic Console created no API key".to_string())
}

async fn post(url: &str, body: Value, authorization: Option<&str>) -> Result<Value, String> {
    let mut request = client()
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .header("user-agent", user_agent())
        .body(serde_json::to_vec(&body).map_err(|e| e.to_string())?);
    if let Some(token) = authorization {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let res = request
        .send()
        .await
        .map_err(|e| format!("cannot reach Anthropic: {e}"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("Anthropic answered {status}: {}", text.trim()));
    }
    serde_json::from_str(&text).map_err(|e| format!("unreadable answer: {e}"))
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .expect("http client")
}

use crate::upstream::user_agent;

async fn wait_for_code(
    listener: tokio::net::TcpListener,
    expected: &str,
) -> Result<String, String> {
    let waiting = async {
        loop {
            let (mut stream, _) = listener
                .accept()
                .await
                .map_err(|e| format!("callback listener: {e}"))?;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 2048];
            loop {
                let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() > 16 * 1024 {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&buf);
            let target = head
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("/");
            let (path, query) = target.split_once('?').unwrap_or((target, ""));
            if path != "/callback" {
                respond(&mut stream, 404, "not found").await;
                continue;
            }
            if let Some(error) = query_param(query, "error") {
                let description = query_param(query, "error_description").unwrap_or_default();
                respond(&mut stream, 400, "the sign-in failed").await;
                return Err(format!("the Console sign-in failed: {error} {description}")
                    .trim()
                    .to_string());
            }
            let code = query_param(query, "code").unwrap_or_default();
            let state = query_param(query, "state").unwrap_or_default();
            if code.is_empty() || state != expected {
                respond(&mut stream, 400, "unexpected state").await;
                return Err(
                    "the Console returned an unexpected state; run 'mmate auth login console' again".into(),
                );
            }
            respond(
                &mut stream,
                200,
                "mmate: signed in. You can close this tab.",
            )
            .await;
            return Ok(code);
        }
    };
    tokio::time::timeout(WAIT, waiting).await.map_err(|_| {
        "timed out waiting for the browser; run 'mmate auth login console --manual' to paste the code instead"
            .to_string()
    })?
}

async fn respond(stream: &mut tokio::net::TcpStream, status: u16, text: &str) {
    let body = format!("<!doctype html><meta charset=utf-8><title>mmate</title><p>{text}");
    let head = format!(
        "HTTP/1.1 {status} {}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        if status == 200 { "OK" } else { "Bad Request" },
        body.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn read_manual() -> Result<String, String> {
    use std::io::BufRead;
    eprintln!("Paste the code the page shows (it looks like <code>#<state>), then Enter:");
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("cannot read the code: {e}"))?;
    if line.trim().is_empty() {
        return Err("no code pasted".into());
    }
    Ok(line)
}

pub fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("cannot read randomness: {e}"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn code_challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Launches the browser without a shell, so `&` in the query is not parsed by one.
fn open(url: &str) {
    #[cfg(windows)]
    let _ = std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(unix)]
    {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        // It is handed the sign-in address, and `xdg-open` starts other programs by name.
        let mut open = std::process::Command::new(crate::launch::own_program(opener));
        crate::launch::at_home(&mut open);
        let _ = open.arg(url).spawn();
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A form value of a query: `+` is a space, and `%XX` as [`unescape`] reads it.
fn percent_decode(value: &str) -> String {
    unescape(&value.replace('+', " "))
}

/// `%XX` escapes as the bytes they stand for, as in a URL path.
pub(crate) fn unescape(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then(|| percent_decode(value))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renewal_that_failed_is_tried_again_after_a_minute() {
        let tries = |failed_at: Instant| {
            let mut tried = false;
            let ended = || Some(((), 0));
            renewed(&Mutex::new(Some(failed_at)), ended, || {
                tried = true;
                None
            });
            tried
        };
        assert!(!tries(Instant::now()));
        let long_ago = Instant::now().checked_sub(Duration::from_secs(61));
        assert!(tries(long_ago.expect("a machine that is up for a minute")));
    }

    #[test]
    fn the_claude_renewal_takes_nothing_from_where_the_router_started() {
        let renew = claude_renewal("claude".into());
        assert!(
            renew
                .get_envs()
                .any(|(name, value)| name == "ANTHROPIC_BASE_URL" && value.is_none())
        );
        assert_eq!(
            renew.get_current_dir(),
            Some(crate::config::home().as_path())
        );
    }

    #[test]
    fn the_codex_renewal_runs_read_only_from_the_home_folder() {
        let renew = codex_renewal("codex".into());
        assert_eq!(
            renew.get_current_dir(),
            Some(crate::config::home().as_path())
        );
        assert!(renew.get_args().any(|a| a == "read-only"));
    }

    #[test]
    fn a_renewal_keeps_a_relative_login_folder_where_mmate_reads_it() {
        let mut renew = std::process::Command::new("codex");
        pin_folder(&mut renew, "CODEX_HOME", Some("rel".into()));
        let pinned = std::env::current_dir().unwrap().join("rel");
        assert!(
            renew
                .get_envs()
                .any(|(name, dir)| name == "CODEX_HOME" && dir == Some(pinned.as_os_str()))
        );
    }

    #[test]
    fn pkce_matches_the_rfc_vector() {
        // RFC 7636, Appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            code_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn random_tokens_are_url_safe_and_unique() {
        let a = random_token().unwrap();
        let b = random_token().unwrap();
        assert_eq!(a.len(), 43);
        assert_ne!(a, b);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
    }

    #[test]
    fn authorize_url_carries_the_console_flow() {
        let url = authorize_url("http://localhost:1234/callback", "challenge", "state");
        assert!(url.starts_with("https://platform.claude.com/oauth/authorize?"));
        assert!(url.contains("client_id=9d1c250a-e61b-44d9-88ed-5944d1962f5e"));
        assert!(url.contains("scope=org%3Acreate_api_key%20user%3Aprofile"));
        assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A1234%2Fcallback"));
        assert!(url.contains("code_challenge=challenge"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("state=state"));
        assert!(url.contains("code=true"));
    }

    #[test]
    fn pasted_codes_and_callback_urls_both_parse() {
        assert_eq!(
            pasted_code("abc#xyz").unwrap(),
            ("abc".to_string(), "xyz".to_string())
        );
        assert_eq!(
            pasted_code("https://platform.claude.com/oauth/code/callback?code=a%2Fb&state=xyz")
                .unwrap(),
            ("a/b".to_string(), "xyz".to_string())
        );
        assert!(pasted_code("just-a-code").is_err());
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "mmate-auth-{name}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("credentials.json")
    }

    #[test]
    fn a_credential_lists_without_its_key_and_prints_without_it() {
        let path = temp("list");
        let secret = "sk-or-v1-NEVER-SHOWN-0123456789";
        save_at(&path, "openrouter", from_key(secret)).unwrap();
        save_at(&path, "empty", from_key(" ")).unwrap();
        let list = list_at(&path).unwrap();
        assert_eq!(
            list.iter()
                .map(|c| (c.name.as_str(), c.has_key))
                .collect::<Vec<_>>(),
            [("empty", false), ("openrouter", true)]
        );
        assert!(!format!("{list:?}").contains(secret));
        // `{:?}` of the credential itself, as a panic message or a log line would print it.
        let credential = load_at(&path).unwrap()["openrouter"].clone();
        assert!(!format!("{credential:?} {:?}", Some(&credential)).contains(secret));
        assert_eq!(stored_key_at(&path, "openrouter").as_deref(), Some(secret));
        assert_eq!(stored_key_at(&path, "empty"), None);
        assert_eq!(stored_key_at(&path, "nope"), None);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_credentials_file_that_is_wrong_is_reported_without_quoting_what_is_in_it() {
        let path = temp("broken");
        let secret = "sk-ant-QUOTED-IF-WE-ARE-NOT-CAREFUL";
        // A key where an entry is expected: serde's own message quotes it.
        std::fs::write(&path, format!(r#"{{"credentials":{{"a":"{secret}"}}}}"#)).unwrap();
        // A file others can read is refused first, with a message of its own: keep it private.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        for e in [
            load_at(&path).unwrap_err(),
            list_at(&path).unwrap_err(),
            save_at(&path, "b", from_key("x")).unwrap_err(),
            remove_at(&path, "a").unwrap_err(),
        ] {
            assert!(
                e.contains("not a credentials file") && !e.contains(secret),
                "{e}"
            );
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_credential_is_removed_alone_and_a_missing_one_says_so() {
        let path = temp("remove");
        assert!(!remove_at(&path, "a").unwrap(), "no file");
        save_at(&path, "a", from_key("aaaa")).unwrap();
        save_at(&path, "b", from_key("bbbb")).unwrap();
        assert!(remove_at(&path, "a").unwrap());
        assert!(!remove_at(&path, "a").unwrap());
        assert_eq!(list_at(&path).unwrap().len(), 1);
        assert_eq!(stored_key_at(&path, "b").as_deref(), Some("bbbb"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn keys_and_names_that_cannot_be_stored_are_refused_without_quoting_them() {
        assert_eq!(valid_key("  sk-1234\n").unwrap(), "sk-1234");
        for bad in ["", "  ", "two words", "caf\u{e9}", "a\tb"] {
            let e = valid_key(bad).unwrap_err();
            assert!(!e.contains(bad.trim()) || bad.trim().is_empty(), "{e}");
        }
        assert!(valid_name("open-router_2.x").is_ok());
        for bad in ["", "a b", "a/b", "\u{e9}", &"x".repeat(65)] {
            assert!(valid_name(bad).is_err(), "{bad}");
        }
        for name in ["claude-code", "codex", "opencode:anthropic"] {
            assert!(reserved(name), "{name}");
        }
        assert!(!reserved("openrouter"));
    }

    #[test]
    fn credentials_round_trip_beside_a_config() {
        let dir =
            std::env::temp_dir().join(format!("mmate-auth-{}-{}", std::process::id(), now_ms()));
        let path = dir.join("credentials.json");
        save_at(
            &path,
            "console",
            Credential {
                api_key: "sk-ant-api03-secret".into(),
                organization: Some("Acme".into()),
                created_at: 42,
                ..Credential::default()
            },
        )
        .unwrap();
        let stored = load_at(&path).unwrap();
        assert_eq!(secret(&stored["console"]).unwrap(), "sk-ant-api03-secret");
        assert_eq!(stored["console"].organization.as_deref(), Some("Acme"));
        assert_eq!(stored["console"].created_at, 42);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys_move_to_the_keychain_and_back_and_new_ones_follow() {
        let path = temp("keychain");
        let text = || std::fs::read_to_string(&path).unwrap();
        let key = |name| stored_key_at(&path, name);
        set_keychain_at(&path, false).unwrap();
        save_at(&path, "old", from_key("sk-old-000")).unwrap();
        assert_eq!(set_keychain_at(&path, true).unwrap(), ["old"]);
        save_at(&path, "new", from_key("sk-new-000")).unwrap();
        // No key, and no `api_key` for an older mmate to read the file by.
        assert!(
            !text().contains("sk-") && !text().contains("api_key"),
            "{}",
            text()
        );
        assert_eq!(key("old").as_deref(), Some("sk-old-000"));
        assert_eq!(key("new").as_deref(), Some("sk-new-000"));
        assert!(list_at(&path).unwrap().iter().all(|c| c.has_key));
        // A key stored again goes into a new entry, and the old one is deleted.
        let first = load_at(&path).unwrap()["new"].keychain.clone().unwrap();
        save_at(&path, "new", from_key("sk-new-111")).unwrap();
        let account = load_at(&path).unwrap()["new"].keychain.clone().unwrap();
        assert!(account != first && keychain::get(&first).is_err());
        assert_eq!(key("new").as_deref(), Some("sk-new-111"));
        assert!(remove_at(&path, "new").unwrap());
        assert!(keychain::get(&account).is_err(), "the entry is deleted");
        let account = load_at(&path).unwrap()["old"].keychain.clone().unwrap();
        assert_eq!(set_keychain_at(&path, false).unwrap(), ["old"]);
        assert!(text().contains("sk-old-000") && text().contains(r#""keychain": false"#));
        assert!(keychain::get(&account).is_err(), "the entry is deleted");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_keychain_that_fails_loses_no_key_and_never_falls_back_to_the_file() {
        let path = temp("locked");
        // "kept" moves, then "locked" cannot be written: nothing changes.
        set_keychain_at(&path, false).unwrap();
        save_at(&path, "kept", from_key("sk-a-000")).unwrap();
        save_at(&path, "locked", from_key("sk-l-000")).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let e = set_keychain_at(&path, true).unwrap_err();
        assert!(e.contains("Nothing was moved") && !e.contains("sk-"), "{e}");
        assert_eq!(
            keychain::count("kept-"),
            0,
            "the entry written first is deleted"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        assert!(remove_at(&path, "locked").unwrap());
        set_keychain_at(&path, true).unwrap();
        let e = save_at(&path, "locked", from_key("sk-l-000")).unwrap_err();
        assert!(
            e.contains("nothing was stored") && !e.contains("sk-"),
            "{e}"
        );
        assert!(!std::fs::read_to_string(&path).unwrap().contains("sk-"));

        // "kept" comes out, then "z" cannot be read: the file and the entry of "kept" stay.
        let mut file = read_file(&path).unwrap().unwrap();
        let unreadable = Credential {
            keychain: Some("locked-z".into()),
            ..Credential::default()
        };
        file.credentials.insert("z".into(), unreadable);
        write_file(&path, &mut file).unwrap();
        assert!(set_keychain_at(&path, false).is_err());
        assert_eq!(stored_key_at(&path, "kept").as_deref(), Some("sk-a-000"));
        assert_eq!(stored_key_at(&path, "z"), None);
        assert!(secret(&load_at(&path).unwrap()["z"]).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn by_default_keys_go_to_the_keychain_and_those_in_the_file_move_with_them() {
        let path = temp("default");
        let text = || std::fs::read_to_string(&path).unwrap();
        // As an mmate from before the default left it.
        std::fs::write(
            &path,
            r#"{"version":1,"credentials":{"old":{"api_key":"sk-old-0"}}}"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        save_at(&path, "new", from_key("sk-new-0")).unwrap();
        assert!(!text().contains("sk-"), "{}", text());
        assert_eq!(stored_key_at(&path, "old").as_deref(), Some("sk-old-0"));
        assert_eq!(stored_key_at(&path, "new").as_deref(), Some("sk-new-0"));
        // Not a choice: nothing is recorded, and a session without a keychain still stores.
        assert!(!text().contains(r#""keychain": true"#), "{}", text());
        keychain::session(keychain::Session::Absent);
        save_at(&path, "server", from_key("sk-srv-0")).unwrap();
        assert!(text().contains("sk-srv-0"), "{}", text());
        assert_eq!(adopt_at(&path).unwrap(), Vec::<String>::new());
        // Back where there is one, the router moves it when it starts.
        keychain::session(keychain::Session::Unlocked);
        assert_eq!(adopt_at(&path).unwrap(), ["server"]);
        assert!(!text().contains("sk-"), "{}", text());
        for name in ["old", "new", "server"] {
            remove_at(&path, name).unwrap();
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn an_entry_that_cannot_be_deleted_is_noted_and_deleted_later() {
        let path = temp("unused");
        let text = || std::fs::read_to_string(&path).unwrap();
        save_at(&path, "stuck", from_key("sk-a-000")).unwrap();
        let first = load_at(&path).unwrap()["stuck"].keychain.clone().unwrap();
        // The delete fails, and the new key goes to the file.
        keychain::session(keychain::Session::Absent);
        let said = save_at(&path, "stuck", from_key("sk-a-111")).unwrap();
        let said = said.unwrap();
        assert!(said.contains(&first) && !said.contains("sk-"), "{said}");
        assert!(text().contains(&first), "noted: {}", text());
        // A later change tries again, though never by asking to unlock.
        keychain::session(keychain::Session::Locked);
        save_at(&path, "other", from_key("sk-o-000")).unwrap();
        assert!(keychain::prompts() == 0 && text().contains(&first));
        keychain::session(keychain::Session::Unlocked);
        remove_at(&path, "other").unwrap();
        assert!(keychain::get(&first).is_err(), "the entry is deleted");
        assert!(!text().contains("unused"), "{}", text());
        remove_at(&path, "stuck").unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_keychain_turned_off_stays_off() {
        let path = temp("off");
        let text = || std::fs::read_to_string(&path).unwrap();
        set_keychain_at(&path, false).unwrap();
        save_at(&path, "a", from_key("sk-a-000")).unwrap();
        assert_eq!(adopt_at(&path).unwrap(), Vec::<String>::new());
        save_at(&path, "b", from_key("sk-b-000")).unwrap();
        assert!(
            text().contains("sk-a-000") && text().contains("sk-b-000"),
            "{}",
            text()
        );
        assert!(text().contains(r#""keychain": false"#), "{}", text());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_locked_keychain_is_not_asked_to_unlock_by_the_default_or_in_the_background() {
        let path = temp("asked");
        keychain::session(keychain::Session::Locked);
        save_at(&path, "a", from_key("sk-a-000")).unwrap();
        assert_eq!(adopt_at(&path).unwrap(), Vec::<String>::new());
        assert_eq!(stored_key_at(&path, "a").as_deref(), Some("sk-a-000"));
        assert_eq!(keychain::prompts(), 0);
        // A key moved while it was open, read by the router once it has locked. A foreground
        // command would have asked for the password; other tests are not locked, so this stays on.
        keychain::session(keychain::Session::Unlocked);
        adopt_at(&path).unwrap();
        keychain::session(keychain::Session::Locked);
        keychain::never_prompt();
        let e = secret(&load_at(&path).unwrap()["a"]).unwrap_err();
        assert!(e.contains("locked") && keychain::prompts() == 0, "{e}");
        keychain::session(keychain::Session::Unlocked);
        remove_at(&path, "a").unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_key_longer_than_an_entry_takes_several_and_leaves_none() {
        let path = temp("long");
        let long = "t".repeat(5000);
        set_keychain_at(&path, true).unwrap();
        save_at(&path, "long", from_key(&long)).unwrap();
        assert_eq!(
            keychain::count("long-"),
            4,
            "three parts and the one that counts them"
        );
        assert_eq!(stored_key_at(&path, "long"), Some(long));
        assert!(remove_at(&path, "long").unwrap());
        assert_eq!(keychain::count("long-"), 0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn keys_stored_while_the_keychain_is_switched_are_all_kept() {
        let path = temp("race");
        std::thread::scope(|s| {
            s.spawn(|| {
                for i in 0..40 {
                    save_at(&path, &format!("race{i}"), from_key("sk-race")).unwrap();
                }
            });
            for i in 0..40 {
                set_keychain_at(&path, i % 2 == 0).unwrap();
            }
        });
        for i in 0..40 {
            let name = format!("race{i}");
            assert_eq!(
                stored_key_at(&path, &name).as_deref(),
                Some("sk-race"),
                "{name}"
            );
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_pasted_key_is_trimmed() {
        let c = from_key("  sk-ant-api03-pasted\n");
        assert_eq!(c.api_key, "sk-ant-api03-pasted");
        assert!(c.organization.is_none());
        assert!(c.created_at > 0);
    }

    #[test]
    fn a_missing_file_reads_as_no_credentials() {
        let path = std::env::temp_dir().join(format!(
            "mmate-auth-missing-{}-{}",
            std::process::id(),
            now_ms()
        ));
        assert!(load_at(&path).unwrap().is_empty());
    }

    #[test]
    fn a_credential_file_saved_with_a_byte_order_mark_still_reads() {
        let dir = std::env::temp_dir().join(format!("mmate-auth-bom-{}", std::process::id()));
        let path = dir.join("credentials.json");
        let _ = std::fs::remove_dir_all(&dir);
        save_at(&path, "a", from_key("sk-a")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("\u{feff}{text}")).unwrap();
        assert_eq!(stored_key_at(&path, "a").as_deref(), Some("sk-a"));
        save_at(&path, "b", from_key("sk-b")).unwrap();
        assert_eq!(load_at(&path).unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn percent_coding_round_trips_any_text_and_decoding_survives_any_garbage() {
        let mut r = crate::testkit::Rng(5);
        let bits = [
            "a",
            "Z",
            "0",
            " ",
            "+",
            "%",
            "%4",
            "%zz",
            "%41",
            "&",
            "=",
            "é",
            "\u{1F600}",
            "\n",
            "#",
            "/",
            "~",
            "-",
        ];
        for _ in 0..20_000 {
            let text: String = (0..r.below(12))
                .map(|_| bits[r.below(bits.len())])
                .collect();
            assert_eq!(percent_decode(&percent_encode(&text)), text, "{text:?}");
            // Whatever arrives on the redirect is decoded without a panic, and a parameter is found by name.
            let query = format!(
                "{}={}&code={}",
                text.replace('=', ""),
                text,
                percent_encode(&text)
            );
            assert_eq!(
                query_param(&query, "code").as_deref(),
                Some(text.as_str()),
                "{query:?}"
            );
        }
    }
}
