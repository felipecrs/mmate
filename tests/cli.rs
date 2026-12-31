//! The command line itself: what it accepts, what it refuses and with which exit code, what reaches a harness
//! untouched, and what each command says when there is nothing yet. Every run is hermetic: its own state and
//! config, a private port, no Claude Desktop, and a PATH holding only stand-in harnesses.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const MMATE: &str = env!("CARGO_BIN_EXE_mmate");

/// Text with every non-ASCII character as `?`.
fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_ascii() { c } else { '?' })
        .collect()
}

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(config: &str) -> Env {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "mmate cli José & Ana ñ {}-{stamp}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["bin", "home", "state"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let env = Env { dir };
        if !config.is_empty() {
            std::fs::write(env.config(), config).unwrap();
        }
        env
    }

    fn config(&self) -> PathBuf {
        self.dir.join("config.jsonc")
    }

    /// The stand-ins and nothing else.
    fn path(&self) -> std::ffi::OsString {
        self.dir.join("bin").into()
    }

    /// A stand-in harness on this PATH that appends its arguments to `<name>.seen` beside it.
    fn tool(&self, name: &str) {
        // The PATH of these tests has no dirname or basename.
        self.script(
            "bin",
            name,
            "echo %* >> \"%~dp0%~n0.seen\"",
            "echo \"$@\" >> \"$0.seen\"",
        );
    }

    /// A stand-in in `folder`: a `.cmd` of the first body on Windows, a shell script of the second elsewhere.
    fn script(&self, folder: &str, name: &str, cmd: &str, sh: &str) {
        let dir = self.dir.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(windows)]
        {
            let _ = sh;
            std::fs::write(
                dir.join(format!("{name}.cmd")),
                format!("@echo off\r\n{cmd}\r\n"),
            )
            .unwrap();
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = cmd;
            let path = dir.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{sh}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// What the stand-in `name` was run with, quotes left out (cmd.exe shows them as typed).
    fn seen(&self, name: &str) -> String {
        self.seen_in("bin", name)
    }

    fn seen_in(&self, folder: &str, name: &str) -> String {
        // cmd.exe writes the log in the console's code page, so a path with an accent in it is not UTF-8:
        // both sides of a comparison go through `plain`.
        let seen =
            std::fs::read(self.dir.join(folder).join(format!("{name}.seen"))).unwrap_or_default();
        plain(&String::from_utf8_lossy(&seen)).replace('"', "")
    }

    /// A command run in the folder `project`, with the relative PATH entry `bin` ahead of the stand-ins: it
    /// names `project/bin` there, and nothing from the home folder.
    fn in_project(&self, args: &[&str]) -> Command {
        let project = self.dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let mut dirs = vec![PathBuf::from("bin")];
        dirs.extend(std::env::split_paths(&self.path()));
        let mut c = self.command(args);
        c.current_dir(project)
            .env("PATH", std::env::join_paths(dirs).unwrap());
        c
    }

    fn command(&self, args: &[&str]) -> Command {
        self.command_of(Path::new(MMATE), args)
    }

    fn command_of(&self, program: &Path, args: &[&str]) -> Command {
        let mut c = Command::new(program);
        let home = self.dir.join("home");
        c.args(args)
            .env("MMATE_STATE", self.dir.join("state"))
            .env("MMATE_CONFIG", self.config())
            .env("PATH", self.path())
            .env("LOCALAPPDATA", &home)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .stdin(Stdio::null());
        for name in [
            "MMATE_REAL_CLAUDE",
            "MMATE_REAL_CODEX",
            "MMATE_REAL_COPILOT",
            "MMATE_REAL_OPENCODE",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "APPDATA",
            "MMATE_VSIX",
            "MMATE_MODE",
            "MMATE_BYPASS",
            "CLAUDE_CODE_ENTRYPOINT",
            "CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST",
            "SHELL",
            // A shell with `mise activate` would have the lookups ask mise.
            "__MISE_DIFF",
            "__MISE_ORIG_PATH",
            "__MISE_ACTIVATE_DIR",
        ] {
            c.env_remove(name);
        }
        c
    }

    fn run(&self, args: &[&str]) -> Run {
        Run(self.command(args).output().unwrap())
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Run(Output);

impl Run {
    fn code(&self) -> Option<i32> {
        self.0.status.code()
    }
    fn out(&self) -> String {
        String::from_utf8_lossy(&self.0.stdout).into_owned()
    }
    fn err(&self) -> String {
        String::from_utf8_lossy(&self.0.stderr).into_owned()
    }
}

impl std::fmt::Display for Run {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "exit {:?}\nstdout:\n{}\nstderr:\n{}",
            self.code(),
            self.out(),
            self.err()
        )
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The port of a stand-in router that is up before the harness is launched and says it is this version. It keeps its
/// port for as long as the tests run, so no other program can take it.
fn router_already_running() -> u16 {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // A thread each: a session's registration stays open.
            std::thread::spawn(move || {
                let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
                let asked = lines.next().unwrap_or_default();
                lines.take_while(|l| !l.is_empty()).for_each(drop);
                if asked.starts_with("GET /__healthz ") {
                    let body = serde_json::json!({
                        "ok": true, "pid": std::process::id(), "version": env!("CARGO_PKG_VERSION"), "profiles": true
                    })
                    .to_string();
                    let _ = write!(
                        &stream,
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                } else {
                    let _ = std::io::copy(&mut &stream, &mut std::io::sink());
                }
            });
        }
    });
    port
}

/// A config with one model whose provider needs no key, on a private port.
fn with_model() -> String {
    with_model_on(free_port())
}

fn with_model_on(port: u16) -> String {
    format!(
        r#"{{ "listen": {{ "port": {} }}, "auditLog": "", "sources": {{ "codex": false }},
             "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://127.0.0.1:9" }} }},
             "models": {{ "big": {{ "provider": "p", "id": "glm-5" }} }} }}"#,
        port
    )
}

