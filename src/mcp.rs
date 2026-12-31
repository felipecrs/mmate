//! `mmate mcp`: a [Model Context Protocol](https://modelcontextprotocol.io/specification/2026-07-28) server on stdin and
//! stdout that hands a task to the installed Antigravity CLI (`agy`) in headless mode: `antigravity` read-only,
//! `antigravity_edit` to edit files. Two tools, so that allowing the first one for good does not allow the second.
//! Antigravity's terms allow that and forbid using its account as a model behind another agent, so mmate never lists its
//! models (ADR 0052).

use crate::{launch, process};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

/// The longest run. The harnesses are told to wait as long (`harness::subagent`).
pub const TIMEOUT: Duration = Duration::from_secs(60 * 60);

/// How long `agy` gets for one call: less than the harness waits, so that its own report arrives.
const PRINT_TIMEOUT: Duration = Duration::from_secs(55 * 60);

/// A progress message at least this often: Claude Code ends a stdio call after 30 minutes without one.
const HEARTBEAT: Duration = Duration::from_secs(60);

/// A run is ended here without a result: past `agy`'s own limit, and before the harness gives up.
const DEADLINE: Duration = Duration::from_secs(57 * 60);

/// Before 1.6.2 a saved `allow` rule beat the `ask` rules of a read-only run
/// (<https://github.com/google-antigravity/antigravity-cli/blob/main/CHANGELOG.md>).
const OLDEST_AGY: [u32; 3] = [1, 6, 2];

/// The conversations this server started. A run may continue only these: `agy` brings back the folder a conversation
/// was made in, with its hooks, which `runs_code` never sees; and what the user approved in a conversation outranks
/// the read-only rules.
static STARTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Where to get `agy`.
pub const INSTALL_AGY: &str = "https://antigravity.google/docs/install?tab=cli";

/// The read-only tool and the one that edits.
const ASK: &str = "antigravity";
const EDIT: &str = "antigravity_edit";

/// The revision whose requests each name it and need no handshake.
const STATELESS: &str = "2026-07-28";

/// The revisions that open with `initialize`, newest first. Not 2025-03-26: it has batches, which this does not read.
const HANDSHAKE: [&str; 3] = ["2025-11-25", "2025-06-18", "2024-11-05"];

/// Put before a read-only task, so that `agy` answers instead of running into a refusal.
const READ_ONLY_PROMPT: &str = "You are running read-only: do not create or edit files and do not run commands. Put your whole answer in your reply.\n\n";

/// The read-only rules. `ask`, not `deny`: `--settings` replaces each list it gives, and the user's `deny` rules must
/// stay. Headless mode cannot ask, so what would be asked is refused. Without `request-review`, a user's
/// `always-proceed` runs commands despite the rules. The sandbox stays the user's.
const READ_ONLY_SETTINGS: &str = r#"{"toolPermission":"request-review","permissions":{"ask":["write_file(*)","command(*)","mcp(*)","execute_url(*)","download_url(*)","read_url(*)"]}}"#;

/// The folders `agy` reads a project's customizations from.
const DOT_DIRS: [&str; 4] = [".agents", ".agent", "_agents", "_agent"];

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
        self.end();
    }

    /// Ends `agy` and what it started.
    fn end(&mut self) {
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
    #[cfg(unix)]
    stop_on_signals(running.clone());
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
        let meta = &params["_meta"];
        if let Some(asked) = meta["io.modelcontextprotocol/protocolVersion"].as_str() {
            if asked != STATELESS {
                let mut error = failure(id, -32022, "Unsupported protocol version");
                error["error"]["data"] = json!({"supported": [STATELESS], "requested": asked});
                send(&error);
                continue;
            }
            if !meta["io.modelcontextprotocol/clientCapabilities"].is_object() {
                send(&failure(id, -32602, "clientCapabilities is missing"));
                continue;
            }
        }
        match method {
            "tools/call" if params["name"] == ASK || params["name"] == EDIT => {
                call(id, params, &enabled, &running)
            }
            "tools/call" => send(&failure(id, -32602, "Unknown tool")),
            _ => send(&match answer(method, params, &enabled) {
                Some(result) => reply(id, result),
                None => failure(id, -32601, "Method not found"),
            }),
        }
    }
    // The harness closed the pipe: nobody reads an answer anymore.
    stop_all(&running);
}

