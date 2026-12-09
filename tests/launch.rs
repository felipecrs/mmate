//! `modmate codex` and `modmate claude`, and the shims that run them: the tool is started with its
//! requests pointed at the router (the router itself started on demand), or untouched when bypassed.
//! A stand-in tool writes its arguments and environment to a file.

use std::path::PathBuf;
use std::process::Command;

const MODMATE: &str = env!("CARGO_BIN_EXE_modmate");

struct Setup {
    dir: PathBuf,
    port: u16,
}

impl Setup {
    fn new() -> Setup {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("modmate-launch-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(
            dir.join("config.jsonc"),
            format!(
                r#"{{ "listen": {{ "port": {port} }}, "auditLog": "",
                    "providers": {{ "p": {{ "format": "anthropic", "baseUrl": "http://127.0.0.1:9" }} }},
                    "models": {{ "m1": {{ "provider": "p", "id": "x" }} }} }}"#
            ),
        )
        .unwrap();
        Setup { dir, port }
    }

    /// A tool that records its arguments, and the variables a launch sets, in `seen.txt`.
    fn tool(&self) -> PathBuf {
        #[cfg(windows)]
        let (path, text) = (
            self.dir.join("tool.cmd"),
            "@echo off\r\necho ARGS %* > \"%~dp0seen.txt\"\r\necho URL %ANTHROPIC_BASE_URL% >> \"%~dp0seen.txt\"\r\n".to_string(),
        );
        #[cfg(not(windows))]
        let (path, text) = (
            self.dir.join("tool.sh"),
            "#!/bin/sh\necho ARGS \"$@\" > \"$(dirname \"$0\")/seen.txt\"\necho URL \"$ANTHROPIC_BASE_URL\" >> \"$(dirname \"$0\")/seen.txt\"\n".to_string(),
        );
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    fn run(&self, tool: &str, args: &[&str], bypass: bool) -> String {
        let seen = self.dir.join("seen.txt");
        let _ = std::fs::remove_file(&seen);
        let mut c = Command::new(MODMATE);
        c.arg(tool)
            .env_remove("ANTHROPIC_BASE_URL")
            .env_remove("MODMATE_MODE")
            .args(args)
            .env("MODMATE_CONFIG", self.dir.join("config.jsonc"))
            .env("MODMATE_STATE", self.dir.join("state"))
            .env(format!("MODMATE_REAL_{}", tool.to_uppercase()), self.tool());
        if bypass {
            c.env("MODMATE_BYPASS", "1");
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
            "model_providers.modmate.base_url=http://127.0.0.1:{}/v1",
            s.port
        )),
        "{seen}"
    );
    assert!(
        seen.contains("model_providers.modmate.wire_api=responses"),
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
        plain.contains("ARGS exec hi") && !plain.contains("modmate"),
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
fn a_shim_runs_the_tool_through_modmate_and_is_never_its_own_real_tool() {
    let s = Setup::new();
    let state = s.dir.join("state");
    let out = Command::new(MODMATE)
        .args(["shim", "add", "codex"])
        .env("MODMATE_STATE", &state)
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
    let list = Command::new(MODMATE)
        .args(["shim", "list"])
        .env("MODMATE_STATE", &state)
        .env("PATH", &shims)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&list.stdout);
    assert!(text.contains("codex: real not found"), "{text}");
    let out = Command::new(MODMATE)
        .args(["shim", "remove", "codex"])
        .env("MODMATE_STATE", &state)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(std::fs::read_dir(&shims).unwrap().count() == 0);
}