/// A config with no models, on a private port.
fn empty() -> String {
    format!(
        r#"{{ "listen": {{ "port": {} }}, "sources": {{ "codex": false }}, "auditLog": "" }}"#,
        free_port()
    )
}

#[test]
fn every_argument_after_the_tool_reaches_it_untouched() {
    // The router's start is not what this tests, and it has a time limit that a busy machine can pass.
    let env = Env::new(&with_model_on(router_already_running()));
    env.tool("codex");
    let run = env.run(&["codex", "--config", "x=\"y\"", "--version"]);
    assert_eq!(run.code(), Some(0), "{run}");
    let seen = env.seen("codex");
    assert!(
        seen.trim_end().ends_with("--config x=y --version"),
        "{seen}"
    );
    // mmate's own options before the harness point it at the router; the harness's come last.
    assert!(seen.contains("model_providers.mmate.base_url="), "{seen}");
}

#[test]
fn an_unknown_command_is_a_usage_error() {
    let env = Env::new(&empty());
    let run = env.run(&["xyzzy"]);
    assert_eq!(run.code(), Some(2));
    assert_eq!(
        run.err().trim(),
        "mmate: unknown command \"xyzzy\". Run 'mmate --help'."
    );
    assert!(run.out().is_empty());
    let typo = env.run(&["stauts"]);
    assert!(typo.err().contains("Did you mean \"status\"?"), "{typo}");
    let nested = env.run(&["auth", "bogus"]);
    assert!(
        nested.err().contains("Run 'mmate auth --help'."),
        "{nested}"
    );
}

#[test]
fn help_is_grouped_and_every_command_has_its_own() {
    let env = Env::new(&empty());
    let help = env.run(&["--help"]);
    assert_eq!(help.code(), Some(0));
    for group in ["Set up:", "Run:", "Router:", "Inspect:", "Exit codes:"] {
        assert!(help.out().contains(group), "{help}");
    }
    assert!(!help.out().contains("attach") && !help.out().contains("--on-demand"));
    // `--help` shows the command's help instead of running it.
    let status = env.run(&["status", "--help"]);
    assert_eq!(status.code(), Some(0));
    assert!(status.out().contains("--minutes"), "{status}");
    assert!(!status.out().contains("NEEDS ATTENTION"));
    let install = env.run(&["help", "install"]);
    assert!(install.out().contains("--binary"), "{install}");
}

#[test]
fn the_config_flag_comes_before_the_command() {
    let env = Env::new(&empty());
    let other = env.dir.join("other.jsonc");
    std::fs::write(&other, with_model()).unwrap();
    let run = env.run(&["--config", other.to_str().unwrap(), "models"]);
    assert_eq!(run.code(), Some(0), "{run}");
    assert!(run.out().contains("big"), "{run}");
    let after = env.run(&["models", "--config", other.to_str().unwrap()]);
    assert_eq!(after.code(), Some(2));
    assert!(after.err().starts_with("mmate: "), "{after}");
}

#[test]
fn positionals_after_flags_and_bad_numbers() {
    let env = Env::new(&with_model());
    let set = env.run(&["mode", "--session", "abc", "native"]);
    assert_eq!(set.code(), Some(0), "{set}");
    assert_eq!(set.out().trim(), "native for session abc");
    assert_eq!(
        env.run(&["mode", "--session", "abc"]).out().trim(),
        "native"
    );
    assert_eq!(env.run(&["mode"]).out().trim(), "on");
    let bad = env.run(&["mode", "--session", "../x", "native"]);
    assert_eq!(bad.code(), Some(1), "{bad}");
    assert!(
        bad.err().contains("up to 64 letters, digits and dashes"),
        "{bad}"
    );
    let cleared = env.run(&["mode", "--clear", "--session", "abc"]);
    assert!(
        cleared.out().contains("follows the default (on)"),
        "{cleared}"
    );

    // Only the model named is checked, and the reason is given.
    let check = env.run(&["check", "--json", "nope"]);
    assert_eq!(check.code(), Some(1), "{check}");
    let results: serde_json::Value = serde_json::from_str(&check.out()).unwrap();
    assert_eq!(results.as_array().unwrap().len(), 1);
    assert_eq!(results[0]["ok"], false);
    assert!(results[0]["error"].as_str().unwrap().contains("no model"));

    for bad in [
        &["status", "--minutes", "abc"][..],
        &["logs", "-n", "x"],
        &["debug", "effort", "--samples", "x"],
    ] {
        let run = env.run(bad);
        assert_eq!(run.code(), Some(2), "{bad:?}: {run}");
        assert!(run.err().starts_with("mmate: invalid value"), "{run}");
    }
}

#[test]
fn a_short_name_is_checked_and_a_failure_says_why() {
    let port = free_port();
    let env = Env::new(&format!(
        r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "sources": {{ "codex": false }},
             "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://127.0.0.1:9", "auth": {{ "env": "MMATE_TEST_NO_SUCH_KEY" }} }} }},
             "models": {{ "big": {{ "provider": "p", "id": "glm-5" }} }} }}"#
    ));
    let run = env.run(&["check", "big"]);
    assert_eq!(run.code(), Some(1), "{run}");
    assert!(
        run.out().starts_with(
            "FAIL big  401 Unauthorized: MMATE_TEST_NO_SUCH_KEY is not set in the router's environment"
        ),
        "{run}"
    );
    let models = env.run(&["models"]);
    assert!(models.out().starts_with("MODEL"), "{models}");
    assert!(models.out().contains("missing"), "{models}");
}

