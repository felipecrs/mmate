use modmate::config::{Config, default_audit_path, default_config_path};
use modmate::harness::{self, claude};
use modmate::router;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "modmate <command> [--config path]

  serve              run the router in the foreground
  status             is `serve` running on the configured port
  models             print the configured models and what each harness maps to them
  check              send a 1-token request to every configured model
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
  install-agent      re-install by itself after Claude Desktop updates (LaunchAgent)
  uninstall-agent    remove that LaunchAgent";

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    let installed_as_shim = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n != "modmate"))
        .unwrap_or(false);

    if installed_as_shim {
        if args.get(1).is_some_and(|a| a == "--modmate-hook") {
            claude::classifier::run_hook();
        }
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

fn serve() -> ExitCode {
    let cfg = match Config::load(&default_config_path()) {
        Ok(c) => c,
        Err(e) => return fail(&format!("cannot load config: {e}")),
    };
    runtime().block_on(async {
        match router::spawn(cfg).await {
            Ok((addr, handle)) => {
                println!("listening on http://{addr}");
                let _ = handle.await;
                ExitCode::SUCCESS
            }
            Err(e) => fail(&format!("cannot listen: {e}")),
        }
    })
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
        "serve" => serve(),
        "status" => status(),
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
            Ok(cfg) => check(cfg),
            Err(e) => fail(&e),
        },
        "mode" => mode(args),
        "doctor" => doctor(),
        "probe" => probe(args),
        "install-agent" => agent(true),
        "uninstall-agent" => agent(false),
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

fn status() -> ExitCode {
    let Ok(cfg) = Config::load(&default_config_path()) else {
        return fail("cannot load config");
    };
    let url = format!("http://{}:{}/__healthz", cfg.listen.host, cfg.listen.port);
    runtime().block_on(async {
        match reqwest::get(&url).await {
            Ok(res) => {
                println!("running: {}", res.text().await.unwrap_or_default());
                ExitCode::SUCCESS
            }
            Err(_) => {
                println!("not running (sessions run their own router; this is only for `serve`)");
                ExitCode::FAILURE
            }
        }
    })
}

fn check(mut cfg: Config) -> ExitCode {
    cfg.listen.port = 0;
    cfg.audit_log = Some(String::new());
    runtime().block_on(async {
        let (addr, _server) = match router::spawn(cfg.clone()).await {
            Ok(s) => s,
            Err(e) => return fail(&format!("cannot listen: {e}")),
        };
        let client = reqwest::Client::new();
        let mut failed = false;
        for (handle, m) in &cfg.models {
            let body = serde_json::json!({ "model": handle, "max_tokens": 16, "messages": [{ "role": "user", "content": "say ok" }] });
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
            failed |= !ok;
            println!("{} {status} {} {}", if ok { "ok  " } else { "FAIL" }, m.provider, handle);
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

/// Everything that can silently stop the setup from working, in one pass.
fn doctor() -> ExitCode {
    let mut bad = false;
    let mut say = |ok: bool, text: String| {
        bad |= !ok;
        println!("{} {text}", if ok { "ok  " } else { "FAIL" });
    };
    let cfg = match Config::load(&default_config_path()) {
        Ok(c) => {
            say(true, format!("config {}", default_config_path().display()));
            Some(c)
        }
        Err(e) => {
            say(false, format!("config: {e}"));
            None
        }
    };
    for h in harness::all() {
        for c in h.doctor(cfg.as_ref()) {
            say(c.ok, format!("{}: {}", h.name(), c.text));
        }
    }
    if let Some(cfg) = &cfg
        && check(cfg.clone()) != ExitCode::SUCCESS
    {
        bad = true;
    }
    if bad {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

const AGENT_LABEL: &str = "com.felipecrs.modmate";

fn agent(install: bool) -> ExitCode {
    let plist = modmate::config::home().join(format!("Library/LaunchAgents/{AGENT_LABEL}.plist"));
    if !install {
        let _ = std::fs::remove_file(&plist);
        println!(
            "removed {}\nunload it with: launchctl bootout gui/$(id -u)/{AGENT_LABEL}",
            plist.display()
        );
        return ExitCode::SUCCESS;
    }
    let Ok(exe) = std::env::current_exe() else {
        return fail("cannot find my own path");
    };
    let watched = modmate::config::home().join("Library/Application Support/Claude/claude-code");
    let text = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>{AGENT_LABEL}</string>\n<key>ProgramArguments</key><array><string>{}</string><string>install-shim</string></array>\n<key>WatchPaths</key><array><string>{}</string></array>\n<key>ThrottleInterval</key><integer>30</integer>\n</dict></plist>\n",
        exe.display(),
        watched.display()
    );
    if let Err(e) = std::fs::write(&plist, text) {
        return fail(&format!("{}: {e}", plist.display()));
    }
    println!(
        "wrote {}\nactivate it with: launchctl bootstrap gui/$(id -u) {}",
        plist.display(),
        plist.display()
    );
    ExitCode::SUCCESS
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
