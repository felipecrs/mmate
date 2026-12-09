use modmate::config::{Config, default_audit_path, default_config_path};
use modmate::harness::{self, claude};
use modmate::router;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

const USAGE: &str = "modmate <command> [--config path]

  serve [--on-demand] run the router in the foreground; --on-demand (passed by the shim) exits
                     with the last session and hands the listener to a new binary on disk
  status [--json] [--minutes N] [--session ID] [--model ID]
                     is it working: requests per model over the last N minutes (default 60) and
                     what a harness needs repaired
  models             print the configured models and what each harness maps to them
  check [HANDLE] [--json]
                     send a 1-token request to every configured model (or just HANDLE)
  logs [-n N]        print the last N audit lines (default 20)
  install [HARNESS] [--target PATH]
                     point a harness at the router (default: every harness; `claude` replaces
                     the Claude Code binary Claude Desktop launches with a shim)
  uninstall [HARNESS] [--target PATH]
                     undo that
  mode [models|claude|off] [--session ID|--clear]
                     show or set where the Claude harness's delegate models (haiku, sonnet, opus) run
  probe effort [--model HANDLE]... [--level L]... [--samples N] [--parallel N]
                     [--max-tokens N] [--prompt TEXT|--prompt-file F]
                     measure how each effort level changes output, straight against the providers
  doctor             check every harness, the config and every model
  health             for agent hooks: silent when the setup works, else what to run to repair it";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let installed_as_shim = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n != "modmate"))
        .unwrap_or(false);

    // The shim spawns `serve --on-demand` from its own exe when the recorded binary is gone, so a
    // subcommand must win over shim mode even when this file is installed as one.
    let command = args.get(1).and_then(|a| a.to_str());
    if installed_as_shim
        && !matches!(
            command,
            Some("serve" | "status" | "models" | "check" | "logs" | "install" | "uninstall" | "mode" | "doctor" | "health" | "probe" | "help")
        )
    {
        claude::shim::run(args);
    }
    cli(&args[1..])
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

/// Runs the router in the foreground. `--on-demand` (what the shim passes) exits once the last
/// session's registration closes and hands the listening socket to a new binary when this one is
/// replaced on disk; `--fd` is that socket, passed by a retiring router.
fn serve(args: &[OsString]) -> ExitCode {
    let on_demand = args.iter().any(|a| a == "--on-demand");
    let adopted = flag(args, "--fd").and_then(|v| v.parse::<i32>().ok());
    let cfg = match Config::load(&default_config_path()) {
        Ok(c) => c,
        Err(e) => return fail(&format!("cannot load config: {e}")),
    };
    if on_demand && cfg.listen.port == 0 {
        return fail("the shared router needs a fixed `listen` port, not 0");
    }
    runtime().block_on(async move {
        use std::os::fd::{AsRawFd, FromRawFd};
        let listener = match adopted {
            Some(fd) => {
                // SAFETY: the retiring router passed its own listening socket.
                let std_listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
                tokio::net::TcpListener::from_std(std_listener).expect("passed listener")
            }
            None => match tokio::net::TcpListener::bind((cfg.listen.host.as_str(), cfg.listen.port))
                .await
            {
                Ok(l) => l,
                Err(e) => return fail(&format!("cannot listen: {e}")),
            },
        };
        println!(
            "listening on http://{}",
            listener.local_addr().expect("local address")
        );
        let (router, state) = router::app(cfg);
        let (stop, mut stopped) = tokio::sync::watch::channel(());
        let mut draining = stopped.clone();
        if on_demand {
            tokio::spawn(supervise(listener.as_raw_fd(), state, stop));
        }
        let served = axum::serve(listener, router).with_graceful_shutdown(async move {
            if on_demand {
                let _ = stopped.changed().await;
            } else {
                std::future::pending::<()>().await;
            }
        });
        // Once told to stop, a retiring router waits for in-flight requests, but not forever:
        // a stuck stream or a session's open registration must not pin it.
        let drain_limit = async move {
            if on_demand {
                let _ = draining.changed().await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            _ = served => {}
            _ = drain_limit => {}
        }
        ExitCode::SUCCESS
    })
}

/// What an on-demand router watches for: the last session ending, and its own binary being
/// replaced, which it answers by handing the listening socket to the new copy.
async fn supervise(
    fd: std::os::fd::RawFd,
    state: std::sync::Arc<router::App>,
    stop: tokio::sync::watch::Sender<()>,
) {
    let exe = || std::env::current_exe().ok().and_then(|p| p.metadata().ok().and_then(|m| m.modified().ok()));
    let mut started = exe();
    let mut empty_since = None;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        if state.clients.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            let since = *empty_since.get_or_insert_with(std::time::Instant::now);
            if since.elapsed() >= std::time::Duration::from_secs(10) {
                let _ = stop.send(());
                return;
            }
        } else {
            empty_since = None;
        }
        let now = exe();
        if now != started {
            // Whatever happens, this build is not tried again: a new binary changes `now` again.
            started = now;
            if let Some(mut child) = handover(fd) {
                // The old router keeps serving until the new one has proved it starts: macOS kills
                // an exec of a binary rewritten in place, and a dead child would leave the port unserved.
                tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                if matches!(child.try_wait(), Ok(None)) {
                    // Drop the registrations first: the successor counts them from zero and would
                    // idle-exit before the shims notice this router is gone.
                    let _ = state.retire.send(());
                    let _ = stop.send(());
                    return;
                }
            }
        }
    }
}

