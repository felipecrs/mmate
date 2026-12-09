//! `mmate codex` and `mmate claude`, and the shims that run them: the tool is started with its
//! requests pointed at the router (the router itself started on demand), or untouched when bypassed.
//! A stand-in tool writes its arguments and environment to a file.

use std::path::PathBuf;
use std::process::Command;

const MMATE: &str = env!("CARGO_BIN_EXE_mmate");

struct Setup {
    dir: PathBuf,
    port: u16,
}

impl Setup {
    fn new() -> Setup {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("mmate-launch-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(
            dir.join("config.jsonc"),
            format!(
                r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "harnesses": {{ "codex": {{ "login": false }} }},
                    "providers": {{ "p": {{ "format": "anthropic", "baseUrl": "http://127.0.0.1:9" }} }},
                    "models": {{ "m1": {{ "provider": "p", "id": "x" }} }} }}"#
            ),
        )
        .unwrap();
        let setup = Setup { dir, port };
        setup.tool();
        setup
    }

    /// A tool that records its arguments, and the variables a launch sets, in the file `SEEN` names.
    /// One script for every test, written once before any of them starts a process: another test's fork
    /// holding the file open for writing makes macOS refuse to run it.
    fn tool(&self) -> PathBuf {
        static TOOL: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        TOOL.get_or_init(|| {
            let dir =
                std::env::temp_dir().join(format!("mmate-launch-tool-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            #[cfg(windows)]
            let (path, text) = (
                dir.join("tool.cmd"),
                "@echo off
echo ARGS %* > \"%SEEN%\"
echo URL %ANTHROPIC_BASE_URL% >> \"%SEEN%\"
",
            );
            #[cfg(not(windows))]
            let (path, text) = (
                dir.join("tool.sh"),
                "#!/bin/sh
echo ARGS \"$@\" > \"$SEEN\"
echo URL \"$ANTHROPIC_BASE_URL\" >> \"$SEEN\"
",
            );
            std::fs::write(&path, text).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        })
        .clone()
    }

    fn run(&self, tool: &str, args: &[&str], bypass: bool) -> String {
        let seen = self.dir.join("seen.txt");
        let _ = std::fs::remove_file(&seen);
        let mut c = Command::new(MMATE);
        c.arg(tool)
            .env_remove("ANTHROPIC_BASE_URL")
            .env_remove("MMATE_MODE")
            .args(args)
            .env("MMATE_CONFIG", self.dir.join("config.jsonc"))
            .env("MMATE_STATE", self.dir.join("state"))
            .env("SEEN", &seen)
            .env(format!("MMATE_REAL_{}", tool.to_uppercase()), self.tool());
        if bypass {
            c.env("MMATE_BYPASS", "1");
        }
        let out = c.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // A .cmd stand-in shows the quotes the way cmd.exe does; the tool itself is not asked about them.
        std::fs::read_to_string(seen)
            .unwrap_or_default()
            .replace('"', "")
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn codex_starts_pointed_at_the_router_and_untouched_when_bypassed() {
    let s = Setup::new();
    let seen = s.run("codex", &["exec", "hi"], false);
    assert!(
        seen.contains(&format!(
            "model_providers.mmate.base_url=http://127.0.0.1:{}/v1",
            s.port
        )),
        "{seen}"
    );
    assert!(
        seen.contains("model_providers.mmate.wire_api=responses"),
        "{seen}"
    );
    assert!(
        seen.contains("model=m1"),
        "the first model is the default: {seen}"
    );
    assert!(seen.contains("exec hi"), "{seen}");
    // A model of your own choosing is left alone.
    assert!(
        !s.run("codex", &["-m", "other"], false)
            .contains("model=\"m1\"")
    );
    let plain = s.run("codex", &["exec", "hi"], true);
    assert!(
        plain.contains("ARGS exec hi") && !plain.contains("mmate"),
        "{plain}"
    );
}

#[test]
fn claude_starts_with_its_requests_going_to_the_router() {
    let s = Setup::new();
    let seen = s.run("claude", &["-p", "hi"], false);
    assert!(
        seen.contains(&format!("URL http://127.0.0.1:{}", s.port)),
        "{seen}"
    );
    assert!(seen.contains("-p hi"), "{seen}");
    let plain = s.run("claude", &["-p", "hi"], true);
    assert!(!plain.contains("127.0.0.1"), "{plain}");
}

#[test]
fn a_shim_runs_the_tool_through_mmate_and_is_never_its_own_real_tool() {
    let s = Setup::new();
    let state = s.dir.join("state");
    let out = Command::new(MMATE)
        .args(["shim", "add", "codex"])
        .env("MMATE_STATE", &state)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let shims = state.join("shims");
    assert!(std::fs::read_dir(&shims).unwrap().count() == 1);
    // With only the shim folder on the PATH there is no real tool to find.
    let list = Command::new(MMATE)
        .args(["shim", "list"])
        .env("MMATE_STATE", &state)
        .env("PATH", &shims)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&list.stdout);
    assert!(text.contains("codex: real not found"), "{text}");
    let out = Command::new(MMATE)
        .args(["shim", "remove", "codex"])
        .env("MMATE_STATE", &state)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(std::fs::read_dir(&shims).unwrap().count() == 0);
}
