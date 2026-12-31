//! `mmate mcp`: a [Model Context Protocol](https://modelcontextprotocol.io/specification/2026-07-28) server on stdin and
//! stdout with one tool, `antigravity`, which hands a task to the installed Antigravity CLI (`agy`) in headless mode.
//! Antigravity's terms allow that and forbid using its account as a model behind another agent, so mmate never lists its
//! models (ADR 0052).

use crate::{launch, process};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// The longest run. The harnesses are told to wait as long (`harness::subagent`).
pub const TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// Where to get `agy`.
pub const INSTALL_AGY: &str = "https://antigravity.google/docs/install?tab=cli";

/// The tool's name.
const TOOL: &str = "antigravity";

/// The revision whose requests each name it and need no handshake.
const STATELESS: &str = "2026-07-28";

/// The revisions that open with `initialize`, newest first.
const HANDSHAKE: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Put before a read-only task, so that `agy` answers instead of running into a refusal.
const READ_ONLY_PROMPT: &str = "You are running read-only: do not create or edit files and do not run commands. Put your whole answer in your reply.\n\n";

/// The read-only rules. `ask`, not `deny`: `--settings` replaces each list it gives, and the user's `deny` rules must
/// stay. Headless mode cannot ask, so what would be asked is refused.
const READ_ONLY_SETTINGS: &str = r#"{"toolPermission":"request-review","enableTerminalSandbox":false,"permissions":{"ask":["write_file(*)","command(*)","mcp(*)","execute_url(*)","download_url(*)"]}}"#;

/// One run of `agy`: its process while it lives, and whether the harness gave up on it.
#[derive(Default)]
struct Run {
    cancelled: bool,
    child: Option<Child>,
    group: Option<process::Group>,
}

impl Run {
    fn stop(&mut self) {
        self.cancelled = true;
        if let Some(child) = &mut self.child {
            process::end(child, self.group.as_ref());
        }
    }
}

/// The runs by the id of their request, for cancellation.
type Running = Arc<Mutex<HashMap<String, Arc<Mutex<Run>>>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Serves until stdin closes. `enabled` reads mmate's config each time, so turning the tool on or off needs no restart.
pub fn serve(enabled: impl Fn() -> Result<bool, String>) {
    // `agy` must not hold the harness's pipe open.
    process::keep_std_handles_private();
    let running = Running::default();
    for line in std::io::stdin().lock().split(b'\n') {
        let Ok(line) = line else { break };
        if line.trim_ascii().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            send(&failure(&Value::Null, -32700, "Parse error"));
            continue;
        };
        // A response has no method: this server sends no requests.
        let Some(method) = message["method"].as_str() else {
            continue;
        };
        let params = &message["params"];
        let Some(id) = message.get("id") else {
            if method == "notifications/cancelled"
                && let Some(run) = lock(&running).get(&params["requestId"].to_string())
            {
                lock(run).stop();
            }
            continue;
        };
        if let Some(asked) = params["_meta"]["io.modelcontextprotocol/protocolVersion"].as_str()
            && asked != STATELESS
        {
            let mut error = failure(id, -32022, "Unsupported protocol version");
            error["error"]["data"] = json!({"supported": [STATELESS], "requested": asked});
            send(&error);
            continue;
        }
        match method {
            "tools/call" if params["name"] == TOOL => call(id, params, &enabled, &running),
            "tools/call" => send(&failure(id, -32602, "Unknown tool")),
            _ => send(&match answer(method, params, &enabled) {
                Some(result) => reply(id, result),
                None => failure(id, -32601, "Method not found"),
            }),
        }
    }
    // The harness closed the pipe: nobody reads an answer anymore.
    for run in lock(&running).values() {
        lock(run).stop();
    }
}

/// The result of every request but a tool call; `None` for a method this server does not have.
fn answer(
    method: &str,
    params: &Value,
    enabled: &impl Fn() -> Result<bool, String>,
) -> Option<Value> {
    let server = json!({"name": "mmate", "version": env!("CARGO_PKG_VERSION")});
    Some(match method {
        "initialize" => {
            let version = HANDSHAKE
                .iter()
                .find(|v| params["protocolVersion"] == **v)
                .unwrap_or(&HANDSHAKE[0]);
            json!({"protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": server})
        }
        "ping" => json!({}),
        "server/discover" => json!({
            "supportedVersions": [STATELESS],
            "capabilities": {"tools": {}},
            "_meta": {"io.modelcontextprotocol/serverInfo": server},
            "ttlMs": 0,
            "cacheScope": "private",
        }),
        "tools/list" => {
            let tools = match enabled() {
                Ok(true) => vec![tool()],
                Ok(false) => vec![],
                Err(why) => {
                    eprintln!("mmate: {why}");
                    vec![]
                }
            };
            json!({"tools": tools, "ttlMs": 0, "cacheScope": "private"})
        }
        _ => return None,
    })
}

