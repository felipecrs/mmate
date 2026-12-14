//! Whole tasks through the real Claude Code, on a model of your choice, with the router in between.
//!
//! `bench/toolcalls` asks for the next reply of one situation. This runs Claude Code itself on small
//! projects whose tests fail until the model fixes them, and counts what it takes: whether the tests pass
//! at the end, how many turns, how long, how many tokens. Run it with `mise run bench-tasks`; it needs
//! `claude` and `node` on the `PATH`, and spends the requests of the model you name in `BENCH_MODEL`.
//!
//! The router is started inside this test on a private port with the audit log off, so your own router, state
//! and sessions are not touched. Claude Code may only read and edit files and run `node --test` and
//! `npm test`, in a folder made for the run at the root of the drive (no instructions file above it).

use mmate::config::Config;
use mmate::router;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const DIR: &str = "bench/tasks";

/// What Claude Code may do on its own, and nothing else: it runs with `dontAsk`, which refuses the rest.
const ALLOWED: &str = "Read,Edit,Write,Glob,Grep,\
    Bash(node --test:*),Bash(npm test:*),Bash(ls:*),Bash(cat:*),\
    PowerShell(node --test:*),PowerShell(npm test:*),PowerShell(Get-ChildItem:*),PowerShell(Get-Content:*)";

