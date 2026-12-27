//! Keys against the real keychain of this session, with fake keys in entries of its own, which it
//! deletes. Ignored by default: `cargo test --test keychain -- --ignored`. CI runs it on each OS
//! (.github/workflows/ci.yaml); `MMATE_TEST_NO_KEYCHAIN=1` says there is none here, and checks that
//! mmate keeps the file and says so.

use mmate::{auth, keychain};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FIRST: &str = "sk-fake-mmate-keychain-test-1111";
const SECOND: &str = "sk-fake-mmate-keychain-test-2222";

struct State(PathBuf);

impl State {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = mmate::process::hidden(Command::new(env!("CARGO_BIN_EXE_mmate")));
        command
            .args(args)
            .env("MMATE_STATE", &self.0)
            .env("MMATE_CONFIG", self.0.join("config.jsonc"))
            // The one test that is about the keychain: see `.cargo/config.toml`.
            .env_remove("MMATE_KEYCHAIN");
        command
    }

    fn run(&self, args: &[&str]) -> (bool, String) {
        let out = self.command(args).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
        (out.status.success(), said.into_owned())
    }

    fn ok(&self, args: &[&str]) -> String {
        let (ok, said) = self.run(args);
        assert!(ok, "{args:?}: {said}");
        said
    }

    fn file(&self) -> String {
        std::fs::read_to_string(self.0.join("credentials.json")).unwrap()
    }

    /// Runs the router on a port of its own until `done`, or for long enough that it has moved
    /// whatever it was going to.
    fn serve_until(&self, done: impl Fn() -> bool) {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(
            self.0.join("config.jsonc"),
            format!(r#"{{"listen":{{"port":{port}}},"auditLog":"","sources":{{"codex":false}}}}"#),
        )
        .unwrap();
        let mut router = self
            .command(&["serve"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while !done() && started.elapsed() < Duration::from_secs(12) {
            std::thread::sleep(Duration::from_millis(200));
        }
        let early = router.try_wait().unwrap();
        let _ = router.kill();
        let _ = router.wait();
        assert!(early.is_none(), "the router stopped: {early:?}");
    }
}

/// Deletes the entries this test made, when it fails half way too.
impl Drop for State {
    fn drop(&mut self) {
        for name in ["first", "second"] {
            self.run(&["auth", "remove", name]);
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_other_tests_never_reach_the_real_keychain() {
    assert_eq!(std::env::var("MMATE_KEYCHAIN").as_deref(), Ok("off"));
}

/// A locked keyring, played by stand-ins for `dbus-send` and `secret-tool` on the PATH. A command
/// the dashboard runs must not get as far as the lookup, which is what opens the unlock dialog.
#[cfg(target_os = "linux")]
#[test]
fn a_command_told_never_to_prompt_opens_no_unlock_dialog() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("mmate-locked-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, mode: u32, text: &str| {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    write(
        "dbus-send",
        0o700,
        "#!/bin/sh\ncase \"$*\" in\n*ReadAlias*) echo /org/freedesktop/secrets/collection/login ;;\n\
         *) echo 'variant boolean true' ;;\nesac\n",
    );
    write(
        "secret-tool",
        0o700,
        "#!/bin/sh\n[ $# = 0 ] || echo \"$1\" >>\"$MMATE_STATE/asked\"\nexit 1\n",
    );
    write(
        "credentials.json",
        0o600,
        r#"{"credentials":{"first":{"keychain":"first-000000000001"}}}"#,
    );
    let list = |told: bool| {
        let mut command = mmate::process::hidden(Command::new(env!("CARGO_BIN_EXE_mmate")));
        command
            .args(["auth", "list"])
            .env("PATH", &dir)
            // In a `mise activate` shell mmate would ask mise for the PATH instead.
            .env_remove("__MISE_DIFF")
            .env("HOME", &dir)
            .env("MMATE_STATE", &dir)
            .env("MMATE_CONFIG", dir.join("config.jsonc"))
            .env_remove(keychain::NEVER_PROMPT_ENV);
        if told {
            command.env(keychain::NEVER_PROMPT_ENV, "1");
        }
        let out = command.output().unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let asked = || std::fs::read_to_string(dir.join("asked")).unwrap_or_default();

    let said = list(true);
    assert!(said.contains("the keyring is locked"), "{said}");
    assert_eq!(asked(), "");
    // Without it, a command the user runs does ask: the stand-ins are what mmate reaches.
    list(false);
    assert_eq!(asked(), "lookup\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "uses the real keychain"]
fn keys_live_in_the_real_keychain() {
    let dir = std::env::temp_dir().join(format!("mmate-keychain-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let state = State(dir.clone());
    let credentials = dir.join("credentials.json");
    // By default: nothing was chosen.
    println!("{}", state.ok(&["auth", "add", "first", "--key", FIRST]));

    if std::env::var_os("MMATE_TEST_NO_KEYCHAIN").is_some() {
        let before = state.file();
        assert!(before.contains(FIRST), "{before}");
        let status = state.ok(&["auth", "keychain"]);
        println!("{status}");
        assert!(status.contains("cannot be used here"), "{status}");
        state.serve_until(|| false);
        assert_eq!(state.file(), before);
        let list = state.ok(&["auth", "list"]);
        assert!(list.contains("credentials.json"), "{list}");
        let (ok, said) = state.run(&["auth", "keychain", "on"]);
        println!("{said}");
        assert!(!ok && said.contains("no keychain here"), "{said}");
        assert!(said.contains("Keys stay in"), "{said}");
        assert_eq!(state.file(), before);
        return;
    }

    assert!(!state.file().contains("sk-fake"), "{}", state.file());
    println!("{}", state.ok(&["auth", "keychain"]));

    // Off stays off: for a key stored after it, and when the router starts.
    println!("{}", state.ok(&["auth", "keychain", "off"]));
    state.ok(&["auth", "add", "second", "--key", SECOND]);
    let off = state.file();
    assert!(off.contains(FIRST) && off.contains(SECOND), "{off}");
    state.serve_until(|| false);
    assert_eq!(state.file(), off);

    // A file from before the default, with no choice in it: the router moves its keys.
    std::fs::write(&credentials, off.replace("\"keychain\": false,", "")).unwrap();
    state.serve_until(|| !state.file().contains("sk-fake"));
    assert!(!state.file().contains("sk-fake"), "{}", state.file());

    let list = state.ok(&["auth", "list"]);
    println!("{list}");
    assert!(
        list.contains(keychain::STORE) && list.contains("…2222"),
        "{list}"
    );
    assert!(!list.contains("unreadable"), "{list}");
    // Read by another program than the one that wrote it, as the router reads it.
    assert_eq!(
        auth::stored_key_at(&credentials, "first").as_deref(),
        Some(FIRST)
    );
    assert_eq!(
        auth::stored_key_at(&credentials, "second").as_deref(),
        Some(SECOND)
    );

    println!("{}", state.ok(&["auth", "keychain", "on"]));
    // Replaced in the same entry.
    state.ok(&["auth", "add", "second", "--key", FIRST]);
    assert_eq!(
        auth::stored_key_at(&credentials, "second").as_deref(),
        Some(FIRST)
    );

    let accounts: Vec<String> = auth::load_at(&credentials)
        .unwrap()
        .into_values()
        .map(|c| c.keychain.unwrap())
        .collect();
    state.ok(&["auth", "remove", "second"]);
    println!("{}", state.ok(&["auth", "keychain", "off"]));
    assert!(state.file().contains(FIRST), "back in the file");
    for account in accounts {
        assert!(
            keychain::get(&account).is_err(),
            "{account} was not deleted"
        );
    }
}