/// The Auto mode judge answers a request of its own for each tool call, and `stuck.model` is silent until a command
/// keeps failing, so `check` with no names asks both.
#[test]
fn check_asks_the_auto_mode_judge_and_the_stuck_model_too() {
    let port = free_port();
    let env = Env::new(&format!(
        r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "sources": {{ "codex": false }},
             "harnesses": {{ "claude": {{ "model": "big", "autoMode": "judge", "stuck": {{ "model": "strong" }} }} }},
             "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://127.0.0.1:9", "auth": {{ "env": "MMATE_TEST_NO_SUCH_KEY" }} }} }},
             "models": {{ "big": {{ "provider": "p", "id": "glm-5" }}, "judge": {{ "provider": "p", "id": "flash" }},
                          "strong": {{ "provider": "p", "id": "glm-6" }} }} }}"#
    ));
    let run = env.run(&["check"]);
    for model in ["big", "judge", "strong"] {
        assert!(run.out().contains(&format!("FAIL {model} ")), "{run}");
    }
}

#[test]
fn empty_states_say_what_to_do() {
    let env = Env::new(&empty());
    for args in [&["models"][..], &["check"]] {
        let run = env.run(args);
        assert_eq!(run.code(), Some(0), "{run}");
        assert!(run.out().starts_with("no models yet: add one"), "{run}");
    }
    let logs = env.run(&["logs"]);
    assert!(logs.out().starts_with("no requests logged yet"), "{logs}");
    let auth = env.run(&["auth", "list"]);
    assert!(auth.out().starts_with("no credentials stored"), "{auth}");
    let missing = Env::new("");
    let run = missing.run(&["models"]);
    assert_eq!(run.code(), Some(1));
    assert!(
        run.err().starts_with("mmate: no config at ") && run.err().contains("run 'mmate setup'"),
        "{run}"
    );
}

