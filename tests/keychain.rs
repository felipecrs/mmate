//! `mmate auth keychain` against the real keychain of this session, with fake keys in entries of its
//! own, which it deletes. Ignored by default: `cargo test --test keychain -- --ignored`. CI runs it
//! on each OS (.github/workflows/ci.yaml); `MMATE_TEST_NO_KEYCHAIN=1` says there is none here, and
//! checks that mmate says so and keeps the file.

use mmate::{auth, keychain};
use std::path::PathBuf;
use std::process::Command;

const FIRST: &str = "sk-fake-mmate-keychain-test-1111";
const SECOND: &str = "sk-fake-mmate-keychain-test-2222";

struct State(PathBuf);

impl State {
    fn run(&self, args: &[&str]) -> (bool, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_mmate"))
            .args(args)
            .env("MMATE_STATE", &self.0)
            .env("MMATE_CONFIG", self.0.join("config.jsonc"))
            .output()
            .unwrap();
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
#[ignore = "uses the real keychain"]
fn keys_live_in_the_real_keychain() {
    let dir = std::env::temp_dir().join(format!("mmate-keychain-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let state = State(dir.clone());
    let credentials = dir.join("credentials.json");
    state.ok(&["auth", "add", "first", "--key", FIRST]);

    if std::env::var_os("MMATE_TEST_NO_KEYCHAIN").is_some() {
        let before = state.file();
        let (ok, said) = state.run(&["auth", "keychain", "on"]);
        println!("{said}");
        assert!(!ok && said.contains("no keychain here"), "{said}");
        assert!(said.contains("Keys stay in"), "{said}");
        assert_eq!(state.file(), before);
        return;
    }

    println!("{}", state.ok(&["auth", "keychain", "on"]));
    println!("{}", state.ok(&["auth", "add", "second", "--key", SECOND]));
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
    println!("{}", state.ok(&["auth", "keychain"]));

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
