use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use mmate::config::{Config, default_audit_path, default_config_path, state_dir};
use mmate::harness::{self, Check, State, claude};
use mmate::{auth, launch, process, router};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;

// A closed pipe (`mmate logs | head -1`) ends the program quietly instead of with a panic.
macro_rules! println {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        if writeln!(std::io::stdout(), $($t)*).is_err() {
            std::process::exit(0)
        }
    }};
}

macro_rules! print {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        if write!(std::io::stdout(), $($t)*).is_err() {
            std::process::exit(0)
        }
    }};
}

/// The exit code of a usage error.
const USAGE: u8 = 2;

#[derive(Parser)]
#[command(
    name = "mmate",
    version,
    about = "Run Claude Code, Codex, Copilot CLI and VS Code on models from any provider, through a local router",
    after_help = "Exit codes: 0 ok, 1 failed or needs attention (status, doctor, check), 2 usage error, 78 mmate cannot start the harness, 127 the harness is not installed.\nRun 'mmate help <command>' for a command's options."
)]
struct Cli {
    /// The config file to use instead of the default one (MMATE_CONFIG does the same)
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Set up everything in one go: a config, Desktop's shim, the band, the VS Code extension and the shims
    Setup {
        /// Go ahead without asking
        #[arg(long)]
        yes: bool,
        /// Print the plan and change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Point harnesses at the router: desktop, plugin (the band), vscode, shims (default: all)
    Install(InstallArgs),
    /// Undo 'install' (default: all)
    Uninstall(UninstallArgs),
    /// Stored credentials: list, add, remove, or sign in to Anthropic Console
    Auth {
        #[command(subcommand)]
        command: Option<AuthCommand>,
    },
    /// Reload now what the router reads from elsewhere: opencode's models and each provider's model list
    Refresh {
        /// Print what was found as JSON
        #[arg(long)]
        json: bool,
    },
    /// Use opencode's models: on, off or status
    Opencode {
        #[arg(value_enum)]
        action: Option<OpencodeAction>,
        /// Print the status as JSON
        #[arg(long)]
        json: bool,
    },
    /// Print or apply the VS Code settings that point it at your models
    Vscode {
        #[command(subcommand)]
        command: VscodeCommand,
    },
    /// Run Claude Code under mmate; every argument goes to Claude Code
    #[command(disable_help_flag = true)]
    Claude {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "ARGS"
        )]
        args: Vec<OsString>,
    },
    /// Run Codex under mmate; every argument goes to Codex
    #[command(disable_help_flag = true)]
    Codex {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "ARGS"
        )]
        args: Vec<OsString>,
    },
    /// Run GitHub Copilot CLI under mmate; every argument goes to Copilot
    #[command(disable_help_flag = true)]
    Copilot {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "ARGS"
        )]
        args: Vec<OsString>,
    },
    /// Make sure the shared router runs and print its address (it stops 10 s after the last harness using it)
    Start,
    /// Stop the router this state folder started
    Stop,
    /// Stop the router, then start it again
    Restart,
    /// Run the router in the foreground
    Serve {
        /// Exit with the last session, and hand the port to a new binary (what the shim starts)
        #[arg(long, hide = true)]
        on_demand: bool,
        /// The listener a retiring router passes on
        #[arg(long, hide = true, num_args = 0..=1)]
        fd: Option<Option<String>>,
    },
    /// Show or choose where sessions' requests go: on (your models), native (the harness's own vendor), or off
    Mode {
        #[arg(value_enum)]
        route: Option<ModeArg>,
        /// Only this harness's sessions (default: every harness)
        #[arg(long, value_name = "NAME", value_parser = ["claude", "codex", "copilot"], conflicts_with = "session")]
        harness: Option<String>,
        /// Only this session (a Claude Code session id)
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Forget the choice, so the session (or the harness, or every harness) follows the default again
        #[arg(long, conflicts_with = "route")]
        clear: bool,
    },
    /// Start the router, print its address and stay registered until stdin closes (for editors)
    #[command(hide = true)]
    Attach,
    /// Is it working: requests per model, the route, and the problems the last 'mmate doctor' found
    Status {
        /// Print it as JSON (what the band reads)
        #[arg(long)]
        json: bool,
        /// The window of requests to count
        #[arg(long, value_name = "N", default_value_t = 60)]
        minutes: u64,
        /// Only this Claude Code session
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Also say where this Claude Code model goes
        #[arg(long, value_name = "MODEL")]
        model: Option<String>,
    },
    /// Check the setup and say how to fix what is wrong
    Doctor {
        /// Also send a one-token request to each model the config uses
        #[arg(long)]
        models: bool,
        /// Print nothing when everything is fine; exit 1 otherwise
        #[arg(long, conflicts_with = "json")]
        quiet: bool,
        /// Print the checks as JSON
        #[arg(long)]
        json: bool,
    },
    /// List your models, whether their key is there, and what Claude Code maps to them
    Models {
        /// Print them as JSON
        #[arg(long)]
        json: bool,
    },
    /// Send a one-token request to models: the ones named, the ones the config uses, or --all
    Check {
        #[arg(value_name = "MODEL")]
        models: Vec<String>,
        /// Print the results as JSON
        #[arg(long)]
        json: bool,
        /// Every model, from every source
        #[arg(long, conflicts_with = "models")]
        all: bool,
    },
    /// The last requests the router handled
    Logs {
        /// How many
        #[arg(short = 'n', value_name = "N", default_value_t = 20)]
        n: usize,
        /// Keep printing new requests as they come
        #[arg(short = 'f', long)]
        follow: bool,
        /// Print the audit lines as they are
        #[arg(long)]
        json: bool,
    },
    /// Save the requests sent to providers (on), stop (off), delete them (clear), or measure effort levels
    Debug {
        #[command(subcommand)]
        command: Option<DebugCommand>,
    },
}

/// How `mmate --help` groups the commands; a test checks every visible command is in it.
const GROUPS: [(&str, &[&str]); 4] = [
    (
        "Set up",
        &[
            "setup",
            "install",
            "uninstall",
            "auth",
            "opencode",
            "vscode",
        ],
    ),
    ("Run", &["claude", "codex", "copilot"]),
    (
        "Router",
        &["start", "stop", "restart", "serve", "mode", "refresh"],
    ),
    (
        "Inspect",
        &["status", "doctor", "models", "check", "logs", "debug"],
    ),
];

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Target {
    Desktop,
    Plugin,
    Vscode,
    Shims,
}

impl Target {
    fn name(self) -> &'static str {
        match self {
            Target::Desktop => "desktop",
            Target::Plugin => "plugin",
            Target::Vscode => "vscode",
            Target::Shims => "shims",
        }
    }
}

#[derive(Args)]
struct InstallArgs {
    #[arg(value_enum, value_name = "TARGET")]
    targets: Vec<Target>,
    /// desktop: replace this Claude Code binary instead of the ones in Claude Desktop's folder
    #[arg(long, value_name = "FILE")]
    binary: Option<PathBuf>,
    /// plugin: install the band from this checkout of mmate instead of GitHub
    #[arg(long, value_name = "DIR")]
    from: Option<PathBuf>,
    /// vscode: install this .vsix instead of the release's
    #[arg(long, value_name = "FILE")]
    vsix: Option<PathBuf>,
}

#[derive(Args)]
struct UninstallArgs {
    #[arg(value_enum, value_name = "TARGET")]
    targets: Vec<Target>,
    /// desktop: restore this Claude Code binary instead of the ones in Claude Desktop's folder
    #[arg(long, value_name = "FILE")]
    binary: Option<PathBuf>,
}