#[test]
fn a_closed_output_pipe_ends_quietly() {
    let models: Vec<String> = (0..3000)
        .map(|i| {
            format!(
                r#""model{i}": {{ "provider": "p", "id": "vendor/a-long-enough-model-id-{i}" }}"#
            )
        })
        .collect();
    let env = Env::new(&format!(
        r#"{{ "sources": {{ "codex": false }}, "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://x" }} }}, "models": {{ {} }} }}"#,
        models.join(", ")
    ));
    let mut child = env
        .command(&["models"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("panicked"), "{err}");
    assert_eq!(out.status.code(), Some(0), "{err}");
}

#[test]
fn doctor_says_when_codexs_fallback_has_nothing_to_answer_with() {
    let config = with_model().replace(
        r#""sources": { "codex": false },"#,
        r#""harnesses": { "codex": { "models": { "gpt-x": "big" }, "fallbackToNative": true } },"#,
    );
    let doctor = Env::new(&config).run(&["doctor"]);
    assert!(
        doctor
            .out()
            .contains(r#"no fallback for "gpt-x": there is no `codex login`"#),
        "{doctor}"
    );
}

#[test]
fn doctor_reports_what_a_launch_would_refuse() {
    let env = Env::new(&with_model());
    let mut c = env.command(&["doctor", "--quiet"]);
    let doctor = Run(c.env("CLAUDE_CODE_USE_BEDROCK", "1").output().unwrap());
    assert_eq!(doctor.code(), Some(1), "{doctor}");
    assert!(
        doctor
            .out()
            .contains("FAIL your environment sets CLAUDE_CODE_USE_BEDROCK"),
        "{doctor}"
    );
    // It is this shell's, so `status` does not carry it to other sessions.
    let status = env.run(&["status", "--json"]);
    assert_eq!(status.code(), Some(0), "{status}");
    assert!(!status.out().contains("BEDROCK"), "{status}");
}

#[test]
fn doctor_tells_info_from_failure_and_status_shows_what_it_found() {
    let env = Env::new(&with_model());
    // No harness is installed and the model needs no key: nothing to fix, so nothing to say.
    let quiet = env.run(&["doctor", "--quiet"]);
    assert_eq!(quiet.code(), Some(0), "{quiet}");
    assert!(quiet.out().is_empty(), "{quiet}");
    let doctor = env.run(&["doctor"]);
    assert!(
        doctor.out().contains("--   Codex is not installed"),
        "{doctor}"
    );
    assert!(!doctor.out().contains("FAIL"), "{doctor}");
    let status = env.run(&["status"]);
    assert_eq!(status.code(), Some(0), "{status}");
    assert!(status.out().contains("checked"), "{status}");

    // A record that names an older mmate, as an upgrade can leave it.
    let older = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(if cfg!(windows) {
            "older-mmate.cmd"
        } else {
            "older-mmate"
        });
    let record = env.dir.join("state").join("bin");
    std::fs::write(&record, older.display().to_string()).unwrap();
    let doctor = env.run(&["doctor"]);
    assert_eq!(doctor.code(), Some(1), "{doctor}");
    assert!(
        doctor.out().contains("FAIL `mmate install` recorded"),
        "{doctor}"
    );
    std::fs::remove_file(record).unwrap();

    std::fs::write(env.config(), empty()).unwrap();
    let doctor = env.run(&["doctor"]);
    assert_eq!(doctor.code(), Some(1));
    assert!(
        doctor.out().contains("FAIL no models yet: add one"),
        "{doctor}"
    );
    let status = env.run(&["status", "--json"]);
    assert_eq!(status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_str(&status.out()).unwrap();
    assert_eq!(v["ok"], false);
    assert!(
        v["problems"][0]
            .as_str()
            .unwrap()
            .starts_with("no models yet")
    );
    assert_eq!(v["unrouted"], serde_json::json!([]));
    let text = env.run(&["status"]);
    assert!(
        text.out()
            .trim_end()
            .ends_with("Run 'mmate doctor' for the fix."),
        "{text}"
    );
}

/// The Claude Code binary under Desktop's folder in this environment's stand-in home.
fn desktop_binary(home: &Path) -> PathBuf {
    #[cfg(windows)]
    return home.join("Claude-3p/claude-code/1.0.0/abc/claude.exe");
    #[cfg(not(windows))]
    return home.join(
        "Library/Application Support/Claude/claude-code/1.0.0/abc/claude.app/Contents/MacOS/claude",
    );
}

#[test]
fn path_flags_install_only_into_the_stand_ins() {
    let env = Env::new(&empty());
    env.tool("claude");
    env.tool("code");
    let home = env.dir.join("home");
    let desktop = desktop_binary(&home);
    std::fs::create_dir_all(desktop.parent().unwrap()).unwrap();
    std::fs::write(&desktop, b"Desktop's own Claude Code").unwrap();
    std::fs::create_dir_all(home.join(".vscode")).unwrap();
    let binary = env.dir.join(if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    });
    std::fs::write(&binary, b"a stand-in Claude Code").unwrap();
    let from = env.dir.join("checkout");
    let vsix = env.dir.join("mmate.vsix");

    // A path flag needs its target named.
    let refused = env.run(&["install", "plugin", "--binary", binary.to_str().unwrap()]);
    assert_eq!(refused.code(), Some(2), "{refused}");
    assert!(
        refused
            .err()
            .starts_with("mmate: --binary is for 'mmate install desktop' only"),
        "{refused}"
    );

    let run = env.run(&[
        "install",
        "--binary",
        binary.to_str().unwrap(),
        "desktop",
        "plugin",
        "vscode",
        "--from",
        from.to_str().unwrap(),
        "--vsix",
        vsix.to_str().unwrap(),
    ]);
    assert_eq!(run.code(), Some(0), "{run}");
    assert_eq!(
        std::fs::read(&desktop).unwrap(),
        b"Desktop's own Claude Code",
        "Desktop's binary is left alone"
    );
    assert!(PathBuf::from(format!("{}.real", binary.display())).is_file());
    let claude = env.seen("claude");
    assert!(
        claude.contains(&plain(&format!(
            "plugin install mmate --marketplace {} --scope user -y",
            from.display()
        ))),
        "{claude}"
    );
    assert!(!claude.contains("marketplace update"), "{claude}");
    let code = env.seen("code");
    assert!(
        code.contains(&plain(&format!(
            "--install-extension {} --force",
            vsix.display()
        ))),
        "{code}"
    );
    let argv = std::fs::read_to_string(home.join(".vscode/argv.json")).unwrap();
    assert!(argv.contains("felipecrs.mmate"), "{argv}");
}

#[test]
fn the_antigravity_tool_is_added_to_each_harness_and_removed() {
    // The first brace is the config's own.
    let env = Env::new(&empty().replacen('{', r#"{ "antigravitySubagent": true,"#, 1));
    env.tool("claude");
    env.tool("copilot");
    // A `codex` that writes the table `codex mcp add` would.
    let codex = env.dir.join("home").join(".codex");
    std::fs::create_dir_all(&codex).unwrap();
    env.script(
        "bin",
        "codex",
        "echo %* >> \"%~dp0%~n0.seen\"\nif \"%2\"==\"add\" echo [mcp_servers.mmate]>> \"%USERPROFILE%\\.codex\\config.toml\"",
        "echo \"$@\" >> \"$0.seen\"\nif [ \"$2\" = add ]; then echo '[mcp_servers.mmate]' >> \"$HOME/.codex/config.toml\"; fi",
    );

    let run = env.run(&["install", "antigravity"]);
    assert_eq!(run.code(), Some(0), "{run}");
    let claude = env.seen("claude");
    assert!(
        claude.contains("mcp add --scope user mmate -- "),
        "{claude}"
    );
    assert!(claude.contains("--config "), "{claude}");
    let copilot = env.seen("copilot");
    assert!(
        copilot.contains("mcp add --timeout 3600000 mmate -- "),
        "{copilot}"
    );
    assert!(env.seen("codex").contains("mcp add mmate -- "), "{run}");
    let toml = std::fs::read_to_string(codex.join("config.toml")).unwrap();
    assert!(
        toml.replace('\r', "")
            .starts_with("[mcp_servers.mmate]\ntool_timeout_sec = 3600\n"),
        "{toml}"
    );

    let run = env.run(&["uninstall", "antigravity"]);
    assert_eq!(run.code(), Some(0), "{run}");
    let (claude, codex) = (env.seen("claude"), env.seen("codex"));
    assert!(claude.contains("mcp get mmate"), "{claude}");
    assert!(run.out().contains("removed"), "{run}");
    assert!(codex.trim_end().ends_with("mcp remove mmate"), "{codex}");
}

#[test]
fn the_band_installs_from_the_files_inside_the_binary() {
    let env = Env::new(&empty());
    env.tool("claude");
    let run = env.run(&["install", "plugin"]);
    assert_eq!(run.code(), Some(0), "{run}");
    let band = env.dir.join("state").join("band");
    let claude = env.seen("claude");
    assert!(
        claude.contains(&plain(&format!(
            "plugin install mmate --marketplace {} --scope user -y",
            band.display()
        ))),
        "{claude}"
    );
    // Nothing is fetched: no marketplace is read from GitHub.
    assert!(!claude.contains("felipecrs/mmate"), "{claude}");
    let manifest = std::fs::read_to_string(band.join(".claude-plugin/plugin.json")).unwrap();
    assert!(
        manifest.contains("\"version\": \"0.0.0-development+"),
        "{manifest}"
    );
    assert!(band.join("hooks/register.tsx").is_file());
    assert!(!band.join("node_modules").exists());
}

#[test]
fn setup_shows_its_plan_and_asks_first() {
    let env = Env::new("");
    let dry = env.run(&["setup", "--dry-run"]);
    assert_eq!(dry.code(), Some(0), "{dry}");
    assert!(dry.out().contains("write the config"), "{dry}");
    assert!(!env.config().exists());
    let asked = env.run(&["setup"]);
    assert_eq!(asked.code(), Some(2), "{asked}");
    assert!(asked.err().contains("'mmate setup --yes'"), "{asked}");
    assert!(!env.config().exists());

    let done = env.run(&["setup", "--yes"]);
    assert_eq!(done.code(), Some(0), "{done}");
    let out = done.out();
    assert!(out.contains("Next:"), "{out}");
    assert!(out.contains("mmate auth add openrouter"), "{out}");
    assert!(out.contains("mmate check"), "{out}");
    let text = std::fs::read_to_string(env.config()).unwrap();
    assert!(text.contains("\"credential\": \"openrouter\""), "{text}");
    // A second run finds nothing to do.
    let again = env.run(&["setup", "--yes"]);
    assert!(again.out().starts_with("Nothing to set up"), "{again}");
}

#[test]
fn a_renamed_copy_is_still_mmate() {
    let env = Env::new(&empty());
    let copy = env.dir.join(if cfg!(windows) {
        "mmate (1).exe"
    } else {
        "mmate (1)"
    });
    std::fs::copy(MMATE, &copy).unwrap();
    // Linux refuses to run a file another thread's fork still holds open for writing ("Text file busy"), which a
    // test that copies a program and runs it at once meets now and then: try again.
    let output = (0..20)
        .find_map(
            |_| match env.command_of(&copy, &["status", "--json"]).output() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    None
                }
                other => Some(other),
            },
        )
        .expect("the copy stayed busy")
        .unwrap();
    let run = Run(output);
    assert!(run.out().starts_with('{'), "{run}");
    assert!(!run.err().contains("cannot start"), "{run}");
}

#[test]
fn a_key_with_a_space_or_a_non_ascii_character_is_refused() {
    let env = Env::new(&empty());
    for key in ["sk-é-0123456789", "sk-abc 0123456789"] {
        let run = env.run(&["auth", "add", "x", "--key", key]);
        assert_eq!(run.code(), Some(1), "{run}");
        assert!(run.err().contains("paste the key alone"), "{run}");
    }
    assert!(
        env.run(&["auth", "list"])
            .out()
            .starts_with("no credentials")
    );
}

#[test]
fn opencode_on_never_writes_over_a_config_it_cannot_read() {
    let env = Env::new("");
    // A folder where the file should be: it exists, and cannot be read as text.
    std::fs::create_dir(env.config()).unwrap();
    let run = env.run(&["opencode", "on"]);
    assert_eq!(run.code(), Some(1), "{run}");
    assert!(
        run.err()
            .starts_with(&format!("mmate: cannot read {}: ", env.config().display())),
        "{run}"
    );
    assert!(env.config().is_dir());
}

#[test]
fn status_says_the_route_a_session_started_here_gets() {
    let env = Env::new(&with_model());
    let status = |vars: &[(&str, &str)]| -> serde_json::Value {
        let out = env
            .command(&["status", "--json"])
            .envs(vars.iter().copied())
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let plain = status(&[]);
    assert_eq!(
        (plain["launchMode"].as_str(), plain["bypass"].as_bool()),
        (Some("on"), Some(false))
    );
    assert_eq!(plain["savedUsd"].to_string(), "0.0");
    let off = status(&[("MMATE_MODE", "off")]);
    assert_eq!(
        (off["launchMode"].as_str(), off["bypass"].as_bool()),
        (Some("off"), Some(true))
    );
    assert_eq!(off["defaultMode"], "on");
    assert_eq!(status(&[("MMATE_BYPASS", "1")])["bypass"], true);
    env.run(&["mode", "native"]);
    let saved = status(&[]);
    assert_eq!(
        (saved["launchMode"].as_str(), saved["bypass"].as_bool()),
        (Some("native"), Some(false))
    );
    assert!(env.run(&["status"]).out().contains("route native"));
}

#[test]
fn status_and_logs_read_only_the_end_of_a_long_audit_log() {
    let env = Env::new("");
    let audit = env.dir.join("audit.jsonl");
    std::fs::write(
        env.config(),
        format!(
            r#"{{ "listen": {{ "port": {} }}, "sources": {{ "codex": false }}, "auditLog": {} }}"#,
            free_port(),
            serde_json::to_string(audit.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();
    // 100,000 requests from a week ago (60 MB, as long errors make them), then one now.
    let line = |at: &str, model: &str| {
        format!(
            r#"{{"at":"{at}","target":"p","model":"{model}","status":500,"totalMs":1000,"error":"{}","inputTokens":10,"outputTokens":5}}"#,
            "e".repeat(450)
        )
    };
    let now = mmate::router::now_ms();
    let old = line(&mmate::router::iso(now - 7 * 86_400_000), "old") + "\n";
    let log = old.repeat(100_000) + &line(&mmate::router::iso(now), "new") + "\n";
    std::fs::write(&audit, log).unwrap();

    let started = std::time::Instant::now();
    let status = env.run(&["status", "--json"]);
    let took = started.elapsed();
    let v: serde_json::Value = serde_json::from_str(&status.out()).unwrap();
    let models: Vec<&str> = v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["model"].as_str().unwrap())
        .collect();
    assert_eq!(models, ["new"], "{status}");
    // Reading every line takes about 6 s in a debug build; the end of the file, milliseconds (a
    // bound with room for a loaded machine).
    assert!(took < std::time::Duration::from_secs(3), "{took:?}");

    let logs = env.run(&["logs", "-n", "2", "--json"]);
    let out = logs.out();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{logs}");
    assert!(lines[1].contains("\"new\""), "{logs}");
}

#[test]
fn installing_the_shims_says_how_to_put_them_first_on_the_path() {
    let env = Env::new(&empty());
    env.tool("claude");
    let run = env.run(&["install", "shims"]);
    assert_eq!(run.code(), Some(0), "{run}");
    let last = run.out().lines().last().unwrap_or_default().to_string();
    assert!(
        last.starts_with("put the shims first on your PATH"),
        "{run}"
    );
    assert!(last.contains("shims"), "{run}");
}

/// A Codex login whose token has expired, in a `CODEX_HOME` of the environment's own.
fn stale_codex_login(env: &Env) -> PathBuf {
    use base64::Engine;
    let codex = env.dir.join("codex");
    std::fs::create_dir_all(&codex).unwrap();
    let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"exp":1000}"#);
    std::fs::write(
        codex.join("auth.json"),
        format!(r#"{{ "tokens": {{ "access_token": "h.{claims}.s", "account_id": "acct" }} }}"#),
    )
    .unwrap();
    codex
}

#[test]
fn listing_models_never_renews_a_login_and_a_request_renews_it_once() {
    // Two models on a provider that sends the Codex login, to a port nothing listens on.
    let env = Env::new(&format!(
        r#"{{ "listen": {{ "port": {} }}, "auditLog": "", "sources": {{ "codex": false }},
             "providers": {{ "p": {{ "api": "chat", "baseUrl": "http://127.0.0.1:9", "auth": {{ "credential": "codex" }},
                                  "headers": {{ "chatgpt-account-id": "${{CODEX_ACCOUNT_ID}}" }} }} }},
             "models": {{ "a": {{ "provider": "p", "id": "a" }}, "b": {{ "provider": "p", "id": "b" }} }} }}"#,
        free_port()
    ));
    let codex = stale_codex_login(&env);
    env.tool("codex");
    let renewals = || env.seen("codex").lines().count();
    let run = |args: &[&str]| {
        Run(env
            .command(args)
            .env("CODEX_HOME", &codex)
            .output()
            .unwrap())
    };

    let models = run(&["models"]);
    assert_eq!(models.code(), Some(0), "{models}");
    assert!(!models.out().contains("missing"), "{models}");
    let doctor = run(&["doctor"]);
    assert!(!doctor.out().contains("provider p"), "{doctor}");
    assert_eq!(renewals(), 0, "models and doctor only look at the token");

    run(&["check", "a"]);
    assert_eq!(renewals(), 1, "one request renews the login once");
}

/// The programs mmate runs for itself have your logins within reach, so the folder it was started in has no say in
/// which they are (the router keeps the folder of whatever started it).
#[test]
fn a_login_is_renewed_by_your_program_not_by_one_of_the_folder_mmate_runs_in() {
    let env = Env::new(&format!(
        r#"{{ "listen": {{ "port": {} }}, "auditLog": "", "sources": {{ "codex": false }},
             "providers": {{ "x": {{ "api": "chat", "baseUrl": "http://127.0.0.1:9", "auth": {{ "credential": "codex" }} }},
                            "c": {{ "api": "messages", "baseUrl": "http://127.0.0.1:9", "auth": {{ "credential": "claude-code" }} }} }},
             "models": {{ "x": {{ "provider": "x", "id": "x" }}, "c": {{ "provider": "c", "id": "c" }} }} }}"#,
        free_port()
    ));
    let codex = stale_codex_login(&env);
    let claude = env.dir.join("claude");
    std::fs::create_dir_all(&claude).unwrap();
    std::fs::write(
        claude.join(".credentials.json"),
        r#"{ "claudeAiOauth": { "accessToken": "stale", "expiresAt": 1000 } }"#,
    )
    .unwrap();
    for name in ["claude", "codex"] {
        env.tool(name);
        env.script(
            "project/bin",
            name,
            "echo ran >> \"%~dp0%~n0.seen\"",
            "echo ran >> \"$0.seen\"",
        );
    }

    let run = Run(env
        .in_project(&["check", "x", "c"])
        .env("CODEX_HOME", &codex)
        .env("CLAUDE_CONFIG_DIR", &claude)
        .output()
        .unwrap());
    for name in ["claude", "codex"] {
        assert_eq!(
            env.seen_in("project/bin", name),
            "",
            "the project's {name} ran: {run}"
        );
        assert_eq!(
            env.seen(name).lines().count(),
            1,
            "your {name} renews: {run}"
        );
    }
}

#[test]
fn a_mise_pin_where_mmate_runs_does_not_choose_the_program_that_renews() {
    let env = Env::new(&format!(
        r#"{{ "listen": {{ "port": {} }}, "auditLog": "", "sources": {{ "codex": false }},
             "providers": {{ "x": {{ "api": "chat", "baseUrl": "http://127.0.0.1:9", "auth": {{ "credential": "codex" }} }} }},
             "models": {{ "x": {{ "provider": "x", "id": "x" }} }} }}"#,
        free_port()
    ));
    let codex = stale_codex_login(&env);
    // A mise shim for `codex`, and a `mise` that answers as the folder's `mise.toml` would.
    env.tool("codex");
    env.script("shims", "codex", "exit /b 1", "exit 1");
    env.script(
        "bin",
        "mise",
        "%SystemRoot%\\System32\\chcp.com 65001 >nul\r\n\
         if exist mise.toml (for %%I in (pinned\\codex.cmd) do echo %%~fI) else (for %%I in (\"%~dp0codex.cmd\") do echo %%~fI)",
        "if [ -f mise.toml ]; then echo \"$PWD/pinned/codex\"; else echo \"${0%/*}/codex\"; fi",
    );
    env.script(
        "project/pinned",
        "codex",
        "echo ran >> \"%~dp0%~n0.seen\"",
        "echo ran >> \"$0.seen\"",
    );
    std::fs::write(env.dir.join("project/mise.toml"), "").unwrap();

    let mut dirs = vec![env.dir.join("shims")];
    dirs.extend(std::env::split_paths(&env.path()));
    let run = Run(env
        .in_project(&["check", "x"])
        .env("PATH", std::env::join_paths(dirs).unwrap())
        .env("CODEX_HOME", &codex)
        .output()
        .unwrap());
    assert_eq!(
        env.seen_in("project/pinned", "codex"),
        "",
        "the pinned codex ran: {run}"
    );
    assert_eq!(
        env.seen("codex").lines().count(),
        1,
        "your codex renews: {run}"
    );
}