fn tool() -> Value {
    json!({
        "name": TOOL,
        "title": "Antigravity",
        "description": "Hands a task to Antigravity CLI (agy), Google's coding agent on this computer, and returns its answer. agy works in the current project folder and sees nothing of this conversation, so the prompt must hold all it needs. Use it when the user asks for Antigravity or agy, or for a second agent's opinion.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": {
                    "type": "string",
                    "description": "The task, with all the context it needs.",
                },
                "mode": {
                    "type": "string",
                    "enum": ["read-only", "accept-edits"],
                    "description": "read-only (the default): agy reads, but edits no file and runs no command. accept-edits: agy edits files, and runs what the user's agy settings allow. Use it only when the user wants changes.",
                },
                "model": {
                    "type": "string",
                    "description": "A model id from `agy models`. Leave it out for agy's own choice.",
                },
                "conversation_id": {
                    "type": "string",
                    "description": "Continues an earlier agy conversation, named by an earlier result.",
                },
            },
            "required": ["prompt"],
        },
        "annotations": {"readOnlyHint": false, "destructiveHint": true, "openWorldHint": true},
    })
}

/// Starts the run a `tools/call` asks for, on a thread of its own, so that a cancellation is still read.
fn call(
    id: &Value,
    params: &Value,
    enabled: &impl Fn() -> Result<bool, String>,
    running: &Running,
) {
    let task = match enabled() {
        Ok(true) => Task::new(&params["arguments"]),
        Ok(false) => Err(
            "Antigravity is turned off: set \"antigravitySubagent\": true in mmate's config".into(),
        ),
        Err(why) => Err(why),
    };
    let task = match task {
        Ok(task) => task,
        Err(why) => return send(&reply(id, tool_result(&why, true))),
    };
    let run = Arc::new(Mutex::new(Run::default()));
    lock(running).insert(id.to_string(), run.clone());
    let (id, running) = (id.clone(), running.clone());
    let progress = params["_meta"]["progressToken"].clone();
    std::thread::spawn(move || {
        let outcome = task.run(&run, &progress);
        lock(&running).remove(&id.to_string());
        if !lock(&run).cancelled {
            send(&reply(
                &id,
                match &outcome {
                    Ok(text) => tool_result(text, false),
                    Err(why) => tool_result(why, true),
                },
            ));
        }
    });
}

/// The arguments of one call.
struct Task {
    prompt: String,
    accept_edits: bool,
    model: Option<String>,
    conversation: Option<String>,
}

impl Task {
    fn new(arguments: &Value) -> Result<Task, String> {
        let text = |key: &str| {
            let value = arguments[key].as_str().filter(|v| !v.trim().is_empty());
            value.map(str::to_string)
        };
        Ok(Task {
            prompt: text("prompt").ok_or("`prompt` is required")?,
            accept_edits: match text("mode").as_deref() {
                None | Some("read-only") => false,
                Some("accept-edits") => true,
                Some(other) => {
                    return Err(format!(
                        "`mode` is read-only or accept-edits, not \"{other}\""
                    ));
                }
            },
            model: text("model"),
            conversation: text("conversation_id"),
        })
    }

    fn command(&self, agy: &Path) -> Command {
        let mut command = Command::new(agy);
        command.args([
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            // The prompt is a task, also when it starts with `/`.
            "--disable-slash-commands",
            // The language server inside this run, so that a cancellation leaves nothing behind.
            "--no-server",
            // Also for read-only: `plan` restricts no permission, and leaves its plan in a file of agy's own.
            "--mode",
            "accept-edits",
        ]);
        command.arg(format!("--print-timeout={}s", TIMEOUT.as_secs()));
        // `=` keeps a value that starts with `-` from being read as a flag.
        if !self.accept_edits {
            command.arg(format!("--settings={READ_ONLY_SETTINGS}"));
        }
        if let Some(model) = &self.model {
            command.arg(format!("--model={model}"));
        }
        if let Some(id) = &self.conversation {
            command.arg(format!("--conversation={id}"));
        }
        command
    }