#[derive(Subcommand)]
enum AuthCommand {
    /// The stored credentials (names and organizations, not the keys)
    List,
    /// Store a key you already have: --key, or paste it on stdin
    Add {
        /// The name a provider uses for it: "auth": { "credential": "NAME" }
        name: String,
        /// The key (else it is read from stdin, which keeps it out of your shell history)
        #[arg(long)]
        key: Option<String>,
    },
    /// Forget a stored credential
    Remove {
        /// The name it was stored under
        name: String,
    },
    /// Sign in to Anthropic Console and store the API key it creates (for plain API use, billed to that account)
    Login {
        #[arg(value_enum)]
        service: Service,
        /// The credential's name
        #[arg(long, default_value = auth::DEFAULT_NAME)]
        name: String,
        /// Paste the code from the page instead of receiving it on a local port
        #[arg(long)]
        manual: bool,
        /// Print the address instead of opening a browser
        #[arg(long)]
        no_browser: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Service {
    Console,
}

#[derive(Clone, Copy, ValueEnum)]
enum OpencodeAction {
    On,
    Off,
    Status,
}

#[derive(Subcommand)]
enum VscodeCommand {
    /// The settings that point VS Code at your models: printed, or written into settings.json keeping its comments
    Settings {
        /// Print them as one JSON object, to merge into a settings.json
        #[arg(long, conflicts_with = "apply")]
        json: bool,
        /// Write them into VS Code's settings.json, keeping its comments
        #[arg(long)]
        apply: bool,
        /// The settings.json to write (default: VS Code's and VS Code Insiders')
        #[arg(long, value_name = "FILE", requires = "apply")]
        file: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    On,
    Native,
    Off,
}

#[derive(Subcommand)]
enum DebugCommand {
    /// Save every request sent to a provider (credentials left out) under the state folder's dumps/
    On,
    /// Stop saving requests; the saved ones stay until 'mmate debug clear'
    Off,
    /// Delete the saved requests
    Clear,
    /// Measure how each effort level changes the output, straight against the providers
    Effort(EffortArgs),
}

#[derive(Args)]
struct EffortArgs {
    /// A model to measure (default: all of yours)
    #[arg(long = "model", value_name = "MODEL")]
    models: Vec<String>,
    /// Claude Code's levels, `off`, or `-` for none (default: all of them)
    #[arg(long = "level", value_name = "LEVEL")]
    levels: Vec<String>,
    /// Requests per model and level
    #[arg(long, default_value_t = 3)]
    samples: usize,
    /// Requests at once
    #[arg(long, default_value_t = 4)]
    parallel: usize,
    /// The max_tokens of each request
    #[arg(long, default_value_t = 8000)]
    max_tokens: u64,
    /// The question to ask (default: a small counting puzzle)
    #[arg(long, value_name = "TEXT")]
    prompt: Option<String>,
    /// Read the question from a file
    #[arg(long, value_name = "FILE", conflicts_with = "prompt")]
    prompt_file: Option<PathBuf>,
}

/// The command line, with `mmate --help` grouped the way people look for a command.
fn cli_command() -> clap::Command {
    let command = Cli::command().bin_name("mmate");
    let mut groups = String::new();
    for (title, names) in GROUPS {
        groups += &format!("{title}:\n");
        for name in names {
            let about = command
                .find_subcommand(name)
                .and_then(|c| c.get_about())
                .map(|a| a.to_string())
                .unwrap_or_default();
            groups += &format!("  {name:<10} {about}\n");
        }
        groups += "\n";
    }
    command.help_template(format!(
        "{{about-with-newline}}\n{{usage-heading}} {{usage}}\n\n{groups}Options:\n{{options}}{{after-help}}"
    ))
}

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().collect();
    // A copy of mmate named `claude`, or with the original it replaced beside it, is Desktop's shim:
    // every argument is Claude Code's, except the router the shim starts from its own file when the
    // recorded binary is gone. Any other name (`mmate (1).exe`) is mmate.
    let installed_as_shim = std::env::current_exe().is_ok_and(|p| {
        matches!(
            p.file_name().and_then(|n| n.to_str()),
            Some("claude" | "claude.exe")
        ) || claude::shim::original_of(&p).is_file()
    });
    let serving = args.get(1).is_some_and(|a| a == "serve")
        && args.get(2).is_some_and(|a| a == "--on-demand");
    if installed_as_shim && !serving {
        claude::shim::run(args);
    }
    let cli = match cli_command()
        .try_get_matches_from(&args)
        .and_then(|m| Cli::from_arg_matches(&m))
    {
        Ok(cli) => cli,
        Err(e) => return usage_error(&e, &args),
    };
    if let Some(path) = &cli.config {
        // SAFETY: single-threaded at this point, before any runtime starts.
        unsafe { std::env::set_var("MMATE_CONFIG", path) };
    }
    let Some(command) = cli.command else {
        let _ = cli_command().print_help();
        return ExitCode::SUCCESS;
    };
    match run(command) {
        Ok(code) => code,
        Err(e) => fail(&e),
    }
}

/// Prints a parse error as one `mmate: ` line (two with the command's usage), and exits 2; help
/// and the version are printed as they are.
fn usage_error(e: &clap::Error, args: &[OsString]) -> ExitCode {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    match e.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            let _ = e.print();
            return ExitCode::SUCCESS;
        }
        ErrorKind::InvalidSubcommand => {
            let name = match e.get(ContextKind::InvalidSubcommand) {
                Some(ContextValue::String(s)) => s.clone(),
                _ => String::new(),
            };
            let suggestion = match e.get(ContextKind::SuggestedSubcommand) {
                Some(ContextValue::String(s)) => format!(" Did you mean \"{s}\"?"),
                Some(ContextValue::Strings(s)) if !s.is_empty() => {
                    format!(" Did you mean \"{}\"?", s[s.len() - 1])
                }
                _ => String::new(),
            };
            // `mmate auth bogus` points at `mmate auth --help`.
            let top = cli_command();
            let parent = args
                .iter()
                .skip(1)
                .filter_map(|a| a.to_str())
                .find(|a| *a != name && top.find_subcommand(a).is_some())
                .map(|a| format!(" {a}"))
                .unwrap_or_default();
            eprintln!("mmate: unknown command \"{name}\".{suggestion} Run 'mmate{parent} --help'.");
        }
        _ => {
            let text = e.render().to_string();
            let first = text.lines().next().unwrap_or_default();
            eprintln!("mmate: {}", first.trim_start_matches("error: "));
            if let Some(usage) = text.lines().find_map(|l| l.strip_prefix("Usage: ")) {
                eprintln!("mmate: usage: {usage}");
            }
        }
    }
    ExitCode::from(USAGE)
}

fn fail(message: &str) -> ExitCode {
    eprintln!("mmate: {message}");
    ExitCode::FAILURE
}

fn usage(message: &str) -> ExitCode {
    eprintln!("mmate: {message}");
    ExitCode::from(USAGE)
}

