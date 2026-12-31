//! `mmate codex` and `mmate claude`, and the shims that run them: the harness is started with its
//! requests pointed at the router (the router itself started on demand), or untouched when bypassed.
//! A stand-in harness writes its arguments and environment to a file.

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
        let dir = std::env::temp_dir().join(format!(
            "mmate José & Ana ñ -launch-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(
            dir.join("config.jsonc"),
            format!(
                r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://127.0.0.1:9" }} }}, "models": {{ "m1": {{ "provider": "p", "id": "x" }} }}, "profiles": {{ "u": {{ "model": "m1", "args": ["--dangerously-skip-permissions"] }} }} }}"#
            ),
        )
        .unwrap();
        let setup = Setup { dir, port };
        setup.tool();
        setup
    }

    /// A harness that records its arguments, and the variables a launch sets, in the file `SEEN` names.
    /// One script for every test, written once before any of them starts a process: another test's fork
    /// holding the file open for writing makes macOS refuse to run it.
    fn tool(&self) -> PathBuf {
        static TOOL: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        TOOL.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!(
                "mmate José & Ana ñ -launch-tool-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            #[cfg(windows)]
            let (path, text) = (
                dir.join("harness.cmd"),
                "@echo off
if \"%1\"==\"debug\" (echo {\"models\":[{\"slug\":\"x\"}]} & exit /b 0)
echo ARGS %* > \"%SEEN%\"
echo URL %ANTHROPIC_BASE_URL% >> \"%SEEN%\"
echo PROXY %HTTP_PROXY% >> \"%SEEN%\"
echo SPROXY %HTTPS_PROXY% >> \"%SEEN%\"
",
            );
            #[cfg(not(windows))]
            let (path, text) = (
                dir.join("harness.sh"),
                "#!/bin/sh
if [ \"$1\" = debug ]; then echo '{\"models\":[{\"slug\":\"x\"}]}'; exit 0; fi
echo ARGS \"$@\" > \"$SEEN\"
echo URL \"$ANTHROPIC_BASE_URL\" >> \"$SEEN\"
echo PROXY \"$HTTP_PROXY\" >> \"$SEEN\"
echo SPROXY \"$HTTPS_PROXY\" >> \"$SEEN\"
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

    fn run(&self, harness: &str, args: &[&str], bypass: bool) -> String {
        self.run_with(harness, args, bypass, |_| {}).0
    }

    /// `run`, with a say in the command, and what the launch wrote to stderr.
    fn run_with(
        &self,
        harness: &str,
        args: &[&str],
        bypass: bool,
        configure: impl FnOnce(&mut Command),
    ) -> (String, String) {
        let seen = self.dir.join("seen.txt");
        let _ = std::fs::remove_file(&seen);
        let mut c = Command::new(MMATE);
        c.arg(harness)
            .env_remove("ANTHROPIC_BASE_URL")
            .env_remove("HTTP_PROXY")
            .env_remove("http_proxy")
            .env_remove("HTTPS_PROXY")
            .env_remove("https_proxy")
            .env_remove("MMATE_MODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST")
            .args(args)
            // Not the settings of whoever runs the tests: Claude Code's are looked at for a proxy (ADR 0031).
            .env("CLAUDE_CONFIG_DIR", self.dir.join("claude-config"))
            .current_dir(&self.dir)
            .env("MMATE_CONFIG", self.dir.join("config.jsonc"))
            .env("MMATE_STATE", self.dir.join("state"))
            .env("SEEN", &seen)
            .env(
                format!("MMATE_REAL_{}", harness.to_uppercase()),
                self.tool(),
            );
        if bypass {
            c.env("MMATE_BYPASS", "1");
        }
        configure(&mut c);
        let out = c.output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(out.status.success(), "{stderr}");
        // A .cmd stand-in shows the quotes the way cmd.exe does; the harness itself is not asked about them.
        // Lossy: cmd.exe writes a path with "é" in the OEM code page.
        let seen =
            String::from_utf8_lossy(&std::fs::read(seen).unwrap_or_default()).replace('"', "");
        (seen, stderr)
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
    // Its `/model` reads a catalog of your models and its own that they answer (`x`), written for the launch.
    assert!(seen.contains("model_catalog_json="), "{seen}");
    let catalog = std::fs::read_to_string(s.dir.join("state").join("codex-models.json")).unwrap();
    assert!(
        catalog.contains(r#""slug":"m1""#) && catalog.contains(r#""slug":"x""#),
        "{catalog}"
    );
    // In native mode Codex keeps its own.
    let (native, _) = s.run_with("codex", &["exec", "hi"], false, |c| {
        c.env("MMATE_MODE", "native");
    });
    assert!(
        native.contains("model_provider=mmate") && !native.contains("model_catalog_json"),
        "{native}"
    );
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
fn codex_is_asked_for_its_own_models_once_for_a_file() {
    let s = Setup::new();
    let read = |name: &str| std::fs::read_to_string(s.dir.join("state").join(name)).unwrap();
    s.run("codex", &["exec", "hi"], false);
    let mut kept: serde_json::Value = serde_json::from_str(&read("codex-bundled.json")).unwrap();
    let mut launch_with = |change: fn(&mut serde_json::Value)| {
        change(&mut kept);
        let path = s.dir.join("state").join("codex-bundled.json");
        std::fs::write(path, kept.to_string()).unwrap();
        s.run("codex", &["exec", "hi"], false);
        read("codex-models.json").contains(r#""kept":true"#)
    };
    assert!(launch_with(|kept| kept["models"][0]["kept"] = true.into()));
    // Another size means another Codex: it is asked again.
    assert!(!launch_with(|kept| kept["of"][1] = 0.into()));
}

#[test]
fn claude_starts_with_its_requests_going_to_the_router() {
    let s = Setup::new();
    let seen = s.run("claude", &["-p", "hi"], false);
    // Claude Code is told it talks to Anthropic, which Remote Control needs, and the router is its HTTP proxy.
    assert!(seen.contains("URL http://api.anthropic.com"), "{seen}");
    assert!(
        seen.contains(&format!("PROXY http://127.0.0.1:{}", s.port)),
        "{seen}"
    );
    assert!(seen.contains("-p hi"), "{seen}");
    let plain = s.run("claude", &["-p", "hi"], true);
    assert!(!plain.contains("127.0.0.1"), "{plain}");
}

/// `mmate run <profile>` starts Claude Code on the profile's model, its header in a `--settings` file, whatever the saved
/// mode says, and refuses rather than start Claude Code on the subscription.
#[test]
fn a_profile_starts_claude_on_its_model_with_its_header() {
    let s = Setup::new();
    // A saved `off` is for other sessions.
    std::fs::create_dir_all(s.dir.join("state")).unwrap();
    std::fs::write(s.dir.join("state").join("mode"), "off").unwrap();
    let tool = s.tool();
    let (seen, _) = s.run_with("run", &["u", "-p", "hi"], false, |c| {
        c.env("MMATE_REAL_CLAUDE", &tool)
            .env_remove("ANTHROPIC_CUSTOM_HEADERS");
    });
    let settings = std::fs::read_dir(s.dir.join("state").join("profiles"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let text = std::fs::read_to_string(settings.path()).unwrap();
    assert!(
        text.starts_with(
            r#"{"env":{"ANTHROPIC_CUSTOM_HEADERS":"x-mmate-profile: u\nx-mmate-profile-since: "#
        ),
        "{text}"
    );
    assert!(seen.contains("ARGS --settings "), "{seen}");
    assert!(!seen.contains("x-mmate-profile"), "{seen}");
    assert!(
        seen.contains("--model m1 --dangerously-skip-permissions -p hi"),
        "{seen}"
    );
    assert!(seen.contains("URL http://api.anthropic.com"), "{seen}");

    let run = |args: &[&str], bypass: bool| {
        let mut c = Command::new(MMATE);
        c.arg("run")
            .args(args)
            .current_dir(&s.dir)
            .env("MMATE_CONFIG", s.dir.join("config.jsonc"))
            .env("MMATE_STATE", s.dir.join("state"))
            .env("MMATE_REAL_CLAUDE", &tool)
            .env("SEEN", s.dir.join("seen.txt"))
            .env_remove("MMATE_MODE")
            .env_remove("MMATE_BYPASS");
        if bypass {
            c.env("MMATE_BYPASS", "1");
        }
        let out = c.output().unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let _ = std::fs::remove_file(s.dir.join("seen.txt"));
    let (code, out, _) = run(&[], false);
    assert_eq!(code, Some(0));
    assert!(
        out.contains("u  m1  (--dangerously-skip-permissions)"),
        "{out}"
    );
    let (code, _, err) = run(&["nope"], false);
    assert_eq!(code, Some(1));
    assert!(
        err.contains("no profile \"nope\"") && err.contains("u  m1"),
        "{err}"
    );
    let (code, _, err) = run(&["u"], true);
    assert_eq!(code, Some(78), "{err}");
    assert!(err.contains("subscription"), "{err}");
    assert!(!s.dir.join("seen.txt").exists(), "Claude Code was started");
}

/// Claude Code applies a settings file's `env` over what the launcher sets, so one that names another base URL or a
/// cloud provider would take a plain launch around mmate: it stops instead.
#[test]
fn a_setting_that_would_take_a_plain_launch_around_mmate_stops_it() {
    let s = Setup::new();
    let config = s.dir.join("claude-config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join(".claude.json"),
        r#"{ "env": { "ANTHROPIC_BASE_URL": "http://gateway" } }"#,
    )
    .unwrap();
    let out = Command::new(MMATE)
        .args(["claude", "-p", "hi"])
        .current_dir(&s.dir)
        .env("CLAUDE_CONFIG_DIR", &config)
        .env("MMATE_CONFIG", s.dir.join("config.jsonc"))
        .env("MMATE_STATE", s.dir.join("state"))
        .env("MMATE_REAL_CLAUDE", s.tool())
        .env("SEEN", s.dir.join("seen.txt"))
        .env_remove("MMATE_MODE")
        .env_remove("MMATE_BYPASS")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(78), "{err}");
    assert!(
        err.contains(".claude.json sets ANTHROPIC_BASE_URL"),
        "{err}"
    );
    assert!(!s.dir.join("seen.txt").exists(), "Claude Code was started");

    // A cloud switch in the environment stops it too.
    std::fs::remove_file(config.join(".claude.json")).unwrap();
    let out = Command::new(MMATE)
        .args(["claude", "-p", "hi"])
        .current_dir(&s.dir)
        .env("CLAUDE_CONFIG_DIR", &config)
        .env("CLAUDE_CODE_USE_BEDROCK", "1")
        .env("MMATE_CONFIG", s.dir.join("config.jsonc"))
        .env("MMATE_STATE", s.dir.join("state"))
        .env("MMATE_REAL_CLAUDE", s.tool())
        .env("SEEN", s.dir.join("seen.txt"))
        .env_remove("MMATE_MODE")
        .env_remove("MMATE_BYPASS")
        .env_remove("CLAUDE_CODE_ENTRYPOINT")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(78), "{err}");
    assert!(
        err.contains("your environment sets CLAUDE_CODE_USE_BEDROCK"),
        "{err}"
    );
    assert!(!s.dir.join("seen.txt").exists(), "Claude Code was started");

    // A flag that only prints is told apart before the `/model` rows go in front of it.
    let (seen, _) = s.run_with("claude", &["--version"], false, |c| {
        c.env("CLAUDE_CODE_USE_BEDROCK", "1");
    });
    assert!(
        seen.contains("ARGS --settings ") && seen.contains("--version"),
        "{seen}"
    );

    // A command that asks no model runs all the same.
    let (seen, _) = s.run_with("claude", &["mcp", "list"], false, |c| {
        c.env("CLAUDE_CODE_USE_BEDROCK", "1");
    });
    assert!(seen.contains("ARGS mcp list"), "{seen}");

    // Without mmate on purpose, it runs.
    let (seen, _) = s.run_with("claude", &["-p", "hi"], false, |c| {
        c.env("MMATE_MODE", "off");
    });
    assert!(seen.contains("ARGS"), "{seen}");
}

/// A source build passes the version check whatever its age, and an old one would leave Claude ids to Claude.
#[test]
fn a_router_that_does_not_know_profiles_is_not_used_for_one() {
    use std::io::{Read, Write};
    let s = Setup::new();
    let listener = std::net::TcpListener::bind(("127.0.0.1", s.port)).unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 1024]);
            let body = r#"{"ok":true,"pid":1,"version":"0.0.0-development"}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    let out = Command::new(MMATE)
        .args(["run", "u"])
        .current_dir(&s.dir)
        .env("CLAUDE_CONFIG_DIR", s.dir.join("claude-config"))
        .env("MMATE_CONFIG", s.dir.join("config.jsonc"))
        .env("MMATE_STATE", s.dir.join("state"))
        .env("MMATE_REAL_CLAUDE", s.tool())
        .env("SEEN", s.dir.join("seen.txt"))
        .env_remove("MMATE_MODE")
        .env_remove("MMATE_BYPASS")
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(78), "{err}");
    assert!(err.contains("does not know profiles"), "{err}");
    assert!(!s.dir.join("seen.txt").exists(), "Claude Code was started");
}

/// Claude Code takes `HTTPS_PROXY` before `HTTP_PROXY`, so both are the router, and a proxy of the user's own in the
/// environment is the router's to use, not Claude Code's (ADR 0031). A proxy in Claude Code's settings, which it applies
/// over the environment after it starts, would take the request around the router: the router stays the base URL then,
/// and the launch says so.
#[test]
fn a_proxy_of_the_users_is_the_routers_to_use_and_one_in_their_settings_keeps_the_router_as_the_base_url()
 {
    let s = Setup::new();
    let router = format!("http://127.0.0.1:{}", s.port);
    let (seen, _) = s.run_with("claude", &["-p", "hi"], false, |c| {
        c.env("HTTPS_PROXY", "http://corp:3128")
            .env("HTTP_PROXY", "http://corp:3128");
    });
    assert!(seen.contains("URL http://api.anthropic.com"), "{seen}");
    assert!(seen.contains(&format!("PROXY {router}")), "{seen}");
    assert!(seen.contains(&format!("SPROXY {router}")), "{seen}");
    assert!(!seen.contains("corp"), "{seen}");

    let config = s.dir.join("claude-config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("settings.json"),
        r#"{ "env": { "HTTPS_PROXY": "http://corp:3128" } }"#,
    )
    .unwrap();
    let (seen, stderr) = s.run_with("claude", &["-p", "hi"], false, |_| {});
    assert!(seen.contains(&format!("URL {router}")), "{seen}");
    assert!(!seen.contains("api.anthropic.com"), "{seen}");
    assert!(
        stderr.contains("settings.json sets a proxy")
            && stderr.contains("Remote Control is not available"),
        "{stderr}"
    );
    // A proxy the router cannot open a tunnel through (SOCKS, or one reached over TLS) is no different: Claude Code
    // would take the request there, or the router would answer every HTTPS request with a 502.
    std::fs::remove_file(config.join("settings.json")).unwrap();
    let (seen, stderr) = s.run_with("claude", &["-p", "hi"], false, |c| {
        c.env("HTTPS_PROXY", "socks5://u:secret@corp:1080");
    });
    assert!(seen.contains(&format!("URL {router}")), "{seen}");
    assert!(
        stderr.contains("HTTPS_PROXY is a socks5:// proxy"),
        "{stderr}"
    );
    // What the shim prints never has the password. Claude Code's own environment keeps the user's variable as it was.
    assert!(!stderr.contains("secret"), "{stderr}");
    assert!(seen.contains("SPROXY socks5://"), "{seen}");
    // `off` is not asked about a proxy: it starts Claude Code with none of this.
    let (plain, stderr) = s.run_with("claude", &["-p", "hi"], true, |_| {});
    assert!(
        !plain.contains("127.0.0.1") && !stderr.contains("sets a proxy"),
        "{plain}{stderr}"
    );
}

/// npm installs a harness on Windows as a `.cmd`, which cmd.exe cannot hand a line break: what it runs is started, by
/// `mmate claude` and `mmate codex` alike.
#[cfg(windows)]
#[test]
fn a_harness_from_npm_gets_every_argument_as_typed() {
    if Command::new("node").arg("--version").output().is_err() {
        assert!(std::env::var_os("CI").is_none(), "no node on this runner");
        eprintln!("skipped: node is not on the PATH");
        return;
    }
    let s = Setup::new();
    let cmd = s.dir.join("harness.cmd");
    std::fs::write(
        &cmd,
        "@ECHO off\r\n  SET \"_prog=node\"\r\n\"%_prog%\"  \"%dp0%\\cli.js\" %*\r\n",
    )
    .unwrap();
    std::fs::write(
        s.dir.join("cli.js"),
        "require('fs').writeFileSync(process.env.SEEN, JSON.stringify(process.argv.slice(2)))",
    )
    .unwrap();
    let typed = ["line1\nline2", r#"{"a":"b c"}"#, "a&b", "%PATH%", ""];
    for (harness, bypass) in [("claude", false), ("claude", true), ("codex", true)] {
        s.run_with(harness, &typed, bypass, |c| {
            c.env(format!("MMATE_REAL_{}", harness.to_uppercase()), &cmd);
        });
        // The file itself: `run_with` takes the quotes out of what it returns.
        let seen = std::fs::read_to_string(s.dir.join("seen.txt")).unwrap();
        let mut seen: Vec<String> = serde_json::from_str(&seen).unwrap();
        // Claude Code also gets the `/model` rows of the config's `m1`, in a file of mmate's own.
        if harness == "claude" && !bypass {
            assert_eq!(seen.remove(0), "--settings");
            assert!(seen.remove(0).ends_with(".json"));
        }
        assert_eq!(seen, typed, "{harness}");
    }
}

/// Programs capture what the shim prints, and the router a session starts outlives it: it must not hold those pipes. And
/// the shim is written over and removed while sessions run it.
#[cfg(windows)]
#[test]
fn a_running_windows_shim_holds_no_pipe_open_and_is_replaced_and_removed() {
    use std::io::Read;
    use std::process::{Child, Stdio};
    use std::time::Duration;
    let s = Setup::new();
    let state = s.dir.join("state");
    let shims = state.join("shims");
    // A harness that runs until its `STOP` file is there, for five minutes at most.
    let waits = s.dir.join("waits.cmd");
    std::fs::write(
        &waits,
        "@echo off\r\nif \"%1\"==\"debug\" exit /b 1\r\necho up> \"%~dp0%STOP%.up\"\r\n:wait\r\nif exist \"%~dp0%STOP%\" exit /b 0\r\n\
         if exist \"%~dp0stop-all\" exit /b 0\r\nset /a n+=1\r\nif %n% geq 300 exit /b 1\r\n\
         ping -n 2 127.0.0.1 >nul\r\ngoto wait\r\n",
    )
    .unwrap();
    // However the test ends, so do the sessions.
    struct Sessions(PathBuf, Vec<Child>);
    impl Drop for Sessions {
        fn drop(&mut self) {
            let _ = std::fs::write(self.0.join("stop-all"), "");
            for child in &mut self.1 {
                let _ = child.wait();
            }
        }
    }
    let mut sessions = Sessions(s.dir.clone(), Vec::new());
    let env = |c: &mut Command| {
        c.env("MMATE_STATE", &state)
            .env("MMATE_CONFIG", s.dir.join("config.jsonc"))
            .env("MMATE_REAL_CODEX", &waits)
            .env_remove("MMATE_BYPASS")
            .env_remove("MMATE_MODE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    };
    let shim = |stop: &str| {
        let mut c = Command::new("codex");
        env(&mut c);
        c.env("PATH", &shims).env("STOP", stop);
        c
    };
    let up = |stop: &str| {
        let file = s.dir.join(format!("{stop}.up"));
        for _ in 0..600 {
            if file.is_file() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the session {stop} did not start");
    };
    let mmate = |args: &[&str]| {
        let mut c = Command::new(MMATE);
        env(&mut c);
        c.args(args)
            .env("PATH", s.dir.join("empty"))
            .env("LOCALAPPDATA", s.dir.join("empty"))
            .env("USERPROFILE", s.dir.join("empty"))
            .stderr(Stdio::piped())
            .output()
            .unwrap()
    };
    let ok = |args: &[&str]| {
        let out = mmate(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    ok(&["install", "shims"]);

    // The first session starts the router; a second one keeps it running.
    let mut first = shim("stop-first").stdout(Stdio::piped()).spawn().unwrap();
    let mut pipe = first.stdout.take().unwrap();
    sessions.1.push(first);
    let (closed, on_close) = std::sync::mpsc::channel();
    std::thread::spawn(move || closed.send(pipe.read_to_end(&mut Vec::new()).is_ok()));
    up("stop-first");
    let mut other = Command::new(MMATE);
    env(&mut other);
    other.arg("codex").env("STOP", "stop-other");
    sessions.1.push(other.spawn().unwrap());
    up("stop-other");
    std::fs::write(s.dir.join("stop-first"), "").unwrap();
    assert!(
        on_close.recv_timeout(Duration::from_secs(30)).is_ok(),
        "the output of an ended session is still open"
    );

    // Two generations of the shim running: written over in between, then removed.
    sessions.1.push(shim("stop-old").spawn().unwrap());
    up("stop-old");
    ok(&["install", "shims"]);
    sessions.1.push(shim("stop-new").spawn().unwrap());
    up("stop-new");
    ok(&["uninstall", "shims"]);
    assert!(!shims.join("codex.exe").exists());
}

/// `install shims` writes a launcher for each harness on the PATH, which runs the harness through mmate, and the real harness
/// is never the shim itself.
#[test]
fn a_shim_runs_the_tool_through_mmate_and_is_never_its_own_real_tool() {
    let s = Setup::new();
    let state = s.dir.join("state");
    let empty = s.dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let mmate = |args: &[&str], path: &std::path::Path, codex: bool| {
        let mut c = Command::new(MMATE);
        c.args(args)
            .env("MMATE_STATE", &state)
            .env("MMATE_CONFIG", s.dir.join("config.jsonc"))
            .env("PATH", path)
            // No Claude Desktop, no VS Code settings: only the stand-ins.
            .env("LOCALAPPDATA", &empty)
            .env("HOME", &empty)
            .env("USERPROFILE", &empty)
            .env_remove("MMATE_REAL_CLAUDE")
            .env_remove("MMATE_REAL_COPILOT")
            .env_remove("MMATE_REAL_CODEX")
            // In a `mise activate` shell `doctor` would ask mise for the PATH instead.
            .env_remove("__MISE_DIFF");
        if codex {
            c.env("MMATE_REAL_CODEX", s.tool());
        }
        c.output().unwrap()
    };
    let shims = state.join("shims");
    // Windows: the shim of an older mmate is reported, and replaced.
    let old = shims.join("codex.cmd");
    if cfg!(windows) {
        std::fs::create_dir_all(&shims).unwrap();
        std::fs::write(&old, "@echo off\r\n").unwrap();
        let doctor = mmate(&["doctor"], &empty, true);
        let text = String::from_utf8_lossy(&doctor.stdout);
        assert!(
            text.contains("the codex shim is from an older mmate"),
            "{text}"
        );
    }
    // Twice: a shim is written over.
    for _ in 0..2 {
        let out = mmate(&["install", "shims"], &empty, true);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let mut written: Vec<_> = std::fs::read_dir(&shims)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    written.sort();
    // Only codex is installed.
    let wanted: &[&str] = if cfg!(windows) {
        &["codex.exe", "codex.exe.real"]
    } else {
        &["codex"]
    };
    assert_eq!(written, wanted);

    // Under another state folder these shims are still shims, not the real harness.
    if cfg!(windows) {
        let other = s.dir.join("other-state");
        Command::new(MMATE)
            .args(["install", "shims"])
            .env("MMATE_STATE", &other)
            .env("MMATE_CONFIG", s.dir.join("config.jsonc"))
            .env("PATH", &shims)
            .env_remove("MMATE_REAL_CODEX")
            .output()
            .unwrap();
        assert!(!other.join("shims").join("codex.exe").exists());
    }

    // With only the shim folder on the PATH there is no real harness to find.
    let doctor = mmate(&["doctor"], &shims, false);
    let text = String::from_utf8_lossy(&doctor.stdout);
    assert!(text.contains("--   Codex is not installed"), "{text}");

    // Started by name, as a program does it (which on Windows passes over a `.cmd`), the shim runs `mmate codex`, which
    // runs the real one. What was typed reaches it, a first `--` included.
    let seen = s.dir.join("seen.txt");
    let ran = Command::new("codex")
        .args(["--", "--help"])
        .env("PATH", &shims)
        .env("MMATE_BYPASS", "1")
        .env("MMATE_STATE", &state)
        .env("MMATE_REAL_CODEX", s.tool())
        .env("SEEN", &seen)
        .output()
        .unwrap();
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    let seen = std::fs::read_to_string(&seen).unwrap();
    assert!(seen.contains("ARGS -- --help"), "{seen}");

    let out = mmate(&["uninstall", "shims"], &empty, false);
    assert!(out.status.success());
    assert_eq!(std::fs::read_dir(&shims).unwrap().count(), 0);
}