#[derive(Deserialize)]
struct Task {
    id: String,
    prompt: String,
    /// What the model finds: a project whose tests fail.
    files: BTreeMap<String, String>,
    /// What makes them pass. Never shown to the model: it proves the task can be done.
    solution: BTreeMap<String, String>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
struct Run {
    task: String,
    repeat: u32,
    /// The tests pass and the test files are as they were.
    ok: bool,
    detail: String,
    turns: u64,
    millis: u64,
    api_millis: u64,
    input_tokens: u64,
    output_tokens: u64,
    cached_tokens: u64,
    subtype: String,
    /// What the router's audit line says of each request of the run: host, first token, cache.
    #[serde(default)]
    requests: Vec<Value>,
    /// `BENCH_PROVIDER`, the setting this run was made with (empty: none).
    #[serde(default)]
    setting: String,
}

fn load_tasks() -> Vec<Task> {
    let text =
        std::fs::read_to_string(format!("{DIR}/tasks.json")).expect("bench/tasks/tasks.json");
    serde_json::from_str(&text).expect("tasks.json")
}

fn write_files(dir: &Path, files: &BTreeMap<String, String>) {
    for (path, text) in files {
        let at = dir.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }
}

fn have(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `node --test` in `dir`: whether it passed, and the tail of what it said.
fn node_test(dir: &Path) -> (bool, String) {
    let out = Command::new("node")
        .arg("--test")
        .current_dir(dir)
        .output()
        .expect("node");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let tail: Vec<&str> = text.lines().rev().take(8).collect();
    (
        out.status.success(),
        tail.into_iter().rev().collect::<Vec<_>>().join("\n"),
    )
}

/// The test files the model was given and must not change.
fn changed_tests(dir: &Path, task: &Task) -> Option<String> {
    task.files
        .iter()
        .filter(|(path, _)| path.starts_with("test/"))
        .find(|(path, text)| {
            std::fs::read_to_string(dir.join(path)).ok().as_deref() != Some(text.as_str())
        })
        .map(|(path, _)| path.clone())
}

/// A folder for one run at the root of the drive, so no instructions file of a parent folder reaches Claude
/// Code; the temp folder where the root cannot be written (Linux and macOS).
fn run_dir(name: &str) -> PathBuf {
    let temp = std::env::temp_dir();
    let leaf = format!("mmate-task-{}-{name}", std::process::id());
    let at_root = temp.ancestors().last().map(|root| root.join(&leaf));
    match at_root {
        Some(dir) if std::fs::create_dir_all(&dir).is_ok() => dir,
        _ => temp.join(leaf),
    }
}

/// The reply of `claude -p --output-format json`: its last line that is a JSON object.
fn parse_result(stdout: &str) -> Option<Value> {
    stdout
        .lines()
        .rev()
        .find(|l| l.trim_start().starts_with('{'))
        .and_then(|l| serde_json::from_str(l).ok())
}

fn run_from(result: &Value, task: &str, repeat: u32, millis: u64) -> Run {
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    Run {
        task: task.into(),
        repeat,
        millis,
        turns: n(&result["num_turns"]),
        api_millis: n(&result["duration_api_ms"]),
        input_tokens: n(&result["usage"]["input_tokens"]),
        output_tokens: n(&result["usage"]["output_tokens"]),
        cached_tokens: n(&result["usage"]["cache_read_input_tokens"]),
        subtype: result["subtype"].as_str().unwrap_or("").into(),
        ..Default::default()
    }
}

fn kill(pid: u32) {
    let pid = pid.to_string();
    let _ = if cfg!(windows) {
        Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .output()
    } else {
        Command::new("kill").args(["-9", &pid]).output()
    };
}

/// Claude Code on `prompt` in `dir`, answered by the router at `addr` as `handle`; its stdout.
fn claude(
    addr: SocketAddr,
    handle: &str,
    dir: &Path,
    prompt: &str,
    limit: Duration,
) -> Result<String, String> {
    let mut cmd = Command::new("claude");
    cmd.args([
        "-p",
        "--model",
        handle,
        "--output-format",
        "json",
        "--permission-mode",
        "dontAsk",
        "--allowedTools",
        ALLOWED,
        "--strict-mcp-config",
        "--setting-sources",
        "project",
        "--no-session-persistence",
    ])
    .current_dir(dir)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    // Nothing of the user's own Claude setup reaches the run.
    for (key, _) in std::env::vars() {
        if key.starts_with("CLAUDE") || key.starts_with("ANTHROPIC") {
            cmd.env_remove(key);
        }
    }
    cmd.env("ANTHROPIC_BASE_URL", format!("http://{addr}"))
        .env("ANTHROPIC_API_KEY", "mmate-task-bench")
        .env("ANTHROPIC_DEFAULT_HAIKU_MODEL", handle)
        .env("ANTHROPIC_DEFAULT_SONNET_MODEL", handle)
        .env("ANTHROPIC_DEFAULT_OPUS_MODEL", handle)
        .env("CLAUDE_CODE_SUBAGENT_MODEL", handle)
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("NO_PROXY", "127.0.0.1,localhost");
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot start claude: {e}"))?;
    let pid = child.id();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(prompt.as_bytes())
        .map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(limit) {
        Ok(Ok(out)) => Ok(String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr)),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => {
            kill(pid);
            Err(format!("no answer in {} s", limit.as_secs()))
        }
    }
}

/// One task once: Claude Code, then the tests.
fn run_task(addr: SocketAddr, handle: &str, task: &Task, repeat: u32) -> Run {
    let dir = run_dir(&format!("{}-{repeat}", task.id));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    write_files(&dir, &task.files);
    let started = Instant::now();
    let out = claude(addr, handle, &dir, &task.prompt, Duration::from_secs(600));
    let millis = started.elapsed().as_millis() as u64;
    let mut run = match out.as_deref().ok().and_then(parse_result) {
        Some(result) => run_from(&result, &task.id, repeat, millis),
        None => Run {
            task: task.id.clone(),
            repeat,
            millis,
            detail: out.err().unwrap_or_else(|| "no JSON result".into()),
            ..Default::default()
        },
    };
    let (passed, tail) = node_test(&dir);
    let changed = changed_tests(&dir, task);
    run.ok = passed && changed.is_none();
    if run.detail.is_empty() {
        run.detail = match (&changed, passed) {
            (Some(path), _) => format!("changed {path}"),
            (None, false) => format!("tests fail: {}", tail.replace('\n', " | ")),
            (None, true) => String::new(),
        };
    }
    let _ = std::fs::remove_dir_all(&dir);
    run
}

/// The audit lines written since the last call, cut down to what a comparison of hosts needs.
fn new_lines(audit: &Path, seen: &mut usize) -> Vec<Value> {
    let text = std::fs::read_to_string(audit).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let fresh = lines.get(*seen..).unwrap_or_default();
    *seen = lines.len();
    fresh
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["path"] == "/v1/messages")
        .map(|v| {
            json!({ "host": v["host"], "status": v["status"], "ttfbMs": v["ttfbMs"], "totalMs": v["totalMs"],
                "inputTokens": v["inputTokens"], "outputTokens": v["outputTokens"],
                "cacheReadTokens": v["cacheReadTokens"], "tokensPerSec": v["tokensPerSec"] })
        })
        .collect()
}