fn load() -> Result<Config, String> {
    let path = default_config_path();
    // opencode's model list comes first when there is none yet or an older mmate wrote it: the
    // config names those models, and no command could run (not even `start`) without them.
    if let Some(command) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| mmate::opencode::list_wanted(&text))
        && let Err(e) = runtime().block_on(mmate::opencode::refresh(&command))
    {
        eprintln!("mmate: opencode models: {e}");
    }
    Config::load(&path)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn run(command: Command) -> Result<ExitCode, String> {
    match command {
        Command::Setup { yes, dry_run } => setup(yes, dry_run),
        Command::Install(a) => {
            let code = install(&a.targets, a.binary, a.from, a.vsix, true)?;
            if (a.targets.is_empty() || a.targets.contains(&Target::Shims))
                && let Some(step) = path_step()
            {
                println!("{step}");
            }
            Ok(code)
        }
        Command::Uninstall(a) => install(&a.targets, a.binary, None, None, false),
        Command::Auth { command } => auth_command(command.unwrap_or(AuthCommand::List)),
        Command::Refresh { json } => refresh(json),
        Command::Opencode { action, json } => {
            opencode(action.unwrap_or(OpencodeAction::Status), json)
        }
        Command::Vscode {
            command: VscodeCommand::Settings { json, apply, file },
        } => vscode_settings(json, apply, file),
        Command::Claude { args } => run_claude(args),
        Command::Codex { args } => harness::codex::run(args),
        Command::Copilot { args } => harness::copilot::run(args),
        Command::Start => start(),
        Command::Stop => stop(),
        Command::Restart => match stop()? {
            code if code == ExitCode::SUCCESS => start(),
            code => Ok(code),
        },
        Command::Serve { on_demand, .. } => {
            let _ = process::exe_path();
            Ok(serve(on_demand))
        }
        Command::Mode {
            route,
            harness,
            session,
            clear,
        } => mode(route, harness, session, clear),
        Command::Attach => attach(),
        Command::Status {
            json,
            minutes,
            session,
            model,
        } => Ok(status(json, minutes, session, model)),
        Command::Doctor {
            models,
            quiet,
            json,
        } => doctor(models, quiet, json),
        Command::Models { json } => models(json),
        Command::Check { models, json, all } => check(models, json, all),
        Command::Logs { n, follow, json } => logs(n, follow, json),
        Command::Debug { command } => debug(command),
    }
}