#[test]
fn opencode_is_yours_and_runs_from_the_home_folder() {
    let env = Env::new(&format!(
        r#"{{ "listen": {{ "port": {} }}, "auditLog": "", "sources": {{ "codex": false, "opencode": true }} }}"#,
        free_port()
    ));
    // Each records the folder it runs in; `serve` then ends without an address, which fails the read at once.
    for folder in ["bin", "project/bin"] {
        env.script(
            folder,
            "opencode",
            "echo \"%CD%\" >> \"%~dp0%~n0.seen\"",
            "echo \"$PWD\" >> \"$0.seen\"",
        );
    }

    // `--version`, then `serve`.
    let status = Run(env.in_project(&["opencode", "status"]).output().unwrap());
    let refresh = Run(env.in_project(&["refresh"]).output().unwrap());
    assert_eq!(
        env.seen_in("project/bin", "opencode"),
        "",
        "{status}{refresh}"
    );
    // macOS's temporary folder is behind a link, which the shell resolves.
    let home = env.dir.join("home");
    let home = if cfg!(windows) {
        home
    } else {
        home.canonicalize().unwrap()
    };
    let home = plain(&home.to_string_lossy());
    let seen = env.seen("opencode");
    assert!(seen.lines().count() >= 2, "{seen}{status}{refresh}");
    for folder in seen.lines() {
        assert_eq!(folder.trim(), home, "{status}{refresh}");
    }
}

