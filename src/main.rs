use mmate::config::{Config, default_audit_path, default_config_path};
use mmate::harness::{self, claude};
use mmate::{auth, launch, process, router};
use std::ffi::OsString;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "mmate <command> [--config path]

  serve [--on-demand] run the router in the foreground; --on-demand (passed by the shim) exits
                     with the last session and hands the listener to a new binary on disk
  status [--json] [--minutes N] [--session ID] [--model ID]
                     is it working: requests per model over the last N minutes (default 60) and
                     what a harness needs repaired
  opencode [on|off|status]
                     use the models and credentials of your installed opencode (on), or stop (off)
  up                 make sure the router runs (start it if not) and print its address
  attach             like `up`, then stay registered with the router until stdin closes (for editors)
  vscode settings [--json] [--apply] [--file PATH]
                     the VS Code settings that point it at your models (for dotfiles): print them, or write
                     them into settings.json, keeping its comments
  refresh            read opencode's models and credentials now (the router reloads them)
  setup              first-time setup in one go: a config, opencode's models, the shims of every tool found,
                     and a check of the result
  claude [ARGS...]   run Claude Code under mmate (the one on the PATH; Desktop's if none)
  codex [ARGS...]    run Codex under mmate, on the model from harnesses.codex.model or the first one
  copilot [ARGS...]  run GitHub Copilot CLI under mmate, on the model from harnesses.copilot.model or the first one
  shim add|remove|list [claude|codex|copilot]
                     launchers so typing `claude` or `codex` does the same (put the folder first on PATH)
  models             print the configured models and what each harness maps to them
  check [HANDLE] [--json]
                     send a 1-token request to every configured model (or just HANDLE)
  logs [-n N]        print the last N audit lines (default 20)
  debug [on|off]     save every request sent to a provider (URL, headers without credentials, whole
                     body) under the state folder's `dumps/`, and show where the audit line of a
                     request says its dump is (`dump` in `logs`); no restart needed
  install [HARNESS] [--target PATH]
                     point a harness at the router (default: every harness; `claude` replaces
                     the Claude Code binary Claude Desktop launches with a shim)
  uninstall [HARNESS] [--target PATH]
                     undo that
  mode [models|claude|off] [--session ID|--clear]
                     show or set where the Claude harness's delegate models (haiku, sonnet, opus) run
  login [--name NAME] [--manual] [--no-browser]
                     sign in to Anthropic Console with OAuth and store the API key it mints; that
                     key is for plain API use, not the API credits a Claude plan grants (for those,
                     make a key on platform.claude.com and run `credentials set`)
  logout [--name NAME]
                     forget a stored credential
  credentials [set] [--name NAME] [--key KEY]
                     list stored credentials (names and organizations, not the keys), or store one
                     from a key you already have: --key, or paste it on stdin
  probe effort [--model HANDLE]... [--level L]... [--samples N] [--parallel N]
                     [--max-tokens N] [--prompt TEXT|--prompt-file F]
                     measure how each effort level changes output, straight against the providers
  doctor             check every harness, the config and every model
  health             for agent hooks: silent when the setup works, else what to run to repair it";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    // `mmate.exe` on Windows.
    let is_cli = |name: &std::ffi::OsStr| matches!(name.to_str(), Some("mmate" | "mmate.exe"));
    let installed_as_shim = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| !is_cli(n)))
        .unwrap_or(false);

    // The shim spawns `serve --on-demand` from its own exe when the recorded binary is gone, so a
    // subcommand must win over shim mode even when this file is installed as one.
    let command = args.get(1).and_then(|a| a.to_str());
    if installed_as_shim
        && !matches!(
            command,
            Some(
                "serve"
                    | "status"
                    | "models"
                    | "refresh"
                    | "opencode"
                    | "claude"
                    | "up"
                    | "vscode"
                    | "attach"
                    | "codex"
                    | "setup"
                    | "copilot"
                    | "shim"
                    | "check"
                    | "logs"
                    | "debug"
                    | "install"
                    | "uninstall"
                    | "mode"
                    | "login"
                    | "logout"
                    | "credentials"
                    | "doctor"
                    | "health"
                    | "probe"
                    | "help"
            )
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
/// replaced on disk; a successor is started with `--fd` to receive that socket.
fn serve(args: &[OsString]) -> ExitCode {
    let on_demand = args.iter().any(|a| a == "--on-demand");
    if let Ok(text) = std::fs::read_to_string(default_config_path()) {
        runtime().block_on(mmate::opencode::first_run(&text));
    }
    let cfg = match Config::load(&default_config_path()) {
        Ok(c) => c,
        Err(e) => return fail(&format!("cannot load config: {e}")),
    };
    if on_demand && cfg.listen.port == 0 {
        return fail("the shared router needs a fixed `listen` port, not 0");
    }
    runtime().block_on(async move {
        // The listener stays as a plain socket too: axum accepts on one handle and the supervisor
        // hands another to this router's successor. Both must be non-blocking for tokio.
        let owned = match process::take(args) {
            Some(Ok(passed)) => passed,
            Some(Err(e)) => return fail(&format!("cannot take the passed listener: {e}")),
            None => match TcpListener::bind((cfg.listen.host.as_str(), cfg.listen.port)) {
                Ok(l) => l,
                // Editors and sessions start a router when none answers, several at once: the one that
                // binds first serves them all, and the others have nothing to do, which is not a failure.
                Err(e) if on_demand && e.kind() == std::io::ErrorKind::AddrInUse => {
                    eprintln!(
                        "another router already serves {}:{}",
                        cfg.listen.host, cfg.listen.port
                    );
                    return ExitCode::SUCCESS;
                }
                Err(e) => return fail(&format!("cannot listen: {e}")),
            },
        };
        let shared = match owned.try_clone() {
            Ok(l) => l,
            Err(e) => return fail(&format!("cannot share the listener: {e}")),
        };
        // Set on the copy itself: on Windows the duplicate starts out blocking again, even when
        // the socket it came from does not, and tokio would stall the whole runtime in `accept`.
        if let Err(e) = shared.set_nonblocking(true) {
            return fail(&format!("cannot prepare the listener: {e}"));
        }
        let listener = tokio::net::TcpListener::from_std(shared).expect("non-blocking listener");
        println!(
            "listening on http://{}",
            listener.local_addr().expect("local address")
        );
        let (router, state) = router::app(cfg);
        tokio::spawn(mmate::opencode::keep(state.clone()));
        tokio::spawn(router::watch_config(
            state.clone(),
            default_config_path(),
            std::time::Duration::from_secs(2),
        ));
        let (stop, mut stopped) = tokio::sync::watch::channel(());
        let mut draining = stopped.clone();
        if on_demand {
            tokio::spawn(supervise(owned, state, stop));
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
    listener: TcpListener,
    state: std::sync::Arc<router::App>,
    stop: tokio::sync::watch::Sender<()>,
) {
    let exe = || {
        process::exe_path()
            .ok()
            .and_then(|p| p.metadata().ok().and_then(|m| m.modified().ok()))
    };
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
            if let Ok(mut child) = process::hand_over(&listener) {
                // The old router keeps serving, and accepting next to its successor on the same socket, until
                // the successor has answered a request itself: macOS kills an exec of a binary rewritten in
                // place and takes a moment to vet a new one, and a router that is alive but not yet
                // accepting would leave the port's callers waiting.
                let addr = listener.local_addr().ok();
                let mut answering = false;
                for _ in 0..150 {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    if !matches!(child.try_wait(), Ok(None)) {
                        break;
                    }
                    if let Some(addr) = addr
                        && answered_by_another(addr).await
                    {
                        answering = true;
                        break;
                    }
                }
                if answering {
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

/// Whether a request to the router's port is answered by a different process than this one.
async fn answered_by_another(addr: std::net::SocketAddr) -> bool {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let ask = async {
        let mut stream = tokio::net::TcpStream::connect(addr).await.ok()?;
        stream
            .write_all(
                b"GET /__healthz HTTP/1.1
host: router
connection: close

",
            )
            .await
            .ok()?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.ok()?;
        let pid = reply
            .split("\"pid\":")
            .nth(1)?
            .split(|c: char| !c.is_ascii_digit())
            .next()?;
        pid.parse::<u32>().ok()
    };
    matches!(tokio::time::timeout(std::time::Duration::from_millis(500), ask).await, Ok(Some(pid)) if pid != std::process::id())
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
        unsafe { std::env::set_var("MMATE_CONFIG", path) };
    }
    let command = args.first().and_then(|a| a.to_str()).unwrap_or("help");
    let load = || Config::load(&default_config_path());

    match command {
        "--version" | "-V" | "version" => {
            println!("mmate {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "serve" => {
            let _ = process::exe_path();
            serve(&args[1..])
        }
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
        "claude" => {
            let real = launch::find_real("claude")
                .or_else(|| claude::shim::find_binaries().pop())
                .unwrap_or_else(|| {
                    eprintln!(
                        "mmate: claude is not on the PATH (set MMATE_REAL_CLAUDE to its path)"
                    );
                    std::process::exit(127)
                });
            if launch::bypassed() {
                let mut plain = std::process::Command::new(&real);
                plain.args(&args[1..]);
                claude::shim::supervise(plain, &real)
            }
            claude::shim::launch(real, &"claude".into(), args[1..].to_vec())
        }
        "codex" => harness::codex::run(args[1..].to_vec()),
        "copilot" => harness::copilot::run(args[1..].to_vec()),
        "shim" => shim_command(args),
        // Makes sure the shared router answers, starting it when it does not, and prints its address. The
        // editor extension asks for exactly this, so what starting means (the config's port, one router when
        // many ask at once, waiting until it answers) stays in one place.
        "up" => match load() {
            Ok(cfg) => match claude::shim::shared_router(&cfg) {
                Ok(url) => {
                    println!("{url}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(&e),
            },
            Err(e) => fail(&format!("cannot load the config: {e}")),
        },
        // For an editor: starts or finds the router, prints its address, and stays registered with it until this
        // command's input closes, which the editor ending does by itself. The router then drains by its own rule
        // (no registrations left), and nothing in the editor has to remember to clean up.
        "attach" => attach(load()),
        "vscode" => vscode_command(args, load()),
        "refresh" => refresh(),
        "opencode" => opencode(args),
        "mode" => mode(args),
        "login" => login(args),
        "logout" => logout(args),
        "credentials" => credentials(&args[1..]),
        "setup" => setup(),
        "doctor" => doctor(),
        "health" => health(),
        "probe" => probe(args),
        "debug" => debug(args),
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
            // The editor extension and the shims start this very file, not whatever name the PATH gives it.
            if command == "install" {
                let _ = claude::shim::record_bin();
            }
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

/// Whether the config uses opencode's models, and whether opencode is installed to offer it.
fn opencode_state(cfg: Option<&Config>) -> serde_json::Value {
    let command = cfg.and_then(mmate::opencode::command);
    let enabled = command.is_some();
    let installed = enabled
        || mmate::opencode::version_of(&command.unwrap_or_else(|| "opencode".into())).is_some();
    serde_json::json!({ "enabled": enabled, "installed": installed })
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
    let mut rows = mmate::usage::rows(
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
    mmate::usage::mark_replaced(&mut rows, &delegates, &claude::settings::DELEGATE_IDS);
    let saved = mmate::usage::saved(&rows);
    let working = problems.is_empty() && rows.iter().all(|r| r["lastOk"] == true);
    if args.iter().any(|a| a == "--json") {
        let out = serde_json::json!({ "ok": working, "mode": mode, "defaultMode": claude::mode::effective(None).name(), "opencode": opencode_state(cfg.as_ref()), "windowMinutes": minutes, "problems": problems, "route": route, "delegates": delegates, "totals": mmate::usage::split(&rows), "savedUsd": saved, "rows": rows });
        println!("{out}");
    } else {
        println!(
            "mmate: {}   mode {mode}   last {minutes} min",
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
            println!("{}", mmate::usage::route_line(r));
        }
        if saved > 0.0 {
            println!("saved about ${saved:.2} at Claude list price (estimate, upper bound)");
        }
        if rows.is_empty() {
            println!("no requests yet");
        } else {
            print!("{}", mmate::usage::table(&rows));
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

/// `debug [on|off]`: turns request dumps on (a marker file the router checks on every request, so
/// no restart) or off, and says where they are and what the last audit line for them shows.
fn debug(args: &[OsString]) -> ExitCode {
    let cfg = match Config::load(&default_config_path()) {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    let dir = router::debug_dir(&cfg);
    let marker = dir.join("debug");
    let dumps = dir.join("dumps");
    match args.get(1).and_then(|a| a.to_str()) {
        Some("on") => {
            if let Err(e) =
                std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&marker, b"\n"))
            {
                return fail(&format!("{}: {e}", marker.display()));
            }
            println!(
                "debug on: requests sent to providers are saved (credentials left out, but the whole conversation is in them) under {}",
                dumps.display()
            );
        }
        Some("off") => {
            let _ = std::fs::remove_file(&marker);
            let _ = std::fs::remove_dir_all(&dumps);
            println!("debug off: dumps deleted");
        }
        Some(other) => return fail(&format!("unknown argument \"{other}\" (use `on` or `off`)")),
        None => {
            println!(
                "debug {}",
                if marker.exists() {
                    "on"
                } else {
                    "off (`mmate debug on` to start)"
                }
            );
            let mut files: Vec<PathBuf> = std::fs::read_dir(&dumps)
                .map(|rd| rd.flatten().map(|e| e.path()).collect())
                .unwrap_or_default();
            files.sort();
            for f in files.iter().rev().take(5) {
                println!("{}", f.display());
            }
        }
    }
    ExitCode::SUCCESS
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

/// Signs in to Anthropic Console and stores the API key it mints for a provider credential.
fn login(args: &[OsString]) -> ExitCode {
    let name = flag(args, "--name").unwrap_or_else(|| auth::DEFAULT_NAME.to_string());
    let manual = args.iter().any(|a| a == "--manual");
    let open_browser = !args.iter().any(|a| a == "--no-browser");
    match runtime().block_on(auth::login(&name, manual, open_browser)) {
        Ok(done) => {
            println!(
                "signed in: credential \"{}\"{}",
                done.name,
                done.organization
                    .map(|o| format!(" ({o})"))
                    .unwrap_or_default()
            );
            println!("stored in {}", auth::path().display());
            println!(
                "point a provider at it with \"credential\": \"{}\"",
                done.name
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn logout(args: &[OsString]) -> ExitCode {
    let name = flag(args, "--name").unwrap_or_else(|| auth::DEFAULT_NAME.to_string());
    match auth::remove(&name) {
        Ok(true) => {
            println!("removed credential \"{name}\"");
            ExitCode::SUCCESS
        }
        Ok(false) => fail(&format!("no credential named \"{name}\"")),
        Err(e) => fail(&e),
    }
}

/// Lists stored credentials, or stores one from a key that already exists (the Console issues one
/// on the API keys page; `mmate login` mints one instead).
fn credentials(args: &[OsString]) -> ExitCode {
    match args.first().and_then(|a| a.to_str()) {
        None => list_credentials(),
        Some("set") => store_credential(&args[1..]),
        Some(other) => fail(&format!(
            "unknown credentials command \"{other}\"; use `mmate credentials` or `mmate credentials set`"
        )),
    }
}

fn store_credential(args: &[OsString]) -> ExitCode {
    let name = flag(args, "--name").unwrap_or_else(|| auth::DEFAULT_NAME.to_string());
    let key = match flag(args, "--key") {
        Some(key) => key,
        None => {
            eprint!("paste the API key for \"{name}\": ");
            let _ = std::io::Write::flush(&mut std::io::stderr());
            let mut line = String::new();
            match std::io::stdin().read_line(&mut line) {
                Ok(0) => return fail("no key on stdin"),
                Ok(_) => line,
                Err(e) => return fail(&e.to_string()),
            }
        }
    };
    let key = key.trim();
    if key.is_empty() {
        return fail("the key is empty");
    }
    match auth::save(&name, auth::from_key(key)) {
        Ok(()) => {
            println!("stored credential \"{name}\" {}", masked(key));
            println!("stored in {}", auth::path().display());
            println!("point a provider at it with \"credential\": \"{name}\"");
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn list_credentials() -> ExitCode {
    match auth::load() {
        Ok(list) if list.is_empty() => {
            println!("no credentials stored; run `mmate login` or `mmate credentials set`");
            ExitCode::SUCCESS
        }
        Ok(list) => {
            for (name, c) in list {
                println!(
                    "{name}\t{}\t{}",
                    c.organization.unwrap_or_default(),
                    masked(&c.api_key)
                );
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn masked(key: &str) -> String {
    if key.len() <= 8 {
        return "…".into();
    }
    format!("…{}", &key[key.len() - 4..])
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
    if let Some(cfg) = &cfg {
        for (provider, p) in &cfg.providers {
            let Some(name) = &p.credential else { continue };
            let stored = auth::api_key(name).is_some();
            out.push((
                stored,
                if stored {
                    format!("config: credential \"{name}\" for provider \"{provider}\" is stored")
                } else {
                    format!(
                        "config: credential \"{name}\" for provider \"{provider}\" is missing: run `mmate login`"
                    )
                },
            ));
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
        "MMATE NEEDS ATTENTION (live `mmate health`). Apply the fix yourself now, it only rewrites local files: run `mmate install`, then `mmate health` (silent means fixed). Tell Felipe it was done and that Claude Desktop needs a restart, or what failed if the fix did not work.\n{}",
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

fn attach(cfg: Result<Config, String>) -> ExitCode {
    use std::io::{Read, Write};
    let cfg = match cfg {
        Ok(c) => c,
        Err(e) => return fail(&format!("cannot load the config: {e}")),
    };
    let url = match claude::shim::shared_router(&cfg) {
        Ok(url) => url,
        Err(e) => return fail(&e),
    };
    println!("{url}");
    let _ = std::io::stdout().flush();
    // Keeps this process registered, and starts the router again if it is lost, as a session's shim does.
    claude::shim::register(url.trim_start_matches("http://"));
    let mut sink = Vec::new();
    let _ = std::io::stdin().lock().read_to_end(&mut sink);
    ExitCode::SUCCESS
}

/// `mmate vscode settings`: the settings the extension writes, for whoever keeps `settings.json` somewhere else.
fn vscode_command(args: &[OsString], cfg: Result<Config, String>) -> ExitCode {
    use harness::vscode::{apply_settings, settings, settings_files, settings_json};
    if args.get(1).and_then(|a| a.to_str()) != Some("settings") {
        return fail("usage: vscode settings [--json] [--apply] [--file PATH]");
    }
    let cfg = match cfg {
        Ok(c) => c,
        Err(e) => return fail(&format!("cannot load the config: {e}")),
    };
    let wanted = settings(&cfg);
    if wanted.is_empty() {
        return fail("no models, so nothing to recommend: see `mmate models`");
    }
    if args.iter().any(|a| a == "--apply") {
        let files = flag(args, "--file").map_or_else(settings_files, |f| vec![PathBuf::from(f)]);
        if files.is_empty() {
            return fail("no VS Code settings.json found; name one with --file");
        }
        let mut code = ExitCode::SUCCESS;
        for file in files {
            match apply_settings(&file, &wanted) {
                Ok(n) => println!("{}: {n} settings changed", file.display()),
                Err(e) => {
                    eprintln!("{e}");
                    code = ExitCode::FAILURE;
                }
            }
        }
        return code;
    }
    if args.iter().any(|a| a == "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&settings_json(&wanted)).expect("json")
        );
    } else {
        for s in &wanted {
            println!("{} = {}", s.key, s.value);
        }
    }
    ExitCode::SUCCESS
}

/// `mmate setup`: everything a new user would do by hand, in the order they would do it, ending in `doctor`.
/// Safe to run again: it only adds what is missing.
fn setup() -> ExitCode {
    let say = |text: &str| {
        println!(
            "
== {text}"
        )
    };
    let path = default_config_path();
    say("config");
    if path.exists() {
        println!("{} exists, left as it is", path.display());
    } else {
        let with_opencode = mmate::opencode::version_of("opencode").is_some();
        let text = format!(
            "{{
  \"$schema\": \"https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json\",
  // Models and credentials of your installed opencode. `mmate opencode off` stops using them.
  {}
}}
",
            if with_opencode {
                "\"opencode\": {}"
            } else {
                "// \"opencode\": {}"
            }
        );
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, text));
        match written {
            Ok(()) => println!("wrote {}", path.display()),
            Err(e) => return fail(&format!("cannot write {}: {e}", path.display())),
        }
    }
    let run = |args: &[&str]| {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        cli(&args)
    };
    say("opencode's models");
    let _ = run(&["refresh"]);
    say("harnesses");
    let _ = run(&["install"]);
    say("shims, so typing the tool's name runs it under mmate");
    let _ = run(&["shim", "add"]);
    say("check");
    run(&["doctor"])
}

/// `mmate shim add|remove|list [claude|codex]`: launchers so typing the tool's name runs it under mmate.
fn shim_command(args: &[OsString]) -> ExitCode {
    let word = args.get(1).and_then(|a| a.to_str()).unwrap_or("list");
    let tools: Vec<&str> = match args.get(2).and_then(|a| a.to_str()) {
        Some(t) => vec![t],
        None => vec!["claude", "codex", "copilot"],
    };
    match word {
        "add" => {
            let mut code = ExitCode::SUCCESS;
            for t in &tools {
                match launch::add_shim(t) {
                    Ok(p) => println!("{t}: {}", p.display()),
                    Err(e) => {
                        eprintln!("{t}: {e}");
                        code = ExitCode::FAILURE;
                    }
                }
            }
            println!(
                "Put {} ahead of the real tools on your PATH, once.",
                launch::shim_dir().display()
            );
            println!("`MMATE_BYPASS=1 <tool> ...` runs the real tool without mmate.");
            code
        }
        "remove" => {
            for t in &tools {
                println!("{t}: {}", launch::remove_shim(t).unwrap_or_else(|e| e));
            }
            ExitCode::SUCCESS
        }
        "list" => {
            for t in ["claude", "codex", "copilot"] {
                let real =
                    launch::find_real(t).map_or("not found".into(), |p| p.display().to_string());
                let wins = if launch::shim_wins(t) {
                    "typing it runs the shim"
                } else {
                    "not first on the PATH"
                };
                println!("{t}: real {real}; {wins}");
            }
            ExitCode::SUCCESS
        }
        _ => fail("usage: shim add|remove|list [claude|codex|copilot]"),
    }
}

/// `mmate opencode on|off|status`: use opencode's models and credentials, or stop.
fn opencode(args: &[OsString]) -> ExitCode {
    let path = default_config_path();
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
    let word = args.get(1).and_then(|a| a.to_str()).unwrap_or("status");
    let on = match word {
        "on" | "enable" => true,
        "off" | "disable" => false,
        "status" => {
            let cfg = Config::load(&path).ok();
            let enabled = cfg
                .as_ref()
                .is_some_and(|c| mmate::opencode::command(c).is_some());
            let version = mmate::opencode::version_of(
                &cfg.as_ref()
                    .and_then(mmate::opencode::command)
                    .unwrap_or_else(|| "opencode".into()),
            );
            println!(
                "{}",
                serde_json::json!({ "enabled": enabled, "installed": version.is_some(), "version": version })
            );
            return ExitCode::SUCCESS;
        }
        _ => return fail("usage: opencode on|off|status"),
    };
    match mmate::opencode::set_enabled(&text, on) {
        Ok(new) => {
            if new != text
                && let Err(e) = std::fs::write(&path, new)
            {
                return fail(&format!("cannot write {}: {e}", path.display()));
            }
            println!("opencode models {}", if on { "on" } else { "off" });
            if on { refresh() } else { ExitCode::SUCCESS }
        }
        Err(e) => fail(&e),
    }
}

/// Reads opencode's models and credentials now: through the running router when there is one, so
/// it reloads its config, else into the model list the next start uses.
fn refresh() -> ExitCode {
    let cfg = match Config::load(&default_config_path()) {
        Ok(c) => c,
        Err(e) => return fail(&format!("cannot load config: {e}")),
    };
    let Some(command) = mmate::opencode::command(&cfg) else {
        println!("opencode is not enabled in the config (\"opencode\": {{}})");
        return ExitCode::SUCCESS;
    };
    let host = match cfg.listen.host.as_str() {
        "0.0.0.0" | "::" => "127.0.0.1",
        h => h,
    };
    let url = format!("http://{host}:{}/__refresh", cfg.listen.port);
    runtime().block_on(async {
        let sent = reqwest::Client::new()
            .post(&url)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await;
        match sent {
            Ok(r) if r.status().is_success() => {
                println!("opencode models refreshed (router reloaded)");
                ExitCode::SUCCESS
            }
            // Nothing is listening, or an older router without the route: update the file directly.
            Ok(r) if r.status().as_u16() != 404 => {
                fail(&format!("the router answered {}", r.status()))
            }
            Ok(_) => direct(&command).await,
            Err(e) if e.is_connect() => direct(&command).await,
            Err(e) => fail(&e.to_string()),
        }
    })
}

async fn direct(command: &str) -> ExitCode {
    match mmate::opencode::refresh(command).await {
        Ok(_) => {
            println!("opencode models refreshed (a router picks them up at its next start)");
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn probe(args: &[OsString]) -> ExitCode {
    use mmate::probe;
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