    /// Runs `agy` in this server's folder, the harness's project, and returns what to tell the model.
    fn run(&self, run: &Mutex<Run>, progress: &Value) -> Result<String, String> {
        let agy = launch::find_own("agy")
            .ok_or_else(|| format!("agy, the Antigravity CLI, is not installed: {INSTALL_AGY}"))?;
        let mut command = process::hidden(self.command(&agy));
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        process::die_with_me(&mut command);
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot run {}: {e}", agy.display()))?;
        if let Err(e) = process::bind(&child) {
            eprintln!("mmate: agy may outlive this server: {e}");
        }
        let group = process::group(&child)
            .inspect_err(|e| eprintln!("mmate: a cancelled run ends one process at a time: {e}"))
            .ok();
        let (Some(mut stdin), Some(stdout), Some(mut stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err("cannot talk to agy".into());
        };
        {
            let mut run = lock(run);
            (run.child, run.group) = (Some(child), group);
            if run.cancelled {
                run.stop();
            }
        }
        // The prompt goes on stdin, where no command line limit cuts it. A thread writes it: `agy` may write before it
        // has read all of a long one.
        let prompt = if self.accept_edits {
            self.prompt.clone()
        } else {
            format!("{READ_ONLY_PROMPT}{}", self.prompt)
        };
        let line = format!(
            "{}\n",
            json!({"event": "user", "message": {"content": prompt}})
        );
        std::thread::spawn(move || stdin.write_all(line.as_bytes()));
        let (sent, errors) = mpsc::channel();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text);
            let _ = sent.send(text);
        });
        let (mut result, mut step, mut steps) = (None, None, 0u64);
        // shortcut: a process `agy` leaves behind holding this pipe keeps a run that printed no result open until the
        // harness cancels it; wait on the child and the pipe together if one ever does.
        for line in BufReader::new(stdout).split(b'\n') {
            let Ok(line) = line else { break };
            let Ok(mut event) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if event["event"] == "result" {
                result = Some(event["result"].take());
                break;
            }
            let update = &event["step_update"];
            let index = update["step_index"].as_u64();
            if !progress.is_null() && index.is_some() && index != step {
                step = index;
                steps += 1;
                let what = update["tool_name"]
                    .as_str()
                    .or_else(|| update["step_type"].as_str())
                    .unwrap_or("working");
                send(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {"progressToken": progress, "progress": steps, "message": format!("agy: {what}")},
                }));
            }
        }
        let exit = finish(run);
        match result {
            Some(result) => report(&result, self.accept_edits),
            None => {
                let errors = errors
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap_or_default();
                let errors = String::from_utf8_lossy(&errors);
                let lines: Vec<&str> = errors.trim().lines().collect();
                let exit = exit.map(|s| format!(" ({s})")).unwrap_or_default();
                Err(format!(
                    "agy ended without an answer{exit}\n{}",
                    lines[lines.len().saturating_sub(20)..].join("\n")
                ))
            }
        }
    }
}

/// Waits a moment for `agy` to end by itself (it saves the conversation after its last line), then ends it.
fn finish(run: &Mutex<Run>) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        {
            let mut run = lock(run);
            let Run { child, group, .. } = &mut *run;
            let child = child.as_mut()?;
            let status = child.try_wait();
            if !matches!(status, Ok(None)) || Instant::now() >= deadline {
                if !matches!(status, Ok(Some(_))) {
                    process::end(child, group.as_ref());
                }
                run.child = None;
                return status.ok().flatten();
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `agy`'s last line as the text of the tool result: an `Err` is a call that failed.
fn report(result: &Value, accept_edits: bool) -> Result<String, String> {
    let text = |key: &str| result[key].as_str().unwrap_or_default().trim();
    let mut footer = String::new();
    let conversation = text("conversation_id");
    if !conversation.is_empty() {
        footer = format!("\n\nagy conversation_id: {conversation}");
        let tokens = |key: &str| result["usage"][key].as_u64();
        if let (Some(read), Some(written)) = (tokens("input_tokens"), tokens("output_tokens")) {
            footer += &format!(
                "\nTokens used by the conversation so far: {read} input, {written} output"
            );
        }
    }
    let denied: Vec<&str> = result["denied_actions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["display_name"].as_str().or_else(|| d["action"].as_str()))
        .collect();
    let denied = denied.join(", ");
    let response = text("response");
    if text("status") != "SUCCESS" {
        return Err(format!(
            "agy failed ({}): {}\n{response}{footer}",
            text("status"),
            text("error")
        ));
    }
    if response.is_empty() {
        let why = if denied.is_empty() {
            ".".to_string()
        } else if accept_edits {
            format!(
                ": it needed a permission that headless mode cannot ask for ({denied}). Allow it in agy's settings, or narrow the task."
            )
        } else {
            format!(
                ": it needed a permission that a read-only run refuses ({denied}). Ask for an answer instead, or, if the user wants changes, call again with mode accept-edits."
            )
        };
        return Err(format!("agy gave no answer{why}{footer}"));
    }
    let denied = if denied.is_empty() {
        denied
    } else {
        format!("\n\nagy was refused: {denied}")
    };
    Ok(format!("{response}{denied}{footer}"))
}

fn tool_result(text: &str, is_error: bool) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": is_error})
}

fn reply(id: &Value, mut result: Value) -> Value {
    result["resultType"] = "complete".into();
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// One message per line. A harness that is gone is noticed on stdin.
fn send(message: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}
