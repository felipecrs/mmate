//! `mmate mcp` against a stand-in `agy`: what the harness is told, what `agy` is run with, and that nothing it started
//! outlives a cancelled call.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

/// A server in a folder of its own, with a stand-in `agy`: a `.cmd` of the first body on Windows, a shell script of
/// the second elsewhere. Both write beside themselves.
struct Server {
    dir: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Server {
    fn start(name: &str, on: bool, cmd: &str, sh: &str) -> Server {
        let dir = std::env::temp_dir().join(format!("mmate-mcp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["bin", "home", "project"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("bin").join("version"), "1.6.7\n").unwrap();
        let config = dir.join("config.jsonc");
        std::fs::write(
            &config,
            format!(
                r#"{{ "antigravitySubagent": {on}, "sources": {{ "codex": false, "opencode": false }} }}"#
            ),
        )
        .unwrap();
        #[cfg(windows)]
        let agy = {
            let _ = sh;
            let agy = dir.join("bin").join("agy.cmd");
            let cmd = cmd.replace('\n', "\r\n");
            let version = "if \"%~1\"==\"--version\" (type \"%~dp0version\" & exit /b 0)";
            std::fs::write(&agy, format!("@echo off\r\n{version}\r\n{cmd}\r\n")).unwrap();
            agy
        };
        #[cfg(not(windows))]
        let agy = {
            use std::os::unix::fs::PermissionsExt;
            let _ = cmd;
            let agy = dir.join("bin").join("agy");
            let version = "[ \"$1\" = --version ] && exec cat \"$dir/version\"";
            let script = format!("#!/bin/sh\ndir=$(dirname \"$0\")\n{version}\n{sh}\n");
            std::fs::write(&agy, script).unwrap();
            std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o755)).unwrap();
            agy
        };
        let mut child = Command::new(env!("CARGO_BIN_EXE_mmate"))
            .arg("mcp")
            .current_dir(dir.join("project"))
            .env("MMATE_CONFIG", &config)
            .env("MMATE_STATE", dir.join("state"))
            .env("MMATE_REAL_AGY", &agy)
            .env("HOME", dir.join("home"))
            .env("USERPROFILE", dir.join("home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sent, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sent.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Server {
            dir,
            child,
            stdin,
            lines,
        }
    }

    fn send(&mut self, message: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    }

    fn receive(&self) -> Value {
        let line = self.lines.recv_timeout(Duration::from_secs(60));
        serde_json::from_str(&line.expect("no answer from the server")).unwrap()
    }

    fn ask(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let message = self.receive();
            if message["id"] == id {
                return message;
            }
        }
    }

    /// The text of a call of a tool, and whether it failed.
    fn call(&mut self, id: u64, tool: &str, arguments: Value) -> (String, bool) {
        let answer = self.ask(
            id,
            "tools/call",
            json!({"name": tool, "arguments": arguments}),
        );
        let result = &answer["result"];
        (
            result["content"][0]["text"].as_str().unwrap().to_string(),
            result["isError"].as_bool().unwrap(),
        )
    }

    /// What the stand-in wrote beside itself.
    fn wrote(&self, file: &str) -> String {
        std::fs::read_to_string(self.dir.join("bin").join(file)).unwrap_or_default()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stdin = None;
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const ANSWER: &str = r#"{"event":"result","result":{"conversation_id":"c-1","status":"SUCCESS","response":"done and dusted","usage":{"input_tokens":5,"output_tokens":2}}}"#;

fn answering() -> (String, String) {
    let step = r#"{"event":"step_update","step_update":{"step_index":0,"step_type":"tool","tool_name":"read_file"}}"#;
    (
        format!(
            "echo %*> \"%~dp0args.txt\"\nfindstr \"^\" > \"%~dp0stdin.txt\"\necho x> here.txt\necho {step}\necho {ANSWER}"
        ),
        format!(
            "echo \"$@\" > \"$dir/args.txt\"\ncat > \"$dir/stdin.txt\"\necho x > here.txt\necho '{step}'\necho '{ANSWER}'"
        ),
    )
}

#[test]
fn the_tool_is_there_only_when_the_config_turns_it_on() {
    let (cmd, sh) = answering();
    let mut off = Server::start("off", false, &cmd, &sh);
    assert_eq!(
        off.ask(1, "tools/list", json!({}))["result"]["tools"],
        json!([])
    );
    let (text, failed) = off.call(2, "antigravity", json!({"prompt": "hello"}));
    assert!(failed && text.contains("antigravitySubagent"), "{text}");
    assert_eq!(off.wrote("args.txt"), "", "agy ran while turned off");

    let mut on = Server::start("on", true, &cmd, &sh);
    let hello = on.ask(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18", "{hello}");
    let listed = on.ask(2, "tools/list", json!({}));
    let tools = &listed["result"]["tools"];
    assert_eq!(tools[0]["name"], "antigravity", "{listed}");
    assert_eq!(tools[1]["name"], "antigravity_edit", "{listed}");

    // It has batches, which the server does not read.
    let old = on.ask(3, "initialize", json!({"protocolVersion": "2025-03-26"}));
    assert_eq!(old["result"]["protocolVersion"], "2025-11-25", "{old}");
    let version = "io.modelcontextprotocol/protocolVersion";
    let bare = on.ask(4, "tools/list", json!({"_meta": {version: "2026-07-28"}}));
    assert_eq!(bare["error"]["code"], -32602, "{bare}");
    let whole =
        json!({"_meta": {version: "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {}}});
    let listed = on.ask(5, "tools/list", whole);
    assert_eq!(listed["result"]["resultType"], "complete", "{listed}");
}

#[test]
fn a_task_reaches_agy_and_its_answer_comes_back() {
    let (cmd, sh) = answering();
    let mut server = Server::start("task", true, &cmd, &sh);
    server.send(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "antigravity", "arguments": {"prompt": "count the files"}, "_meta": {"progressToken": "p"}}}));
    let progress = server.receive();
    assert_eq!(progress["params"]["progressToken"], "p", "{progress}");
    assert_eq!(
        progress["params"]["message"], "agy: read_file",
        "{progress}"
    );
    let answer = server.receive();
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    assert!(
        text.starts_with("done and dusted\n\nagy conversation_id: c-1\n"),
        "{text}"
    );

    let args = server.wrote("args.txt");
    for flag in [
        "--disable-slash-commands",
        "--no-server",
        "--print-timeout=3300s",
        "--settings=",
        "request-review",
        "write_file(*)",
        "command(*)",
        "mcp(*)",
        "execute_url(*)",
        "download_url(*)",
        "read_url(*)",
    ] {
        assert!(args.contains(flag), "{flag} is missing from {args}");
    }
    // The user's sandbox stays as it is.
    assert!(!args.contains("enableTerminalSandbox"), "{args}");
    assert!(!args.contains("--dangerously-skip-permissions"), "{args}");
    let prompt = server.wrote("stdin.txt");
    assert!(
        prompt.contains("read-only") && prompt.contains("count the files"),
        "{prompt}"
    );
    assert!(
        server.dir.join("project").join("here.txt").exists(),
        "agy did not run in the server's folder"
    );

    let (_, failed) = server.call(
        2,
        "antigravity_edit",
        json!({"prompt": "fix it", "model": "m-1", "conversation_id": "c-1"}),
    );
    assert!(!failed);
    let args = server.wrote("args.txt");
    assert!(
        args.contains("--model=m-1") && args.contains("--conversation=c-1"),
        "{args}"
    );
    assert!(!args.contains("--settings"), "{args}");
    assert!(!server.wrote("stdin.txt").contains("read-only"));

    // A conversation this server did not start: `agy` would bring its folder back.
    let (text, failed) = server.call(
        3,
        "antigravity",
        json!({"prompt": "go on", "conversation_id": "c-9"}),
    );
    assert!(failed && text.contains("conversation_id"), "{text}");
    assert_eq!(server.wrote("args.txt"), args, "agy ran");

    std::fs::write(server.dir.join("bin").join("version"), "1.6.1\n").unwrap();
    let (text, failed) = server.call(4, "antigravity", json!({"prompt": "hello"}));
    assert!(failed && text.contains("1.6.2 or later"), "{text}");
    assert_eq!(server.wrote("args.txt"), args, "an old agy ran");
}

#[test]
fn a_project_that_would_run_code_in_agy_is_refused() {
    let (cmd, sh) = answering();
    let mut server = Server::start("hooks", true, &cmd, &sh);
    let agents = server.dir.join("project").join(".agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("hooks.json"), "{}").unwrap();
    for (id, tool) in [(1, "antigravity"), (2, "antigravity_edit")] {
        let (text, failed) = server.call(id, tool, json!({"prompt": "hello"}));
        assert!(failed && text.contains("hooks.json"), "{tool}: {text}");
    }
    assert_eq!(server.wrote("args.txt"), "", "agy ran");
}

#[test]
fn a_run_that_fails_says_why() {
    let results = [
        (
            "error",
            r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","response":"","error":"model not recognized"}}"#,
            "model not recognized",
        ),
        (
            "denied",
            r#"{"event":"result","result":{"conversation_id":"c-2","status":"SUCCESS","response":"","denied_actions":[{"action":"command"}]}}"#,
            "call antigravity_edit",
        ),
    ];
    for (name, result, expected) in results {
        let mut server = Server::start(
            name,
            true,
            &format!("findstr \"^\" > nul\necho {result}\nexit /b 1"),
            &format!("cat > /dev/null\necho '{result}'\nexit 1"),
        );
        let (text, failed) = server.call(1, "antigravity", json!({"prompt": "hello"}));
        assert!(failed && text.contains(expected), "{name}: {text}");
    }
    let mut server = Server::start(
        "crash",
        true,
        "findstr \"^\" > nul\necho the disk is full 1>&2\nexit /b 3",
        "cat > /dev/null\necho the disk is full >&2\nexit 3",
    );
    let (text, failed) = server.call(1, "antigravity", json!({"prompt": "hello"}));
    assert!(failed && text.contains("the disk is full"), "{text}");
}

/// A server with a run that stays: `agy` starts a process that would leave a mark in 5 s, says it has begun, and
/// waits. On Windows the shell that started that process is gone by then, so only the run's job still holds it.
/// Elsewhere the process gets a group of its own, as `agy` gives its commands.
fn staying(name: &str) -> Server {
    let step = r#"{"event":"step_update","step_update":{"step_index":0,"step_type":"tool"}}"#;
    let cmd = format!(
        "findstr \"^\" > nul\n> \"%~dp0later.cmd\" echo @ping -n 6 127.0.0.1 ^>nul\n>> \"%~dp0later.cmd\" echo @echo x^> \"%~dp0mark\"\ncmd /c start \"\" /b cmd /c \"%~dp0later.cmd\"\necho {step}\nping -n 60 127.0.0.1 > nul"
    );
    let sh = format!(
        "cat > /dev/null\nperl -e 'setpgrp; exec @ARGV' sh -c ': > \"$0.ready\"; sleep 5; echo x > \"$0\"' \"$dir/mark\" &\nuntil [ -e \"$dir/mark.ready\" ]; do sleep 0.1; done\necho '{step}'\nsleep 60"
    );
    let mut server = Server::start(name, true, &cmd, &sh);
    server.send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
        "name": "antigravity", "arguments": {"prompt": "wait"}, "_meta": {"progressToken": 1}}}),
    );
    assert_eq!(server.receive()["method"], "notifications/progress");
    server
}

/// Past the time the process of `staying` would have left its mark.
fn nothing_lived_on(server: &Server) {
    std::thread::sleep(Duration::from_secs(7));
    assert_eq!(server.wrote("mark"), "", "a process of agy's lived on");
}

#[test]
fn cancelling_ends_agy_and_what_it_started() {
    let mut server = staying("cancel");
    server.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}}),
    );
    // No answer for the cancelled call: the next message is the ping's.
    server.send(json!({"jsonrpc": "2.0", "id": 2, "method": "ping"}));
    assert_eq!(server.receive()["id"], 2);
    nothing_lived_on(&server);
    assert!(
        server.lines.try_recv().is_err(),
        "the cancelled call was answered"
    );
}

#[test]
fn closing_the_pipe_ends_the_run() {
    let mut server = staying("closed");
    server.stdin = None;
    assert!(server.child.wait().unwrap().success());
    nothing_lived_on(&server);
}

#[cfg(unix)]
#[test]
fn a_signal_ends_the_run() {
    let mut server = staying("signal");
    let kill = Command::new("kill")
        .args(["-TERM", &server.child.id().to_string()])
        .status();
    assert!(kill.unwrap().success());
    assert_eq!(server.child.wait().unwrap().code(), Some(128 + 15));
    nothing_lived_on(&server);
}