/// `secret-tool` is handed your keys. (`security` on macOS is run by its full path.)
#[cfg(target_os = "linux")]
#[test]
fn the_keychain_tool_is_yours_not_one_of_the_folder_mmate_runs_in() {
    let env = Env::new(r#"{ "auditLog": "" }"#);
    // Keeps the last key stored, with shell builtins only.
    env.script(
        "bin",
        "secret-tool",
        "",
        "echo ran >> \"$0.seen\"\n\
         case $1 in store) read -r key; printf %s \"$key\" > \"$0.key\" ;; lookup) read -r key < \"$0.key\"; printf %s \"$key\" ;; esac",
    );
    env.script("project/bin", "secret-tool", "", "echo ran >> \"$0.seen\"");

    let add = Run(env
        .in_project(&["auth", "add", "p", "--key", "sk-fake-mmate-0123456789"])
        .output()
        .unwrap());
    assert_eq!(add.code(), Some(0), "{add}");
    let on = Run(env
        .in_project(&["auth", "keychain", "on"])
        .output()
        .unwrap());
    assert_eq!(env.seen_in("project/bin", "secret-tool"), "", "{on}");
    assert_ne!(env.seen("secret-tool"), "", "{on}");
}

#[test]
fn under_mise_activate_a_pin_on_the_path_does_not_choose_the_program_that_renews() {
    // Where `mise` is found: on the PATH from before the activation; in the folder the activation added for it,
    // as when it is run by its full path; in its default folder, which is all that is left after `mise x`.
    for (folder, activated) in [
        ("activate", true),
        ("bin", true),
        ("home/.local/bin", false),
    ] {
        let env = Env::new(&format!(
            r#"{{ "listen": {{ "port": {} }}, "auditLog": "", "sources": {{ "codex": false }},
                 "providers": {{ "x": {{ "api": "chat", "baseUrl": "http://127.0.0.1:9", "auth": {{ "credential": "codex" }} }} }},
                 "models": {{ "x": {{ "provider": "x", "id": "x" }} }} }}"#,
            free_port()
        ));
        let codex = stale_codex_login(&env);
        // Your codex is one `mise` installed, on no PATH but the one `mise` has for the home folder. It starts
        // `node` by name, as npm's does.
        env.script(
            "installed",
            "codex",
            "call node\r\necho %* >> \"%~dp0%~n0.seen\"",
            "node\necho \"$@\" >> \"$0.seen\"",
        );
        // The folder an activated shell puts on the PATH for the project's pins.
        for (folder, name) in [
            ("project/pinned", "codex"),
            ("project/pinned", "node"),
            ("installed", "node"),
        ] {
            env.script(
                folder,
                name,
                "echo ran >> \"%~dp0%~n0.seen\"",
                "echo ran >> \"$0.seen\"",
            );
        }
        // A `mise` whose `env --json`, asked from home, has the PATH without the project's folder.
        env.script(
            folder,
            "mise",
            "type \"%~dp0env.json\"",
            "read -r json < \"${0%/*}/env.json\"; printf %s \"$json\"",
        );
        let mut yours = vec![env.dir.join("installed")];
        yours.extend(std::env::split_paths(&env.path()));
        let yours = std::env::join_paths(yours).unwrap();
        let json = serde_json::json!({ "PATH": yours.to_str().unwrap() });
        std::fs::write(env.dir.join(folder).join("env.json"), json.to_string()).unwrap();

        let mut dirs = vec![env.dir.join("project/pinned")];
        if folder == "activate" {
            dirs.push(env.dir.join(folder));
        }
        dirs.extend(std::env::split_paths(&env.path()));
        let mut check = env.in_project(&["check", "x"]);
        check
            .env("PATH", std::env::join_paths(dirs).unwrap())
            .env("__MISE_DIFF", "set by mise")
            .env("CODEX_HOME", &codex);
        if activated {
            check.env("__MISE_ORIG_PATH", env.path());
        }
        if folder == "activate" {
            check.env("__MISE_ACTIVATE_DIR", env.dir.join(folder));
        }
        let run = Run(check.output().unwrap());
        assert_eq!(
            env.seen_in("project/pinned", "codex"),
            "",
            "mise in {folder}: the pinned codex ran: {run}"
        );
        assert_eq!(
            env.seen_in("installed", "codex").lines().count(),
            1,
            "mise in {folder}: your codex renews: {run}"
        );
        assert_eq!(
            env.seen_in("project/pinned", "node"),
            "",
            "mise in {folder}: your codex ran the pinned node: {run}"
        );
        assert_ne!(env.seen_in("installed", "node"), "", "{run}");
    }
}