/// Runs the router in the foreground. `--on-demand` (what the shim passes) exits once the last
/// session's registration closes and hands the listening socket to a new binary when this one is
/// replaced on disk; a successor is started with `--fd` to receive that socket.
fn serve(on_demand: bool) -> ExitCode {
    let cfg = match load() {
        Ok(c) => c,
        Err(e) => return fail(&e),
    };
    if on_demand && cfg.listen.port == 0 {
        return fail("the shared router needs a fixed \"listen\" port, not 0");
    }
    let host_port = format!("{}:{}", cfg.listen.host, cfg.listen.port);
    let args: Vec<OsString> = std::env::args_os().collect();
    runtime().block_on(async move {
        // The listener stays as a plain socket too: axum accepts on one handle and the supervisor
        // hands another to this router's successor. Both must be non-blocking for tokio.
        let owned = match process::take(&args) {
            Some(Ok(passed)) => passed,
            Some(Err(e)) => return fail(&format!("cannot take the passed listener: {e}")),
            None => match TcpListener::bind((cfg.listen.host.as_str(), cfg.listen.port)) {
                Ok(l) => l,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                    // Editors and sessions start a router when none answers, several at once: the one that
                    // binds first serves them all, and the others have nothing to do, which is not a failure.
                    if on_demand && claude::shim::router_pid(&host_port).is_some() {
                        return ExitCode::SUCCESS;
                    }
                    return fail(&format!(
                        "{host_port} is in use; a router may already run ('mmate status')"
                    ));
                }
                Err(e) => return fail(&format!("cannot listen on {host_port}: {e}")),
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
        // `mmate stop` stops the router recorded here, and only after it has said this pid itself.
        let pid = std::process::id().to_string();
        let _ =
            std::fs::create_dir_all(state_dir()).and_then(|()| std::fs::write(pid_file(), &pid));
        println!(
            "listening on http://{}",
            listener.local_addr().expect("local address")
        );
        let (router, state) = router::app(cfg);
        tokio::spawn(mmate::opencode::keep(state.clone()));
        tokio::spawn(mmate::discover::keep(state.clone()));
        mmate::mode::prune_sessions();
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
        // A successor has written its own pid by now.
        if std::fs::read_to_string(pid_file()).is_ok_and(|t| t.trim() == pid) {
            let _ = std::fs::remove_file(pid_file());
        }
        ExitCode::SUCCESS
    })
}

/// The pid of the router this state folder started.
fn pid_file() -> PathBuf {
    state_dir().join("router.pid")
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
    let ask = tokio::task::spawn_blocking(move || claude::shim::router_pid(&addr.to_string()));
    matches!(tokio::time::timeout(std::time::Duration::from_millis(1500), ask).await, Ok(Ok(Some(pid))) if pid != std::process::id())
}

fn run_claude(args: Vec<OsString>) -> ! {
    let real = launch::find_real("claude")
        .or_else(|| claude::shim::find_binaries().pop())
        .unwrap_or_else(|| {
            eprintln!("mmate: claude is not on the PATH (set MMATE_REAL_CLAUDE to its path)");
            std::process::exit(127)
        });
    if launch::bypassed("claude") {
        let mut plain = std::process::Command::new(&real);
        plain.args(&args);
        claude::shim::supervise(plain, &real)
    }
    let rest = match load() {
        Ok(cfg) => launch::claude_args(&cfg, mmate::mode::at_launch("claude"), args),
        // The shim stops with the reason.
        Err(_) => args,
    };
    claude::shim::launch(real, &"claude".into(), rest)
}

fn start() -> Result<ExitCode, String> {
    let url = claude::shim::shared_router(&load()?)?;
    println!("{url}");
    Ok(ExitCode::SUCCESS)
}

/// Stops the router this state folder started: the one whose pid `serve` recorded, once it has
/// said that pid itself on the config's port. Any other process is left alone.
fn stop() -> Result<ExitCode, String> {
    let cfg = load()?;
    let host_port = format!("{}:{}", cfg.listen.host, cfg.listen.port);
    let Some(running) = claude::shim::router_pid(&host_port) else {
        if std::net::TcpStream::connect(&host_port).is_ok() {
            return Err(claude::shim::port_taken(cfg.listen.port));
        }
        println!("no router runs on {host_port}");
        return Ok(ExitCode::SUCCESS);
    };
    let recorded = std::fs::read_to_string(pid_file())
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok());
    if recorded != Some(running) {
        return Err(format!(
            "the router on {host_port} (pid {running}) was not started from this state folder ({}); stop it where it was started",
            state_dir().display()
        ));
    }
    process::kill(running).map_err(|e| format!("cannot stop pid {running}: {e}"))?;
    let asked = std::time::Instant::now();
    while claude::shim::router_pid(&host_port) == Some(running) {
        if asked.elapsed() > std::time::Duration::from_secs(10) {
            return Err(format!("pid {running} is still running"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(pid_file());
    println!(
        "stopped the router on {host_port} (pid {running}); harnesses still running start it again when they need it"
    );
    Ok(ExitCode::SUCCESS)
}

/// For an editor: starts or finds the router, prints its address, and stays registered with it until this
/// command's input closes, which the editor ending does by itself. The router then drains by its own rule
/// (no registrations left), and nothing in the editor has to remember to clean up.
fn attach() -> Result<ExitCode, String> {
    use std::io::{Read, Write};
    let url = claude::shim::shared_router(&load()?)?;
    println!("{url}");
    let _ = std::io::stdout().flush();
    // Keeps this process registered, and starts the router again if it is lost, as a session's shim does.
    claude::shim::register(url.trim_start_matches("http://"));
    let mut sink = Vec::new();
    let _ = std::io::stdin().lock().read_to_end(&mut sink);
    Ok(ExitCode::SUCCESS)
}

/// The problems the last `doctor` found, and when: `status` shows them instead of checking again.
fn cache_file() -> PathBuf {
    state_dir().join("doctor.json")
}

fn read_cache() -> Option<(u64, Vec<String>)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(cache_file()).ok()?).ok()?;
    let problems = v["problems"]
        .as_array()?
        .iter()
        .filter_map(|p| p.as_str().map(String::from))
        .collect();
    Some((v["at"].as_u64()?, problems))
}

fn status(json: bool, minutes: u64, session: Option<String>, model: Option<String>) -> ExitCode {
    let loaded = load();
    let mut problems = vec![];
    if let Err(e) = &loaded {
        problems.push(format!("config: {e}"));
    }
    let cfg = loaded.ok();
    // Cheap enough to check every time; everything else is what the last `doctor` found.
    problems.extend(
        claude::desktop_checks()
            .into_iter()
            .filter(|c| c.state == State::Fail)
            .map(|c| c.text),
    );
    let cache = read_cache();
    for p in cache.iter().flat_map(|(_, p)| p) {
        if !problems.contains(p) {
            problems.push(p.clone());
        }
    }
    let path = cfg
        .as_ref()
        .and_then(|c| c.audit_path())
        .unwrap_or_else(default_audit_path);
    let (now, window) = (router::now_ms(), minutes.saturating_mul(60_000));
    let log = mmate::usage::recent(&path, now, window);
    let mut rows = mmate::usage::rows(&log, now, window, session.as_deref());
    let mode = mmate::mode::effective("claude", session.as_deref()).name();
    let route = cfg
        .as_ref()
        .zip(model)
        .map(|(cfg, model)| claude::route::explain(cfg, &model, session.as_deref()));
    let delegates: Value = cfg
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
    if json {
        let enabled = cfg
            .as_ref()
            .is_some_and(|c| c.sources.opencode.options().is_some());
        let opencode = json!({ "enabled": enabled, "installed": enabled || launch::on_path("opencode").is_some() });
        let unrouted: Vec<String> = claude::shim::unrouted()
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        // What a session started from this environment gets: MMATE_MODE wins over the saved route,
        // and MMATE_BYPASS or MMATE_MODE=off leave mmate out on purpose.
        let out = json!({ "ok": working, "mode": mode, "defaultMode": mmate::mode::effective("claude", None).name(), "launchMode": mmate::mode::at_launch("claude").name(), "bypass": launch::bypass_env(), "opencode": opencode, "windowMinutes": minutes, "problems": problems, "checkedAt": cache.as_ref().map(|c| c.0), "unrouted": unrouted, "route": route, "delegates": delegates, "totals": mmate::usage::split(&rows), "savedUsd": saved, "rows": rows });
        println!("{out}");
    } else {
        println!(
            "mmate: {}   route {mode}   last {minutes} min",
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
        match &cache {
            None => println!("The setup has not been checked yet: run 'mmate doctor'."),
            Some(_) if !problems.is_empty() => println!("Run 'mmate doctor' for the fix."),
            Some((at, _)) => println!(
                "Setup checked {} by 'mmate doctor'.",
                mmate::usage::ago(router::now_ms().saturating_sub(*at) / 1000)
            ),
        }
    }
    if working {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// What to say when there are no models yet.
fn no_models() -> String {
    format!(
        "no models yet: add one under \"models\" in {} (the file 'mmate setup' writes has an example), or use opencode's with 'mmate opencode on'",
        default_config_path().display()
    )
}

/// The config, its models and their keys: everything `doctor` checks without asking a harness.
fn config_checks(cfg: &Result<Config, String>) -> Vec<Check> {
    let cfg = match cfg {
        Ok(c) => c,
        Err(e) => return vec![Check::fail(format!("config: {e}"))],
    };
    let mut out = vec![Check::ok(format!(
        "config {}",
        default_config_path().display()
    ))];
    if cfg.models.is_empty() {
        out.push(Check::fail(no_models()));
        return out;
    }
    for (name, p) in cfg
        .providers
        .iter()
        .filter(|(n, _)| !n.starts_with("opencode:") && !n.starts_with("codex"))
    {
        let used = cfg.models.values().any(|m| &m.provider == name);
        if let Some(why) = mmate::discover::problem(name, p, used) {
            out.push(Check::fail(why));
        }
    }
    out.push(Check::ok(match cfg.models.len() {
        1 => "1 model".to_string(),
        n => format!("{n} models"),
    }));
    let used: std::collections::BTreeSet<&String> =
        cfg.models.values().map(|m| &m.provider).collect();
    for name in used {
        if let Some(why) = missing_key(cfg, name) {
            out.push(Check::fail(format!("provider {name}: {why}")));
        }
    }
    out
}

/// Why a provider has no key, as the router would say it. Never renews a login, so it starts no program.
fn missing_key(cfg: &Config, provider: &str) -> Option<String> {
    let p = cfg.providers.get(provider)?;
    mmate::upstream::missing_key(provider, p, &auth::env, &auth::stored_key)
}

/// Everything that can silently stop the setup from working, in one pass. The harnesses are asked in
/// parallel, since each check can start a program (`claude plugin list`, `code --list-extensions`).
fn doctor(with_models: bool, quiet: bool, json: bool) -> Result<ExitCode, String> {
    let loaded = load();
    let mut checks = config_checks(&loaded);
    let own = checks.len();
    let cfg = loaded.ok();
    let tools: Vec<Check> = std::thread::scope(|s| {
        let cfg = cfg.as_ref();
        let asks: Vec<_> = Target::value_variants()
            .iter()
            .map(|t| s.spawn(move || harness::named(t.name()).expect("a harness").doctor(cfg)))
            .collect();
        let others = [harness::codex::doctor(), harness::copilot::doctor()];
        asks.into_iter()
            .flat_map(|a| a.join().unwrap_or_default())
            .chain(others)
            .collect()
    });
    checks.extend(tools);
    // `status` checks Desktop's binaries itself, so they stay out of what it reads back.
    let problems: Vec<&str> = checks
        .iter()
        .filter(|c| c.state == State::Fail)
        .map(|c| c.text.as_str())
        .collect();
    let cache = json!({ "at": router::now_ms(), "problems": problems });
    let _ = std::fs::create_dir_all(state_dir())
        .and_then(|()| std::fs::write(cache_file(), cache.to_string()));
    checks.splice(own..own, claude::desktop_checks());
    let probes = match (&cfg, with_models) {
        (Some(cfg), true) => {
            let handles = pointed_at(cfg);
            probe(cfg.clone(), handles)?
        }
        _ => vec![],
    };
    let ok =
        checks.iter().all(|c| c.state != State::Fail) && probes.iter().all(|p| p["ok"] == true);
    if json {
        let state = |s: State| match s {
            State::Ok => "ok",
            State::Info => "info",
            State::Fail => "fail",
        };
        let lines: Vec<Value> = checks
            .iter()
            .map(|c| json!({ "state": state(c.state), "text": c.text }))
            .collect();
        println!("{}", json!({ "ok": ok, "checks": lines, "models": probes }));
    } else {
        for c in checks.iter().filter(|c| !quiet || c.state == State::Fail) {
            let prefix = match c.state {
                State::Ok => "ok  ",
                State::Info => "--  ",
                State::Fail => "FAIL",
            };
            println!("{prefix} {}", c.text);
        }
        print_probes(
            &probes
                .iter()
                .filter(|p| !quiet || p["ok"] != true)
                .cloned()
                .collect::<Vec<_>>(),
        );
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The models the config points at: the default, each harness's model, Claude Code's mapped models and
/// VS Code's roles. What `check` and `doctor --models` ask when no model is named.
fn pointed_at(cfg: &Config) -> Vec<String> {
    let t = &cfg.harnesses;
    let set: std::collections::BTreeSet<String> = cfg
        .default_for(None)
        .map(String::from)
        .into_iter()
        .chain(
            [&t.claude.model, &t.codex.model, &t.copilot.model]
                .into_iter()
                .flatten()
                .cloned(),
        )
        .chain(t.claude.models.values().cloned())
        .chain(harness::vscode::roles(cfg).into_values())
        .filter(|h| cfg.models.contains_key(h))
        .collect();
    set.into_iter().collect()
}

/// The reason in an error reply: the message of the usual error shapes, else the start of the body.
fn reason(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    let message = v["error"]["message"]
        .as_str()
        .or(v["error"].as_str())
        .or(v["message"].as_str())
        .map(String::from)
        .unwrap_or_else(|| body.trim().chars().take(200).collect());
    message.trim_start_matches("mmate: ").to_string()
}

/// Sends a one-token request to each model at once, through a throwaway router with this config.
fn probe(mut cfg: Config, handles: Vec<String>) -> Result<Vec<Value>, String> {
    cfg.listen.port = 0;
    cfg.audit_log = Some(String::new());
    runtime().block_on(async move {
        let (addr, _server) = router::spawn(cfg.clone())
            .await
            .map_err(|e| format!("cannot start a router to check with: {e}"))?;
        let client = reqwest::Client::new();
        let asks = handles.into_iter().map(|handle| {
            let client = client.clone();
            let provider = cfg.models[&handle].provider.clone();
            async move {
                let body = json!({ "model": handle, "max_tokens": 16, "messages": [{ "role": "user", "content": "say ok" }] });
                let started = std::time::Instant::now();
                let sent = client
                    .post(format!("http://{addr}/v1/messages"))
                    .header("anthropic-version", "2023-06-01")
                    .header("content-type", "application/json")
                    .timeout(std::time::Duration::from_secs(120))
                    .body(body.to_string())
                    .send()
                    .await;
                let (ok, status, error) = match sent {
                    Ok(r) => {
                        let status = r.status();
                        let text = r.text().await.unwrap_or_default();
                        let error = (!status.is_success()).then(|| format!("{status}: {}", reason(&text)));
                        (status.is_success(), status.as_u16().to_string(), error)
                    }
                    Err(e) => (false, String::new(), Some(e.to_string())),
                };
                let ms = started.elapsed().as_millis() as u64;
                json!({ "handle": handle, "provider": provider, "ok": ok, "status": status, "ms": ms, "error": error })
            }
        });
        Ok(futures_util::future::join_all(asks).await)
    })
}

fn print_probes(results: &[Value]) {
    let width = results
        .iter()
        .map(|r| r["handle"].as_str().unwrap_or("").len())
        .max()
        .unwrap_or(0);
    for r in results {
        let handle = r["handle"].as_str().unwrap_or("");
        if r["ok"] == true {
            println!("ok   {handle:<width$}  {}ms", r["ms"]);
        } else {
            println!(
                "FAIL {handle:<width$}  {}",
                r["error"].as_str().unwrap_or("failed")
            );
        }
    }
}

fn check(names: Vec<String>, json: bool, all: bool) -> Result<ExitCode, String> {
    let cfg = load()?;
    if cfg.models.is_empty() {
        if json {
            println!("[]");
        } else {
            println!("{}", no_models());
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut unknown = vec![];
    let handles: Vec<String> = if all {
        cfg.models.keys().cloned().collect()
    } else if names.is_empty() {
        pointed_at(&cfg)
    } else {
        let mut handles = vec![];
        for name in &names {
            match cfg.canonical(name) {
                Some(h) if !handles.iter().any(|x| x == h) => handles.push(h.to_string()),
                Some(_) => {}
                None => unknown.push(json!({ "handle": name, "provider": null, "ok": false, "status": "", "ms": 0, "error": cfg.no_model(name) })),
            }
        }
        handles
    };
    let mut results = probe(cfg.clone(), handles.clone())?;
    results.extend(unknown);
    if json {
        println!("{}", Value::Array(results.clone()));
    } else {
        print_probes(&results);
        print_translation(&cfg, &handles);
    }
    Ok(if results.iter().all(|r| r["ok"] == true) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// What the APIs of the checked models do with what Claude Code sends that they cannot take.
fn print_translation(cfg: &Config, handles: &[String]) {
    let mut shown = std::collections::BTreeSet::new();
    for h in handles {
        let Some(r) = cfg.resolve(h) else { continue };
        let (api, cache) = (r.provider.api, r.provider.cache_control);
        if !api.translated() || !shown.insert((format!("{api:?}"), cache)) {
            continue;
        }
        println!(
            "
On {api:?} providers, what Claude Code sends becomes:"
        );
        for (feature, what) in mmate::translate::features(api, cache) {
            println!("  {feature}: {what}");
        }
    }
}

/// Lines of cells, each column as wide as its widest cell.
fn columns(rows: &[Vec<String>]) -> String {
    let widths: Vec<usize> = (0..rows.first().map_or(0, Vec::len))
        .map(|i| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|r| {
            let line: Vec<String> = r
                .iter()
                .zip(&widths)
                .map(|(cell, w)| format!("{cell:<w$}"))
                .collect();
            line.join("  ").trim_end().to_string() + "\n"
        })
        .collect()
}

fn models(json: bool) -> Result<ExitCode, String> {
    let cfg = load()?;
    let providers: std::collections::BTreeSet<&String> =
        cfg.models.values().map(|m| &m.provider).collect();
    let keys: std::collections::BTreeMap<&String, bool> = providers
        .into_iter()
        .map(|p| (p, missing_key(&cfg, p).is_none()))
        .collect();
    let key = |m: &mmate::config::Model| if keys[&m.provider] { "ok" } else { "missing" };
    if json {
        let models: Vec<Value> = cfg
            .models
            .iter()
            .map(|(h, m)| json!({ "model": h, "name": m.display_name(), "provider": m.provider, "id": m.id, "context": m.context, "key": key(m) }))
            .collect();
        println!(
            "{}",
            json!({ "models": models, "claude": cfg.harnesses.claude.models })
        );
        return Ok(ExitCode::SUCCESS);
    }
    if cfg.models.is_empty() {
        println!("{}", no_models());
        return Ok(ExitCode::SUCCESS);
    }
    let mut rows = vec![
        ["MODEL", "PROVIDER", "ID", "CONTEXT", "KEY"]
            .map(String::from)
            .to_vec(),
    ];
    rows.extend(cfg.models.iter().map(|(h, m)| {
        vec![
            h.clone(),
            m.provider.clone(),
            m.id.clone(),
            m.context
                .map_or(format!("~{}", mmate::config::ASSUMED_CONTEXT), |c| {
                    c.to_string()
                }),
            key(m).into(),
        ]
    }));
    print!("{}", columns(&rows));
    if !cfg.harnesses.claude.models.is_empty() {
        println!("\nClaude Code:");
        for (from, to) in &cfg.harnesses.claude.models {
            println!("  {from} -> {to}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// One audit line as a row of the `logs` table.
fn log_row(line: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return line.to_string();
    };
    let at = v["at"].as_str().unwrap_or("");
    format!(
        "{:<8}  {:>6}  {:>7}  {:<34}  {:<14}  {}",
        at.get(11..19).unwrap_or(at),
        v["status"].as_u64().map_or("-".into(), |s| s.to_string()),
        v["totalMs"]
            .as_u64()
            .map_or("-".into(), |m| format!("{m}ms")),
        v["handle"].as_str().or(v["model"].as_str()).unwrap_or("-"),
        v["target"].as_str().unwrap_or("-"),
        v["error"]
            .as_str()
            .map(|e| e.chars().take(120).collect::<String>())
            .unwrap_or_default()
    )
    .trim_end()
    .to_string()
}

fn logs(n: usize, follow: bool, json: bool) -> Result<ExitCode, String> {
    use std::io::{Read, Seek};
    let path = load()
        .ok()
        .and_then(|c| c.audit_path())
        .unwrap_or_else(default_audit_path);
    // Taken first: a line written meanwhile is shown twice rather than missed.
    let mut read = std::fs::metadata(&path).map_or(0, |m| m.len());
    let mut seen = 0;
    let lines = match mmate::usage::tail(&path, |_| {
        seen += 1;
        seen >= n
    }) {
        Ok(lines) => lines,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !follow {
                println!("no requests logged yet ({})", path.display());
                return Ok(ExitCode::SUCCESS);
            }
            vec![]
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let show = |line: &str| {
        if json {
            println!("{line}");
        } else {
            println!("{}", log_row(line));
        }
    };
    if !json {
        println!(
            "{:<8}  {:>6}  {:>7}  {:<34}  {:<14}  ERROR",
            "TIME", "STATUS", "TOOK", "MODEL", "PROVIDER"
        );
    }
    // `-n 0` shows none: `tail` always gives the line it stopped at.
    for line in &lines[lines.len().saturating_sub(n)..] {
        show(line);
    }
    if !follow {
        return Ok(ExitCode::SUCCESS);
    }
    let mut partial = String::new();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let Ok(mut file) = std::fs::File::open(&path) else {
            continue;
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len < read {
            // Started over.
            read = 0;
            partial.clear();
        }
        let mut more = String::new();
        if file.seek(std::io::SeekFrom::Start(read)).is_ok()
            && file.read_to_string(&mut more).is_ok()
        {
            read += more.len() as u64;
            partial += &more;
            while let Some(end) = partial.find('\n') {
                let line: String = partial.drain(..=end).collect();
                show(line.trim_end());
            }
        }
    }
}

fn mode(
    route: Option<ModeArg>,
    harness: Option<String>,
    session: Option<String>,
    clear: bool,
) -> Result<ExitCode, String> {
    use mmate::mode::{self, Mode};
    let (harness, session) = (harness.as_deref(), session.as_deref());
    // What the choice applies to, in words.
    let scope = match (session, harness) {
        (Some(s), _) => format!("session {s}"),
        (None, Some(h)) => format!("every {h} session"),
        (None, None) => "every session".to_string(),
    };
    if clear {
        mode::set(None, harness, session)?;
        let now = mode::effective(harness.unwrap_or("claude"), None).name();
        println!("cleared the choice for {scope}; it follows the default ({now})");
        return Ok(ExitCode::SUCCESS);
    }
    let Some(route) = route else {
        println!(
            "{}",
            mode::effective(harness.unwrap_or("claude"), session).name()
        );
        return Ok(ExitCode::SUCCESS);
    };
    let m = match route {
        ModeArg::On => Mode::On,
        ModeArg::Native => Mode::Native,
        ModeArg::Off => Mode::Off,
    };
    mode::set(Some(m), harness, session)?;
    println!(
        "{} for {scope}{}",
        m.name(),
        if session.is_none() {
            " (a session or harness with its own choice keeps it)"
        } else {
            ""
        }
    );
    Ok(ExitCode::SUCCESS)
}

fn auth_command(command: AuthCommand) -> Result<ExitCode, String> {
    match command {
        AuthCommand::List => {
            let list = auth::load()?;
            if list.is_empty() {
                println!(
                    "no credentials stored; 'mmate auth add NAME' stores a key, 'mmate auth login console' signs in to Anthropic Console"
                );
                return Ok(ExitCode::SUCCESS);
            }
            let mut rows = vec![["NAME", "ORGANIZATION", "KEY"].map(String::from).to_vec()];
            rows.extend(list.into_iter().map(|(name, c)| {
                vec![name, c.organization.unwrap_or_default(), masked(&c.api_key)]
            }));
            print!("{}", columns(&rows));
        }
        AuthCommand::Add { name, key } => {
            let key = match key {
                Some(key) => key,
                None => {
                    eprint!("paste the API key for \"{name}\": ");
                    let _ = std::io::Write::flush(&mut std::io::stderr());
                    let mut line = String::new();
                    match std::io::stdin().read_line(&mut line) {
                        Ok(0) => return Err("no key on stdin".into()),
                        Ok(_) => line,
                        Err(e) => return Err(e.to_string()),
                    }
                }
            };
            let key = key.trim();
            if key.is_empty() {
                return Err("the key is empty".into());
            }
            // A header value carries no such character: it is a paste of more than the key.
            if !key.chars().all(|c| c.is_ascii_graphic()) {
                return Err(
                    "the key has a space or a non-ASCII character in it, which no API key has; paste the key alone".into(),
                );
            }
            auth::save(&name, auth::from_key(key))?;
            // What the last `doctor` found about keys is out of date now.
            let _ = std::fs::remove_file(cache_file());
            println!(
                "stored credential \"{name}\" {} in {}",
                masked(key),
                auth::path().display()
            );
            println!("point a provider at it with \"auth\": {{ \"credential\": \"{name}\" }}");
        }
        AuthCommand::Remove { name } => {
            if !auth::remove(&name)? {
                return Err(format!(
                    "no credential named \"{name}\"; 'mmate auth list' shows them"
                ));
            }
            println!("removed credential \"{name}\"");
        }
        AuthCommand::Login {
            service: Service::Console,
            name,
            manual,
            no_browser,
        } => {
            let done = runtime().block_on(auth::login(&name, manual, !no_browser))?;
            let _ = std::fs::remove_file(cache_file());
            println!(
                "signed in: credential \"{}\"{} stored in {}",
                done.name,
                done.organization
                    .map(|o| format!(" ({o})"))
                    .unwrap_or_default(),
                auth::path().display()
            );
            println!(
                "point a provider at it with \"auth\": {{ \"credential\": \"{}\" }}",
                done.name
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The last four characters of a key, when it is long enough to keep the rest hidden.
fn masked(key: &str) -> String {
    let n = key.chars().count();
    if n <= 8 {
        return "…".into();
    }
    format!("…{}", key.chars().skip(n - 4).collect::<String>())
}

/// `mmate vscode settings`: the settings the extension writes, for whoever keeps `settings.json` somewhere else.
fn vscode_settings(json: bool, apply: bool, file: Option<PathBuf>) -> Result<ExitCode, String> {
    use harness::vscode::{apply_settings, settings, settings_files, settings_json};
    let cfg = load()?;
    let wanted = settings(&cfg);
    if wanted.is_empty() {
        return Err(format!("{}, so there is nothing to recommend", no_models()));
    }
    if apply {
        let files = file.map_or_else(settings_files, |f| vec![f]);
        if files.is_empty() {
            return Err("no VS Code settings.json found; name one with --file".into());
        }
        let mut code = ExitCode::SUCCESS;
        for file in files {
            match apply_settings(&file, &wanted) {
                Ok(n) => println!("{}: {n} settings changed", file.display()),
                Err(e) => code = fail(&e),
            }
        }
        return Ok(code);
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&settings_json(&wanted)).expect("json")
        );
    } else {
        for s in &wanted {
            println!("{} = {}", s.key, s.value);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `install` and `uninstall`: each target named (all when none is), with the stand-in its path flag names.
fn install(
    targets: &[Target],
    binary: Option<PathBuf>,
    from: Option<PathBuf>,
    vsix: Option<PathBuf>,
    installing: bool,
) -> Result<ExitCode, String> {
    let verb = if installing { "install" } else { "uninstall" };
    for (flag, path, target) in [
        ("--binary", &binary, Target::Desktop),
        ("--from", &from, Target::Plugin),
        ("--vsix", &vsix, Target::Vscode),
    ] {
        if path.is_some() && !targets.contains(&target) {
            return Ok(usage(&format!(
                "{flag} is for 'mmate {verb} {}' only: name {} too",
                target.name(),
                target.name()
            )));
        }
    }
    let targets = if targets.is_empty() {
        Target::value_variants().to_vec()
    } else {
        targets.to_vec()
    };
    // The editor extension and the shims start this very file, not whatever name the PATH gives it.
    // A stand-in Desktop binary is a test of this file: what the real setup runs stays recorded.
    if installing && binary.is_none() {
        let _ = claude::shim::record_bin();
    }
    // What it found is out of date now.
    let _ = std::fs::remove_file(cache_file());
    let mut code = ExitCode::SUCCESS;
    for t in targets {
        let path = match t {
            Target::Desktop => binary.as_deref(),
            Target::Plugin => from.as_deref(),
            Target::Vscode => vsix.as_deref(),
            Target::Shims => None,
        };
        let h = harness::named(t.name()).expect("every target is a harness");
        let outcomes = if installing {
            h.install(path)
        } else {
            h.uninstall(path)
        };
        for o in outcomes {
            match o.result {
                Ok(done) => println!("{}: {}: {done}", t.name(), o.target),
                Err(e) => code = fail(&format!("{}: {}: {e}", t.name(), o.target)),
            }
        }
    }
    Ok(code)
}

/// The config `setup` writes: opencode's models when it is installed, and one example model to uncomment.
fn starter_config(with_opencode: bool) -> String {
    format!(
        r#"{{
  "$schema": "https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json",
  // Models and credentials of your installed opencode. 'mmate opencode off' stops using them.
  "sources": {{ "opencode": {with_opencode} }},
  // Your own models. To use this example, store OpenRouter's key with 'mmate auth add openrouter',
  // uncomment the lines below, then run 'mmate check'.
  // "providers": {{
  //   "openrouter": {{ "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": {{ "credential": "openrouter" }} }}
  // }},
  // "models": {{
  //   "big": {{ "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5", "context": 200000 }}
  // }},
  // "defaultModel": "big"
}}
"#
    )
}

/// The command for the shell this runs in that puts the shims first on the PATH, while none is.
fn path_step() -> Option<String> {
    (launch::shim_dir().is_dir() && !launch::SHIM_TOOLS.into_iter().any(launch::shim_wins)).then(
        || {
            format!(
                "put the shims first on your PATH, so plain `claude` runs under mmate: {}",
                launch::path_command(&launch::shim_dir())
            )
        },
    )
}

/// `mmate setup`: what a new user would do by hand, shown first, then done once asked to. Safe to
/// run again: it only does what is missing.
fn setup(yes: bool, dry_run: bool) -> Result<ExitCode, String> {
    use std::io::IsTerminal;
    let path = default_config_path();
    let with_opencode = mmate::opencode::version_of("opencode").is_some();
    let desktop: Vec<PathBuf> = claude::shim::find_binaries()
        .into_iter()
        .filter(|b| !claude::shim::routes(b))
        .collect();
    let plugin = matches!(harness::plugin::installed(), Some(Ok(false)));
    let editors: Vec<&str> = harness::vscode::extension_in()
        .into_iter()
        .filter(|(_, has)| !has)
        .map(|(name, _)| name)
        .collect();
    let shims = launch::missing_shims();

    let mut plan = vec![];
    if !path.exists() {
        plan.push(format!(
            "write the config {} with an example model{}",
            path.display(),
            if with_opencode {
                ", using opencode's models"
            } else {
                ""
            }
        ));
    }
    for b in &desktop {
        plan.push(format!(
            "replace Claude Desktop's Claude Code with the shim: {}",
            b.display()
        ));
    }
    if plugin {
        plan.push("install the band (Claude Code plugin) with 'claude plugin install'".into());
    }
    if !editors.is_empty() {
        plan.push(format!(
            "install the VS Code extension into {}",
            editors.join(", ")
        ));
    }
    if !shims.is_empty() {
        plan.push(format!(
            "write shims for {} in {}",
            shims.join(", "),
            launch::shim_dir().display()
        ));
    }
    if plan.is_empty() {
        println!("Nothing to set up: everything is in place.");
    } else {
        println!("mmate setup will:");
        for step in &plan {
            println!("  - {step}");
        }
        if dry_run {
            return Ok(ExitCode::SUCCESS);
        }
        if !yes {
            if !std::io::stdin().is_terminal() {
                return Ok(usage(
                    "setup asks before it changes anything; run 'mmate setup --yes' to go ahead",
                ));
            }
            print!("Go ahead? [y/N] ");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                println!("Nothing changed.");
                return Ok(ExitCode::FAILURE);
            }
        }
    }

    let mut code = ExitCode::SUCCESS;
    if !path.exists() {
        path.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, starter_config(with_opencode)))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        println!("config: {}: written", path.display());
    }
    let mut targets = vec![];
    if !desktop.is_empty() {
        targets.push(Target::Desktop);
    }
    if plugin {
        targets.push(Target::Plugin);
    }
    if !editors.is_empty() {
        targets.push(Target::Vscode);
    }
    if !shims.is_empty() {
        targets.push(Target::Shims);
    }
    if !targets.is_empty() && install(&targets, None, None, None, true)? != ExitCode::SUCCESS {
        code = ExitCode::FAILURE;
    }
    if with_opencode && refresh(false).is_err() {
        code = ExitCode::FAILURE;
    }

    let cfg = load().ok();
    let mut next = vec![];
    if cfg.as_ref().is_none_or(|c| c.models.is_empty()) {
        next.push("store your provider's key: mmate auth add openrouter".to_string());
        next.push(format!(
            "add a model: uncomment the example in {}",
            path.display()
        ));
    }
    next.push("check your models: mmate check".into());
    next.push("start a harness on them: mmate claude, mmate codex or mmate copilot".into());
    next.extend(path_step());
    println!("\nNext:");
    for (i, step) in next.iter().enumerate() {
        println!("  {}. {step}", i + 1);
    }
    Ok(code)
}

/// `mmate opencode on|off|status|refresh`.
fn opencode(action: OpencodeAction, json: bool) -> Result<ExitCode, String> {
    let path = default_config_path();
    let on = match action {
        OpencodeAction::On => true,
        OpencodeAction::Off => false,
        OpencodeAction::Status => {
            let cfg = Config::load(&path).ok();
            let command = cfg.as_ref().and_then(mmate::opencode::command);
            let enabled = command.is_some();
            let version =
                mmate::opencode::version_of(&command.unwrap_or_else(|| "opencode".into()));
            if json {
                println!(
                    "{}",
                    json!({ "enabled": enabled, "installed": version.is_some(), "version": version })
                );
            } else {
                println!(
                    "{}",
                    match (enabled, version) {
                        (true, Some(v)) => format!(
                            "on: the models of opencode {v} are under opencode/ ('mmate opencode off' stops using them)"
                        ),
                        (true, None) =>
                            "on, but opencode is not on the PATH, so it adds no models".to_string(),
                        (false, Some(v)) => format!(
                            "off: opencode {v} is installed; 'mmate opencode on' uses its models"
                        ),
                        (false, None) => "off: opencode is not installed".to_string(),
                    }
                );
            }
            return Ok(ExitCode::SUCCESS);
        }
    };
    // Only a missing file starts empty: one that cannot be read must not be written over.
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let new = mmate::opencode::set_enabled(&text, on)?;
    let _ = std::fs::remove_file(cache_file());
    if new != text {
        std::fs::write(&path, new).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    println!("opencode's models are {}", if on { "on" } else { "off" });
    if on {
        refresh(false)
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

/// Reads opencode's models and each provider's model list now: through the running router when there
/// is one, so it reloads its config, else into the files the next start uses.
fn refresh(json: bool) -> Result<ExitCode, String> {
    let cfg = load()?;
    let url = format!("http://{}:{}/__refresh", cfg.listen.host, cfg.listen.port);
    let report = |answer: Value, through_router: bool| {
        if json {
            println!("{answer}");
        } else {
            if answer["opencode"] == true {
                println!("opencode's models reloaded");
            }
            for p in answer["providers"].as_array().into_iter().flatten() {
                match p["error"].as_str() {
                    Some(e) => println!(
                        "provider {}: {e} ({} models from the last list)",
                        p["provider"].as_str().unwrap_or("?"),
                        p["models"]
                    ),
                    None => println!(
                        "provider {}: {} models",
                        p["provider"].as_str().unwrap_or("?"),
                        p["models"]
                    ),
                }
            }
            if !through_router {
                println!("(no router is running: it reads these files at its next start)");
            }
        }
        if answer["providers"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|p| !p["error"].is_null())
        {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    };
    runtime().block_on(async {
        let sent = reqwest::Client::new()
            .post(&url)
            .timeout(std::time::Duration::from_secs(180))
            .send()
            .await;
        let direct = || async {
            let opencode = match mmate::opencode::command(&cfg) {
                Some(command) => {
                    mmate::opencode::refresh(&command).await?;
                    true
                }
                None => false,
            };
            // Reloaded from the files, so a provider added since the router started is included.
            let cfg = load()?;
            let providers: Vec<Value> = mmate::discover::refresh(&cfg, true)
                .await
                .iter()
                .map(|o| o.to_json())
                .collect();
            Ok::<_, String>(report(
                json!({ "ok": true, "opencode": opencode, "providers": providers }),
                false,
            ))
        };
        match sent {
            Ok(r) if r.status().is_success() => {
                let answer: Value =
                    serde_json::from_slice(&r.bytes().await.map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                Ok(report(answer, true))
            }
            // Nothing is listening, or an older router without the route: update the files directly.
            Ok(r) if r.status().as_u16() != 404 => {
                Err(format!("the router answered {}", r.status()))
            }
            Ok(_) => direct().await,
            Err(e) if e.is_connect() => direct().await,
            Err(e) => Err(e.to_string()),
        }
    })
}

/// `debug on|off|clear|effort`, or where dumps are with no argument. Dumps are a marker file the
/// router checks on every request, so no restart.
fn debug(command: Option<DebugCommand>) -> Result<ExitCode, String> {
    let cfg = load()?;
    let dir = router::debug_dir(&cfg);
    let marker = dir.join("debug");
    let dumps = dir.join("dumps");
    match command {
        Some(DebugCommand::On) => {
            std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::write(&marker, b"\n"))
                .map_err(|e| format!("{}: {e}", marker.display()))?;
            println!(
                "debug on: requests sent to providers are saved (credentials left out, but the whole conversation is in them) under {}",
                dumps.display()
            );
        }
        Some(DebugCommand::Off) => {
            let _ = std::fs::remove_file(&marker);
            println!(
                "debug off: no more requests are saved; 'mmate debug clear' deletes the ones in {}",
                dumps.display()
            );
        }
        Some(DebugCommand::Clear) => {
            match std::fs::remove_dir_all(&dumps) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", dumps.display())),
            }
            println!("deleted the saved requests in {}", dumps.display());
        }
        Some(DebugCommand::Effort(a)) => return effort(&cfg, a),
        None => {
            println!(
                "debug {}",
                if marker.exists() {
                    "on"
                } else {
                    "off ('mmate debug on' starts it)"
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
    Ok(ExitCode::SUCCESS)
}

fn effort(cfg: &Config, a: EffortArgs) -> Result<ExitCode, String> {
    use mmate::probe;
    let mut models = vec![];
    for m in a.models {
        models.push(
            cfg.canonical(&m)
                .ok_or_else(|| cfg.no_model(&m))?
                .to_string(),
        );
    }
    if models.is_empty() {
        models = cfg.models.keys().cloned().collect();
    }
    let prompt = match (a.prompt_file, a.prompt) {
        (Some(f), _) => std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?,
        (None, Some(p)) => p,
        (None, None) => probe::DEFAULT_PROMPT.to_string(),
    };
    let levels = if a.levels.is_empty() {
        ["-", "off", "low", "medium", "high", "xhigh", "max"]
            .map(String::from)
            .to_vec()
    } else {
        a.levels
    };
    let args = probe::EffortArgs {
        models,
        levels,
        samples: a.samples,
        parallel: a.parallel,
        max_tokens: a.max_tokens,
        prompt,
    };
    println!("levels are Claude Code's; `->` is what the model gets; `-` leaves the effort out");
    runtime().block_on(probe::effort(cfg, args, |row| println!("{}", row.line())))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_is_consistent_and_help_lists_every_command_once() {
        cli_command().debug_assert();
        let command = Cli::command();
        let grouped: Vec<&str> = GROUPS
            .iter()
            .flat_map(|(_, names)| names.iter().copied())
            .collect();
        for sub in command.get_subcommands().filter(|c| !c.is_hide_set()) {
            let name = sub.get_name();
            assert_eq!(
                grouped.iter().filter(|g| **g == name).count(),
                1,
                "{name} is not in exactly one group of the help"
            );
        }
        for name in &grouped {
            assert!(command.find_subcommand(name).is_some(), "{name}");
        }
    }

    #[test]
    fn the_example_model_of_a_new_config_works_once_uncommented() {
        // Hermetic: the Codex login of whoever runs the test adds no models.
        let text = starter_config(false).replace(
            "\"sources\": { \"opencode\": false },",
            "\"sources\": { \"opencode\": false, \"codex\": false },",
        );
        assert!(Config::parse(&text).is_ok_and(|c| c.models.is_empty()));
        // The example's lines, not the comments that explain it.
        let uncommented: String = text
            .lines()
            .map(|l| match l.trim_start().strip_prefix("// ") {
                Some(rest) if rest.starts_with(['"', ' ', '}']) => format!("  {rest}"),
                _ => l.to_string(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let cfg = Config::parse(&uncommented).unwrap_or_else(|e| panic!("{e}\n{uncommented}"));
        assert_eq!(cfg.default_for(None), Some("big"));
        assert_eq!(
            cfg.providers["openrouter"].auth.credential.as_deref(),
            Some("openrouter")
        );
    }

    #[test]
    fn a_reason_is_the_message_of_the_error_reply() {
        assert_eq!(
            reason(
                r#"{"type":"error","error":{"type":"api_error","message":"mmate: NOPE is not set"}}"#
            ),
            "NOPE is not set"
        );
        assert_eq!(reason(r#"{"error":"bad key"}"#), "bad key");
        assert_eq!(reason("Bad Gateway\n"), "Bad Gateway");
    }

    #[test]
    fn a_masked_key_shows_its_last_four_characters_whatever_they_are() {
        assert_eq!(masked("sk-or-v1-abcdef"), "…cdef");
        assert_eq!(masked("short"), "…");
        assert_eq!(masked("ключ-ключ-ключ"), "…ключ");
    }
}