fn slug(handle: &str) -> String {
    handle
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

fn results_path(variant: &str, handle: &str) -> String {
    format!("{DIR}/results/{variant}/{}.json", slug(handle))
}

fn mean(runs: &[&Run], f: impl Fn(&Run) -> u64) -> f64 {
    runs.iter().map(|r| f(r) as f64).sum::<f64>() / runs.len().max(1) as f64
}

fn report(handle: &str, variant: &str, runs: &[Run]) -> String {
    let all: Vec<&Run> = runs.iter().collect();
    let mut out = format!(
        "## `{handle}` ({variant}): {} of {} tasks done\n\n",
        all.iter().filter(|r| r.ok).count(),
        all.len()
    );
    out +=
        "| task | done | turns | seconds | tokens in | tokens out |\n|---|---|---|---|---|---|\n";
    let mut ids: Vec<&str> = runs.iter().map(|r| r.task.as_str()).collect();
    ids.sort();
    ids.dedup();
    for id in ids {
        let rs: Vec<&Run> = runs.iter().filter(|r| r.task == id).collect();
        out += &format!(
            "| {id} | {}/{} | {:.1} | {:.0} | {:.0} | {:.0} |\n",
            rs.iter().filter(|r| r.ok).count(),
            rs.len(),
            mean(&rs, |r| r.turns),
            mean(&rs, |r| r.millis) / 1000.0,
            mean(&rs, |r| r.input_tokens + r.cached_tokens),
            mean(&rs, |r| r.output_tokens),
        );
    }
    out += &format!(
        "| all | {}/{} | {:.1} | {:.0} | {:.0} | {:.0} |\n",
        all.iter().filter(|r| r.ok).count(),
        all.len(),
        mean(&all, |r| r.turns),
        mean(&all, |r| r.millis) / 1000.0,
        mean(&all, |r| r.input_tokens + r.cached_tokens),
        mean(&all, |r| r.output_tokens),
    );
    out += &hosts(runs);
    let (model_ms, output) = runs
        .iter()
        .flat_map(|r| &r.requests)
        .fold((0.0, 0.0), |(t, o), v| {
            (
                t + v["totalMs"].as_f64().unwrap_or(0.0),
                o + v["outputTokens"].as_f64().unwrap_or(0.0),
            )
        });
    if output > 0.0 {
        out += &format!(
            "\nSeconds per 1,000 output tokens (the time of every request over what they wrote): {:.1}.",
            model_ms / output
        );
    }
    for r in runs.iter().filter(|r| !r.ok) {
        out += &format!(
            "\n- `{}` #{} ({}): {}",
            r.task,
            r.repeat,
            r.subtype,
            r.detail.chars().take(240).collect::<String>()
        );
    }
    out
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(v[n / 2]),
        _ => Some((v[n / 2 - 1] + v[n / 2]) / 2.0),
    }
}