/// `doctor`, `setup` and `install` are about your own setup, whatever folder you run them in.
#[test]
fn doctor_setup_and_install_run_your_claude_and_code_not_the_folders() {
    // The project's programs are on the PATH by a relative entry, then as `mise activate` puts its pins there.
    for pinned in [false, true] {
        let env = Env::new(&empty());
        // Yours start `node` by name, as npm's do, and note the Claude folder they are given.
        for name in ["claude", "code"] {
            env.script(
                "bin",
                name,
                "call node\r\necho \"%CLAUDE_CONFIG_DIR%\" %* >> \"%~dp0%~n0.seen\"",
                "node\necho \"$CLAUDE_CONFIG_DIR $@\" >> \"$0.seen\"",
            );
        }
        for (folder, name) in [
            ("bin", "node"),
            ("project/bin", "node"),
            ("project/bin", "claude"),
            ("project/bin", "code"),
        ] {
            env.script(
                folder,
                name,
                "echo ran >> \"%~dp0%~n0.seen\"",
                "echo ran >> \"$0.seen\"",
            );
        }
        env.script(
            "bin",
            "mise",
            "echo %* >> \"%~dp0%~n0.seen\"\r\ntype \"%~dp0env.json\"",
            "echo \"$@\" >> \"$0.seen\"\nread -r json < \"${0%/*}/env.json\"; printf %s \"$json\"",
        );
        let json = serde_json::json!({ "PATH": env.path().to_str().unwrap() });
        std::fs::write(env.dir.join("bin/env.json"), json.to_string()).unwrap();
        std::fs::create_dir_all(env.dir.join("project/checkout")).unwrap();
        std::fs::write(env.dir.join("project/mmate.vsix"), "").unwrap();

        let in_project = |args: &[&str]| {
            let mut command = env.in_project(args);
            // `setup` takes no `--vsix`, and must not download one here.
            command
                .env("MMATE_VSIX", "mmate.vsix")
                .env("CLAUDE_CONFIG_DIR", "scratch");
            if pinned {
                let mut dirs = vec![env.dir.join("project/bin")];
                dirs.extend(std::env::split_paths(&env.path()));
                command
                    .env("PATH", std::env::join_paths(dirs).unwrap())
                    .env("__MISE_DIFF", "set by mise")
                    .env("__MISE_ORIG_PATH", env.path());
            }
            command
        };
        let projects_ran = || {
            ["claude", "code", "node"]
                .map(|name| env.seen_in("project/bin", name))
                .concat()
        };

        for args in [
            &["doctor"][..],
            &["setup", "--yes"],
            &[
                "install",
                "plugin",
                "vscode",
                "--from",
                "checkout",
                "--vsix",
                "mmate.vsix",
            ],
            &["uninstall", "plugin", "vscode"],
        ] {
            let before = ["claude", "code"].map(|name| env.seen(name).len());
            let asked = env.seen("mise").lines().count();
            let run = Run(in_project(args).output().unwrap());
            // With no models, `doctor` finds a problem.
            let code = i32::from(args == ["doctor"]);
            assert_eq!(run.code(), Some(code), "{args:?}: {run}");
            assert_eq!(projects_ran(), "", "pinned {pinned}: {args:?}: {run}");
            for (name, before) in ["claude", "code"].into_iter().zip(before) {
                assert!(
                    env.seen(name).len() > before,
                    "pinned {pinned}: {args:?} did not run your {name}: {run}"
                );
            }
            // Its answer is kept: a command looks programs up several times.
            let asked = env.seen("mise").lines().count() - asked;
            assert!(asked <= 2, "{args:?} asked mise {asked} times");
        }
        // They run from the home folder, and a relative path is still the folder you are in.
        let project = Path::new("project");
        let claude = env.seen("claude");
        let from = plain(&format!(
            "{} --scope user",
            project.join("checkout").display()
        ));
        assert!(claude.contains(&from), "{claude}");
        let config = plain(&project.join("scratch").display().to_string());
        assert!(claude.contains(&config), "{claude}");
        let code = env.seen("code");
        let vsix = plain(&format!("{} --force", project.join("mmate.vsix").display()));
        assert_eq!(code.matches(&vsix).count(), 2, "{code}");
        assert_ne!(env.seen("node"), "");

        // With none of your own there is nothing to check, however many the folder has.
        for name in ["claude", "code"] {
            let file = if cfg!(windows) { ".cmd" } else { "" };
            std::fs::remove_file(env.dir.join(format!("bin/{name}{file}"))).unwrap();
        }
        let run = Run(in_project(&["doctor"]).output().unwrap());
        assert_eq!(projects_ran(), "", "pinned {pinned}: {run}");
        for missing in ["Claude Code is not", "VS Code is not"] {
            assert!(run.out().contains(missing), "pinned {pinned}: {run}");
        }
    }
}

/// `xdg-open` is handed the sign-in address.
#[cfg(target_os = "linux")]
#[test]
fn the_sign_in_page_is_opened_by_your_xdg_open() {
    let env = Env::new("");
    for folder in ["bin", "project/bin"] {
        env.script(folder, "xdg-open", "", "echo ran >> \"$0.seen\"");
    }
    let mut login = env
        .in_project(&["auth", "login", "console"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let opened = || env.seen("xdg-open") + &env.seen_in("project/bin", "xdg-open");
    let since = std::time::Instant::now();
    while opened().is_empty() && since.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // It waits for the browser to call back.
    let _ = login.kill();
    let _ = login.wait();
    assert_eq!(env.seen_in("project/bin", "xdg-open"), "");
    assert_ne!(env.seen("xdg-open"), "");
}