/// Passes the listening socket to a fresh copy of this binary and returns it.
fn handover(fd: std::os::fd::RawFd) -> Option<std::process::Child> {
    use std::os::unix::process::CommandExt;
    // dup clears close-on-exec: the child keeps the socket, and with it the port, across exec.
    let kept = unsafe { libc::dup(fd) };
    if kept < 0 {
        return None;
    }
    let child = std::env::current_exe().ok().and_then(|me| {
        Command::new(me)
            .args(["serve", "--on-demand", "--fd", &kept.to_string()])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()
    });
    unsafe { libc::close(kept) };
    child
}

fn fail(message: &str) -> ExitCode {
    eprintln!("{message}");
    ExitCode::FAILURE
}

fn flag(args: &[OsString], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(|v| v.to_string_lossy().into_owned())
}

fn cli(args: &[OsString]) -> ExitCode {
    if let Some(path) = flag(args, "--config") {
        // SAFETY: single-threaded at this point, before the runtime starts.
        unsafe { std::env::set_var("MODMATE_CONFIG", path) };
    }
    let command = args.first().and_then(|a| a.to_str()).unwrap_or("help");
    let load = || Config::load(&default_config_path());

    match command {
        "serve" => serve(&args[1..]),
        "status" => status(args),
        "models" => match load() {
            Ok(cfg) => {
                for (handle, m) in &cfg.models {
                    println!(
                        "{handle}\t{}\t{}\t{}\t{}",
                        m.provider,
                        m.id,
                        m.name.as_deref().unwrap_or(""),
                        m.context.map(|c| c.to_string()).unwrap_or_default()
                    );
                }
                let claude = &cfg.harnesses.claude;
                let mut picker: Vec<_> = claude.picker.iter().collect();
                picker.sort();
                for (from, to) in picker {
                    println!("claude picker\t{from} -> {to}");
                }
                if let Some(d) = &claude.delegate {
                    for alias in ["haiku", "sonnet", "opus"] {
                        if let Some(to) = d.get(alias) {
                            println!("claude delegate\t{alias} -> {to}");
                        }
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(&e),
        },
        "check" => match load() {
            Ok(cfg) => check(
                cfg,
                args.get(1)
                    .and_then(|a| a.to_str())
                    .filter(|a| !a.starts_with("--")),
                args.iter().any(|a| a == "--json"),
            ),
            Err(e) => fail(&e),
        },
        "mode" => mode(args),
        "doctor" => doctor(),
        "health" => health(),
        "probe" => probe(args),
        "logs" => logs(flag(args, "-n").and_then(|n| n.parse().ok()).unwrap_or(20)),
        "install" | "uninstall" => {
            let name = args
                .get(1)
                .and_then(|a| a.to_str())
                .filter(|a| !a.starts_with("--"));
            let chosen = match name {
                Some(n) => match harness::named(n) {
                    Some(h) => vec![h],
                    None => {
                        return fail(&format!(
                            "unknown harness \"{n}\" (known: {})",
                            harness::all()
                                .iter()
                                .map(|h| h.name())
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                },
                None => harness::all(),
            };
            let target = flag(args, "--target").map(PathBuf::from);
            let mut code = ExitCode::SUCCESS;
            for h in chosen {
                let outcomes = if command == "install" {
                    h.install(target.as_deref())
                } else {
                    h.uninstall(target.as_deref())
                };
                for o in outcomes {
                    match o.result {
                        Ok(done) => println!("{} {done}: {}", h.name(), o.target),
                        Err(e) => {
                            eprintln!("{} {}: {e}", h.name(), o.target);
                            code = ExitCode::FAILURE;
                        }
                    }
                }
            }
            code
        }
        _ => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
    }
}

fn status(args: &[OsString]) -> ExitCode {
    let minutes: u64 = flag(args, "--minutes")
        .and_then(|m| m.parse().ok())
        .unwrap_or(60);
    let cfg = Config::load(&default_config_path()).ok();
    let path = cfg
        .as_ref()
        .and_then(|c| c.audit_path())
        .unwrap_or_else(default_audit_path);
    let log = std::fs::read_to_string(path).unwrap_or_default();
    let mut rows = modmate::usage::rows(
        &log,
        router::now_ms(),
        minutes * 60_000,
        flag(args, "--session").as_deref(),
    );
    let problems: Vec<String> = local_checks()
        .1
        .into_iter()
        .filter(|(ok, _)| !ok)
        .map(|(_, text)| text)
        .collect();
    let session = flag(args, "--session");
    let mode = claude::mode::effective(session.as_deref()).name();
    let route = cfg
        .as_ref()
        .zip(flag(args, "--model"))
        .map(|(cfg, model)| claude::route::explain(cfg, &model, session.as_deref()));
    let delegates: serde_json::Value = cfg
        .as_ref()
        .map(|cfg| {
            claude::settings::DELEGATE_IDS
                .iter()
                .map(|(alias, _)| {
                    let to = claude::route::explain(cfg, alias, session.as_deref());
                    (alias.to_string(), to)
                })
                .collect::<serde_json::Map<_, _>>()
                .into()
        })
        .unwrap_or_default();
    modmate::usage::mark_replaced(&mut rows, &delegates, &claude::settings::DELEGATE_IDS);
    let saved = modmate::usage::saved(&rows);
    let working = problems.is_empty() && rows.iter().all(|r| r["lastOk"] == true);
    if args.iter().any(|a| a == "--json") {
        let out = serde_json::json!({ "ok": working, "mode": mode, "windowMinutes": minutes, "problems": problems, "route": route, "delegates": delegates, "totals": modmate::usage::split(&rows), "savedUsd": saved, "rows": rows });
        println!("{out}");
    } else {
        println!(
            "modmate: {}   mode {mode}   last {minutes} min",
            if working {
                "working"
            } else {
                "NEEDS ATTENTION"
            }
        );
        for p in &problems {
            println!("FAIL {p}");
        }
        if let Some(r) = &route {
            println!("{}", modmate::usage::route_line(r));
        }
        if saved > 0.0 {
            println!("saved about ${saved:.2} at Claude list price (estimate, upper bound)");
        }
        if rows.is_empty() {
            println!("no requests yet");
        } else {
            print!("{}", modmate::usage::table(&rows));
        }
    }
    if working {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Sends a 1-token request through a throwaway router to every model (or just `only`).
fn check(mut cfg: Config, only: Option<&str>, json: bool) -> ExitCode {
    cfg.listen.port = 0;
    cfg.audit_log = Some(String::new());
    runtime().block_on(async {
        let (addr, _server) = match router::spawn(cfg.clone()).await {
            Ok(s) => s,
            Err(e) => return fail(&format!("cannot listen: {e}")),
        };
        let client = reqwest::Client::new();
        let mut failed = false;
        let mut results = vec![];
        for (handle, m) in cfg.models.iter().filter(|(h, _)| only.is_none_or(|o| o == h.as_str())) {
            let body = serde_json::json!({ "model": handle, "max_tokens": 16, "messages": [{ "role": "user", "content": "say ok" }] });
            let started = std::time::Instant::now();
            let res = client
                .post(format!("http://{addr}/v1/messages"))
                .header("anthropic-version", "2023-06-01")
                .header("content-type", "application/json")
                .body(body.to_string())
                .send()
                .await;
            let (ok, status) = match res {
                Ok(r) => (r.status().is_success(), r.status().as_u16().to_string()),
                Err(e) => (false, e.to_string()),
            };
            let ms = started.elapsed().as_millis() as u64;
            failed |= !ok;
            if !json {
                println!("{} {status} {} {handle} {ms}ms", if ok { "ok  " } else { "FAIL" }, m.provider);
            }
            results.push(serde_json::json!({ "handle": handle, "provider": m.provider, "ok": ok, "status": status, "ms": ms }));
        }
        if only.is_some() && results.is_empty() {
            return fail("no such model");
        }
        if json {
            println!("{}", serde_json::Value::Array(results));
        }
        if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
    })
}

fn logs(n: usize) -> ExitCode {
    let path = Config::load(&default_config_path())
        .ok()
        .and_then(|c| c.audit_path())
        .unwrap_or_else(default_audit_path);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let lines: Vec<&str> = text.lines().collect();
            for line in &lines[lines.len().saturating_sub(n)..] {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(&format!("{}: {e}", path.display())),
    }
}

fn mode(args: &[OsString]) -> ExitCode {
    use claude::mode::{self, Mode};
    let session = flag(args, "--session");
    let word = args
        .get(1)
        .and_then(|a| a.to_str())
        .filter(|a| !a.starts_with("--"));
    if args.iter().any(|a| a == "--clear") {
        return match mode::set(None, session.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(&e),
        };
    }
    match word.map(Mode::parse) {
        Some(Some(m)) => match mode::set(Some(m), session.as_deref()) {
            Ok(()) => {
                println!("{}", m.name());
                ExitCode::SUCCESS
            }
            Err(e) => fail(&e),
        },
        Some(None) => fail("mode is models, claude or off"),
        None => {
            println!("{}", mode::effective(session.as_deref()).name());
            ExitCode::SUCCESS
        }
    }
}

/// The config and every harness check, without touching the network.
fn local_checks() -> (Option<Config>, Vec<(bool, String)>) {
    let mut out = vec![];
    let cfg = match Config::load(&default_config_path()) {
        Ok(c) => {
            out.push((true, format!("config {}", default_config_path().display())));
            Some(c)
        }
        Err(e) => {
            out.push((false, format!("config: {e}")));
            None
        }
    };
    for h in harness::all() {
        for c in h.doctor(cfg.as_ref()) {
            out.push((c.ok, format!("{}: {}", h.name(), c.text)));
        }
    }
    (cfg, out)
}

/// For agent hooks (a Desktop update drops the shim): prints nothing when the setup works.
fn health() -> ExitCode {
    if claude::shim::uninstalled_marker().exists() {
        return ExitCode::SUCCESS;
    }
    let failed: Vec<String> = local_checks()
        .1
        .into_iter()
        .filter(|(ok, _)| !ok)
        .map(|(_, text)| format!("- {text}"))
        .collect();
    if failed.is_empty() {
        return ExitCode::SUCCESS;
    }
    println!(
        "MODMATE NEEDS ATTENTION (live `modmate health`). Apply the fix yourself now, it only rewrites local files: run `modmate install`, then `modmate health` (silent means fixed). Tell Felipe it was done and that Claude Desktop needs a restart, or what failed if the fix did not work.\n{}",
        failed.join("\n")
    );
    ExitCode::FAILURE
}

/// Everything that can silently stop the setup from working, in one pass.
fn doctor() -> ExitCode {
    let (cfg, checks) = local_checks();
    let mut bad = false;
    for (ok, text) in checks {
        bad |= !ok;
        println!("{} {text}", if ok { "ok  " } else { "FAIL" });
    }
    if let Some(cfg) = &cfg
        && check(cfg.clone(), None, false) != ExitCode::SUCCESS
    {
        bad = true;
    }
    if bad {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn flags(args: &[OsString], name: &str) -> Vec<String> {
    args.iter()
        .enumerate()
        .filter(|(_, a)| *a == name)
        .filter_map(|(i, _)| args.get(i + 1))
        .map(|v| v.to_string_lossy().into_owned())
        .collect()
}

fn probe(args: &[OsString]) -> ExitCode {
    use modmate::probe;
    if args.get(1).is_none_or(|a| a != "effort") {
        return fail(
            "usage: probe effort [--model HANDLE]... [--level L]... [--samples N] [--parallel N] [--max-tokens N] [--prompt TEXT]",
        );
    }
    let cfg = match Config::load(&default_config_path()) {
        Ok(c) => c,
        Err(e) => return fail(&format!("cannot load config: {e}")),
    };
    let models = flags(args, "--model");
    let models = if models.is_empty() {
        cfg.models.keys().cloned().collect()
    } else {
        models
    };
    let levels = flags(args, "--level");
    let prompt = flag(args, "--prompt-file")
        .and_then(|f| std::fs::read_to_string(f).ok())
        .or_else(|| flag(args, "--prompt"))
        .unwrap_or_else(|| probe::DEFAULT_PROMPT.to_string());
    let a = probe::EffortArgs {
        models,
        levels: if levels.is_empty() {
            ["-", "off", "low", "medium", "high", "xhigh", "max"]
                .map(String::from)
                .to_vec()
        } else {
            levels
        },
        samples: flag(args, "--samples")
            .and_then(|v| v.parse().ok())
            .unwrap_or(3),
        parallel: flag(args, "--parallel")
            .and_then(|v| v.parse().ok())
            .unwrap_or(4),
        max_tokens: flag(args, "--max-tokens")
            .and_then(|v| v.parse().ok())
            .unwrap_or(8000),
        prompt,
    };
    println!("levels are Claude Code's; `->` is what the model gets; `-` leaves the effort out");
    match runtime().block_on(probe::effort(&cfg, a, |row| println!("{}", row.line()))) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}