/// Per host that served the requests: how many, the median wait for the first token, the median speed, and
/// how much of the input came from the cache. The last line is the first request of each run, which sees
/// the cache only if the provider keeps it from one session to the next.
fn hosts(runs: &[Run]) -> String {
    let all: Vec<&Value> = runs.iter().flat_map(|r| &r.requests).collect();
    if all.is_empty() {
        return String::new();
    }
    let mut names: Vec<String> = all
        .iter()
        .map(|v| v["host"].as_str().unwrap_or("(none named)").to_string())
        .collect();
    names.sort();
    names.dedup();
    let cached = |rs: &[&Value]| {
        let (c, i) = rs.iter().fold((0.0, 0.0), |(c, i), v| {
            (
                c + v["cacheReadTokens"].as_f64().unwrap_or(0.0),
                i + v["inputTokens"].as_f64().unwrap_or(0.0),
            )
        });
        100.0 * c / i.max(1.0)
    };
    let nums = |rs: &[&Value], key: &str| {
        rs.iter()
            .filter_map(|v| v[key].as_f64())
            .collect::<Vec<_>>()
    };
    let mut out = "\n\n| host | requests | first token ms (median) | tokens/s (median) | input from cache |\n|---|---|---|---|---|\n".to_string();
    for name in names {
        let rs: Vec<&Value> = all
            .iter()
            .copied()
            .filter(|v| v["host"].as_str().unwrap_or("(none named)") == name)
            .collect();
        out += &format!(
            "| {name} | {} | {:.0} | {:.0} | {:.0}% |\n",
            rs.len(),
            median(nums(&rs, "ttfbMs")).unwrap_or(0.0),
            median(nums(&rs, "tokensPerSec")).unwrap_or(0.0),
            cached(&rs)
        );
    }
    let firsts: Vec<&Value> = runs.iter().filter_map(|r| r.requests.first()).collect();
    out += &format!(
        "\nFirst request of each run: {:.0}% of its input from the cache.",
        cached(&firsts)
    );
    out
}