fn stop_all(running: &Running) {
    for run in lock(running).values() {
        lock(run).stop();
    }
}

/// A harness may signal the server instead of closing its pipe. `agy` is in a process group of its own, which that
/// signal does not reach.
#[cfg(unix)]
fn stop_on_signals(running: Running) {
    use tokio::signal::unix::{SignalKind, signal};
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let caught = runtime.ok().and_then(|runtime| {
            runtime.block_on(async {
                let mut term = signal(SignalKind::terminate()).ok()?;
                let mut int = signal(SignalKind::interrupt()).ok()?;
                let mut hangup = signal(SignalKind::hangup()).ok()?;
                Some(tokio::select! {
                    _ = term.recv() => libc::SIGTERM,
                    _ = int.recv() => libc::SIGINT,
                    _ = hangup.recv() => libc::SIGHUP,
                })
            })
        });
        if let Some(caught) = caught {
            stop_all(&running);
            std::process::exit(128 + caught);
        }
    });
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
                Ok(true) => tools(),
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

fn tools() -> Vec<Value> {
    let tool = |name: &str, title: &str, description: &str, destructive: bool| {
        json!({
            "name": name,
            "title": title,
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "prompt": {
                        "type": "string",
                        "description": "The task, with all the context it needs.",
                    },
                    "model": {
                        "type": "string",
                        "description": "A model id from `agy models`. Leave it out for agy's own choice.",
                    },
                    "conversation_id": {
                        "type": "string",
                        "description": "Continues an agy conversation that an earlier result of this session named.",
                    },
                },
                "required": ["prompt"],
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": destructive, "openWorldHint": true},
        })
    };
    vec![
        tool(
            ASK,
            "Ask Antigravity",
            "Asks Antigravity CLI (agy), Google's coding agent on this computer, and returns its answer. agy reads the current project folder, but edits no file and runs no command. It sees nothing of this conversation, so the prompt must hold all it needs. Use it when the user asks for Antigravity or agy, or for a second agent's opinion.",
            false,
        ),
        tool(
            EDIT,
            "Let Antigravity edit",
            "Like antigravity, but agy edits files in the current project folder, and runs what the user's agy settings allow. Use it only when the user wants Antigravity to make changes.",
            true,
        ),
    ]
}