#[test]
fn every_task_can_be_solved_and_fails_before() {
    if !have("node") {
        eprintln!("skipped: node is not on the PATH");
        return;
    }
    let tasks = load_tasks();
    assert!(tasks.len() >= 6);
    for task in &tasks {
        let dir = run_dir(&format!("self-{}", task.id));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write_files(&dir, &task.files);
        assert!(
            !node_test(&dir).0,
            "{}: the tests pass before anything is done",
            task.id
        );
        assert!(changed_tests(&dir, task).is_none());
        write_files(&dir, &task.solution);
        let (passed, tail) = node_test(&dir);
        assert!(passed, "{}: the solution does not pass: {tail}", task.id);
        assert!(
            changed_tests(&dir, task).is_none(),
            "{}: the solution touches a test",
            task.id
        );
        assert!(task.solution.keys().all(|p| !p.starts_with("test/")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_result_is_read_from_claudes_json() {
    let out = "warning: something\n{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"duration_api_ms\":4200,\
        \"num_turns\":7,\"usage\":{\"input_tokens\":100,\"output_tokens\":30,\"cache_read_input_tokens\":900}}\n";
    let run = run_from(&parse_result(out).unwrap(), "t", 1, 9000);
    assert_eq!(
        (
            run.turns,
            run.api_millis,
            run.input_tokens,
            run.output_tokens,
            run.cached_tokens
        ),
        (7, 4200, 100, 30, 900)
    );
    assert_eq!(run.subtype, "success");
    assert!(parse_result("no json here").is_none());
}

/// `BENCH_MODEL` (`openrouter/<id>`, or a handle of your config) on every task `BENCH_REPEATS` times (default 1),
/// at most `BENCH_MAX_RUNS` runs (default 12). `BENCH_PROVIDER` (JSON merged into the OpenRouter provider) and
/// `BENCH_VARIANT` (where the records go) try a setting; `BENCH_TASKS` picks tasks by a part of their id.
#[ignore = "runs Claude Code against the model of BENCH_MODEL"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bench_tasks() {
    assert!(
        have("node") && have("claude"),
        "node and claude must be on the PATH"
    );
    let handle = std::env::var("BENCH_MODEL")
        .expect("set BENCH_MODEL=openrouter/<id> (or a handle of your config)");
    let variant = std::env::var("BENCH_VARIANT")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "default".into());
    let repeats: u32 = std::env::var("BENCH_REPEATS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let max: usize = std::env::var("BENCH_MAX_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(12);
    let only = std::env::var("BENCH_TASKS").unwrap_or_default();
    let tasks: Vec<Task> = load_tasks()
        .into_iter()
        .filter(|t| t.id.contains(&only))
        .collect();
    assert!(!tasks.is_empty(), "BENCH_TASKS matches no task");

    let path = mmate::config::default_config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut cfg: Value = jsonc_parser::parse_to_serde_value::<Value>(
        text.trim_start_matches('\u{feff}'),
        &Default::default(),
    )
    .unwrap();
    // The harness settings name models by handles that depend on the build that wrote them; the run needs none.
    cfg.as_object_mut().map(|o| o.remove("harnesses"));
    if let Some(id) = handle.strip_prefix("openrouter/") {
        // Each run has its own session id: OpenRouter keeps a conversation on the host it first drew, keyed by the
        // first system and user message, so two runs of one task would otherwise replay one draw for an hour.
        let mut provider = json!({ "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" },
            "sessionHeaders": ["x-session-id"] });
        if let Some(patch) = std::env::var("BENCH_PROVIDER")
            .ok()
            .filter(|v| !v.is_empty())
        {
            let patch: Value = serde_json::from_str(&patch).expect("BENCH_PROVIDER is JSON");
            for (k, v) in patch.as_object().expect("BENCH_PROVIDER is an object") {
                provider[k] = v.clone();
            }
        }
        cfg["providers"]["bench-openrouter"] = provider;
        cfg["models"][handle.as_str()] = json!({ "provider": "bench-openrouter", "id": id });
    }
    cfg["listen"] = json!({ "port": 0 });
    // The audit log is the run's own, in the temp folder: each run reads the lines it added.
    let audit = std::env::temp_dir().join(format!("mmate-task-bench-{}.jsonl", std::process::id()));
    let _ = std::fs::remove_file(&audit);
    cfg["auditLog"] = json!(audit);
    let config = Config::parse(&cfg.to_string()).unwrap_or_else(|e| panic!("bench config: {e}"));
    let (addr, _server) = router::spawn(config).await.unwrap();

    let file = results_path(&variant, &handle);
    let mut runs: Vec<Run> = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let (mut asked, mut broken, mut seen) = (0, 0, 0);
    'all: for repeat in 0..repeats {
        for task in &tasks {
            if runs.iter().any(|r| r.task == task.id && r.repeat == repeat) {
                continue;
            }
            if asked >= max {
                eprintln!("bench: stopped at BENCH_MAX_RUNS={max}");
                break 'all;
            }
            asked += 1;
            let (h, t) = (handle.clone(), task.id.clone());
            let owned = Task {
                id: task.id.clone(),
                prompt: task.prompt.clone(),
                files: task.files.clone(),
                solution: BTreeMap::new(),
            };
            let mut run = tokio::task::spawn_blocking(move || run_task(addr, &h, &owned, repeat))
                .await
                .unwrap();
            // The line of a request is written when its reply ends, a moment after the client has it.
            tokio::time::sleep(Duration::from_millis(300)).await;
            run.requests = new_lines(&audit, &mut seen);
            if handle.starts_with("openrouter/") {
                run.setting = std::env::var("BENCH_PROVIDER").unwrap_or_default();
            }
            eprintln!(
                "bench: {t} #{repeat}: {} in {} s, {} turns {}",
                if run.ok { "done" } else { "not done" },
                run.millis / 1000,
                run.turns,
                run.detail.chars().take(120).collect::<String>()
            );
            // A model that cannot be reached answers no turn at all; three in a row is not a result.
            broken = if run.turns == 0 { broken + 1 } else { 0 };
            runs.push(run);
            std::fs::create_dir_all(Path::new(&file).parent().unwrap()).unwrap();
            std::fs::write(&file, serde_json::to_string_pretty(&runs).unwrap() + "\n").unwrap();
            if broken >= 3 {
                eprintln!("bench: three runs in a row got no answer from the model; stopping");
                break 'all;
            }
        }
    }
    let _ = std::fs::remove_file(&audit);
    println!("{}", report(&handle, &variant, &runs));
}