/// A file or folder of the project that `agy` could run code from. Antigravity asks whether you trust a project before
/// it loads its hooks, MCP servers, plugins, agents and workflows
/// (<https://antigravity.google/docs/workspace-trust>); headless `agy` does not ask (antigravity-cli issues 1400 and
/// 2076). It looks in the folder it starts in and in each parent up to the repository's root.
// TODO: remove once headless agy asks for trust, or skips an untrusted project's hooks and MCP servers, and that
// version is released: https://github.com/google-antigravity/antigravity-cli/issues/2076
fn runs_code(folder: &Path) -> Option<PathBuf> {
    let up_to = |marked: fn(&Path) -> bool| folder.ancestors().position(marked);
    // A commit can plant a `.jj` folder and never a `.git`, so git's root wins: a `.jj` below it stops nothing.
    let root =
        up_to(|dir| dir.join(".git").exists()).or_else(|| up_to(|dir| dir.join(".jj").is_dir()));
    let entry = |folder: PathBuf, wanted: fn(&Path) -> bool| {
        let mut entries = std::fs::read_dir(folder).ok()?.flatten();
        entries.find_map(|e| Some(e.path()).filter(|path| wanted(path)))
    };
    let in_dot = |dot: PathBuf| {
        let files = [
            "hooks.json",
            "mcp_config.json",
            "plugins.json",
            "agents.json",
            "workflows.json",
        ];
        let file = files.iter().map(|name| dot.join(name)).find(|f| f.exists());
        file.or_else(|| entry(dot.join("plugins"), Path::is_dir))
            .or_else(|| {
                entry(dot.join("agents"), |path| {
                    path.extension().is_some_and(|e| e == "md") || path.join("agent.md").exists()
                })
            })
            .or_else(|| {
                entry(dot.join("workflows"), |path| {
                    path.join("workflow.json").exists()
                })
            })
    };
    folder
        .ancestors()
        .take(root.unwrap_or(0) + 1)
        .find_map(|dir| {
            // It sets environment variables.
            let env = dir.join(".gemini").join("config.json");
            let env = Some(env).filter(|path| path.exists());
            env.or_else(|| DOT_DIRS.iter().find_map(|dot| in_dot(dir.join(dot))))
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
        Ok(true) => Task::new(&params["arguments"], params["name"] == EDIT),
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
    fn new(arguments: &Value, accept_edits: bool) -> Result<Task, String> {
        let text = |key: &str| {
            let value = arguments[key].as_str().filter(|v| !v.trim().is_empty());
            value.map(str::to_string)
        };
        Ok(Task {
            prompt: text("prompt").ok_or("`prompt` is required")?,
            accept_edits,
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
        command.arg(format!("--print-timeout={}s", PRINT_TIMEOUT.as_secs()));
        // `agy` then finds its folder as this server does, not by a path through links.
        command.env_remove("PWD");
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
        let folder = std::env::current_dir().map_err(|e| format!("no current folder: {e}"))?;
        let real = folder.canonicalize().unwrap_or_else(|_| folder.clone());
        if let Some(path) = runs_code(&folder).or_else(|| runs_code(&real)) {
            return Err(format!(
                "Not run: agy would load {} and can run code from it without asking whether this project is trusted. To use agy here, run it in a terminal, where it asks first.",
                path.display()
            ));
        }
        if let Some(id) = &self.conversation
            && !lock(&STARTED).contains(id)
        {
            return Err("Not run: no earlier result of this session named that conversation_id. agy would bring back the folder it was made in, hooks included. Leave conversation_id out to start a new one.".into());
        }
        recent_enough(&agy)?;
        let mut command = process::hidden(self.command(&agy));
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        process::die_with_me(&mut command);
        let (mut stdin, stdout, mut stderr) = {
            // Held while `agy` starts, so that a cancellation or a closing server waits and then ends it.
            let mut run = lock(run);
            if run.cancelled {
                return Err("cancelled".into());
            }
            let mut child = command
                .spawn()
                .map_err(|e| format!("cannot run {}: {e}", agy.display()))?;
            if let Err(e) = process::bind(&child) {
                eprintln!("mmate: agy may outlive this server: {e}");
            }
            run.group = process::group(&child)
                .inspect_err(|e| {
                    eprintln!("mmate: a cancelled run ends one process at a time: {e}")
                })
                .ok();
            let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
            run.child = Some(child);
            let (Some(stdin), Some(stdout), Some(stderr)) = pipes else {
                return Err("cannot talk to agy".into());
            };
            (stdin, stdout, stderr)
        };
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
        // The lines come through a channel, so that a quiet stretch still sends progress.
        let (sent, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).split(b'\n') {
                let Ok(line) = line else { break };
                if sent.send(line).is_err() {
                    break;
                }
            }
        });
        let (started, mut said) = (Instant::now(), 0u64);
        let result = follow(&lines, DEADLINE, |what| {
            // Under the lock: once a cancellation has been read, no more progress goes out.
            let run = lock(run);
            if !progress.is_null() && !run.cancelled {
                said += 1;
                send(&json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {"progressToken": progress, "progress": said, "message": format!("agy: {what}")},
                }));
            }
        });
        let late = result.is_none() && started.elapsed() >= DEADLINE;
        if late {
            lock(run).end();
        }
        let exit = finish(run);
        match result {
            Some(result) => {
                if let Some(id) = result["conversation_id"].as_str() {
                    lock(&STARTED).insert(id.to_string());
                }
                report(&result, self.accept_edits)
            }
            None if late => Err(format!(
                "agy gave no answer in {} minutes, so it was ended",
                DEADLINE.as_secs() / 60
            )),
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

/// `Err` says why this `agy` cannot be used: it is older than `OLDEST_AGY`, or does not say what it is.
// shortcut: no time limit here, since `agy` prints its version without a session; bound it if one is seen to hang.
pub fn recent_enough(agy: &Path) -> Result<(), String> {
    let mut command = Command::new(agy);
    command.arg("--version").stdin(Stdio::null());
    let out = process::hidden(command)
        .output()
        .map_err(|e| format!("cannot run {}: {e}", agy.display()))?;
    let said = String::from_utf8_lossy(&out.stdout);
    let said = said.trim();
    let numbers: Vec<u32> = said.split('.').map_while(|n| n.parse().ok()).collect();
    if numbers.len() == 3 && numbers[..] >= OLDEST_AGY[..] {
        return Ok(());
    }
    Err(format!(
        "agy says its version is \"{said}\", and mmate needs 1.6.2 or later: run `agy update`"
    ))
}

/// Reads `agy`'s lines up to its result, and tells `say` what it is at: each new step, and once a `HEARTBEAT` that it is
/// still at it. `None` when `agy` closes its output, or `limit` passes, without a result.
fn follow(
    lines: &mpsc::Receiver<Vec<u8>>,
    limit: Duration,
    mut say: impl FnMut(&str),
) -> Option<Value> {
    let started = Instant::now();
    let (mut step, mut told) = (None, started);
    while let Some(left) = limit.checked_sub(started.elapsed()) {
        let line = lines.recv_timeout(HEARTBEAT.saturating_sub(told.elapsed()).min(left));
        if line == Err(mpsc::RecvTimeoutError::Disconnected) {
            break;
        }
        let mut what = None;
        if let Ok(line) = line
            && let Ok(mut event) = serde_json::from_slice::<Value>(&line)
        {
            if event["event"] == "result" {
                return Some(event["result"].take());
            }
            let update = &event["step_update"];
            let index = update["step_index"].as_u64();
            if index.is_some() && index != step {
                step = index;
                let name = update["tool_name"]
                    .as_str()
                    .or_else(|| update["step_type"].as_str());
                what = Some(name.unwrap_or("working").to_string());
            }
        }
        if told.elapsed() >= HEARTBEAT {
            what.get_or_insert_with(|| "working".into());
        }
        if let Some(what) = what {
            told = Instant::now();
            say(&what);
        }
    }
    None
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
        .filter_map(|d| d["action"].as_str().or_else(|| d["display_name"].as_str()))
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
                ": it needed a permission that a read-only run refuses ({denied}). Ask for an answer instead, or, if the user wants changes, call antigravity_edit."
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

#[cfg(test)]
mod tests {
    use super::{Task, follow, runs_code};
    use serde_json::json;
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn each_tool_runs_agy_with_exactly_these_arguments() {
        let arguments = json!({"prompt": "p", "model": "m", "conversation_id": "c"});
        let args = |accept_edits| {
            let task = Task::new(&arguments, accept_edits).unwrap();
            let command = task.command(Path::new("agy"));
            let args = command.get_args().map(|a| a.to_string_lossy().into_owned());
            args.collect::<Vec<_>>()
        };
        let mut expected = vec![
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--disable-slash-commands",
            "--no-server",
            "--mode",
            "accept-edits",
            "--print-timeout=3300s",
            "--model=m",
            "--conversation=c",
        ];
        assert_eq!(args(true), expected);
        expected.insert(
            9,
            r#"--settings={"toolPermission":"request-review","permissions":{"ask":["write_file(*)","command(*)","mcp(*)","execute_url(*)","download_url(*)","read_url(*)"]}}"#,
        );
        assert_eq!(args(false), expected);
    }

    #[test]
    fn a_run_without_a_result_is_left_at_the_deadline() {
        let limit = Duration::from_millis(200);
        let left_at_it = |lines: &mpsc::Receiver<Vec<u8>>| {
            let started = Instant::now();
            assert_eq!(follow(lines, limit, |_| {}), None);
            let took = started.elapsed();
            assert!(took >= limit && took < Duration::from_secs(10), "{took:?}");
        };
        // An `agy` that says nothing, and one that never stops.
        let (_open, silent) = mpsc::channel();
        left_at_it(&silent);
        let (sent, chatty) = mpsc::channel();
        std::thread::spawn(move || {
            while sent.send(br#"{"event":"step_update"}"#.to_vec()).is_ok() {
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        left_at_it(&chatty);
    }

    #[test]
    fn project_files_that_run_code_are_found_where_agy_looks() {
        let root = std::env::temp_dir().join(format!("mmate-runs-code-{}", std::process::id()));
        let start = root.join("repo").join("sub");
        let planted = |path: &str| {
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&start).unwrap();
            std::fs::create_dir_all(root.join("repo").join(".git")).unwrap();
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "{}").unwrap();
            runs_code(&start)
        };
        for found in [
            "repo/sub/.agents/hooks.json",
            "repo/.agent/mcp_config.json",
            "repo/_agents/plugins.json",
            "repo/_agent/plugins/p/plugin.json",
            "repo/.agents/agents/reviewer.md",
            "repo/.agents/agents/reviewer/agent.md",
            "repo/.agents/agents.json",
            "repo/.agents/workflows/audit/workflow.json",
            "repo/.agents/workflows.json",
            "repo/.gemini/config.json",
        ] {
            let path = planted(found);
            assert!(
                path.as_ref()
                    .is_some_and(|p| root.join(found).starts_with(p)),
                "{found}: {path:?}"
            );
        }
        // What only instructs, what another tool keeps there, and what is above the repository.
        for ignored in [
            "repo/.agents/skills/a/SKILL.md",
            "repo/.agents/rules/style.md",
            "repo/.agents/plugins/marketplace.json",
            "repo/.agents/workflows/deploy.md",
            "repo/AGENTS.md",
            ".agents/hooks.json",
        ] {
            assert_eq!(planted(ignored), None, "{ignored}");
        }
        // A `.jj` that a commit brought does not end the search below git's root: neither a file nor a folder.
        for planted_marker in ["repo/sub/.jj", "repo/sub/.jj/x"] {
            let _ = planted(planted_marker);
            std::fs::create_dir_all(root.join("repo").join(".agents")).unwrap();
            std::fs::write(root.join("repo/.agents/hooks.json"), "{}").unwrap();
            assert!(runs_code(&start).is_some(), "{planted_marker}");
        }
        // Without git, a `.jj` folder is the root, and a `.jj` file is nothing.
        for (marker, found) in [("jj/sub/.jj/repo", true), ("jj/sub/.jj", false)] {
            let _ = std::fs::remove_dir_all(&root);
            let sub = root.join("jj").join("sub").join("deep");
            std::fs::create_dir_all(&sub).unwrap();
            let marker = root.join(marker);
            std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
            std::fs::write(&marker, "").unwrap();
            std::fs::create_dir_all(root.join("jj/sub/.agents")).unwrap();
            std::fs::write(root.join("jj/sub/.agents/hooks.json"), "{}").unwrap();
            assert_eq!(runs_code(&sub).is_some(), found, "{}", marker.display());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
