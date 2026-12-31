use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use mmate::config::{Config, default_audit_path, default_config_path, state_dir};
use mmate::harness::{self, Check, State, claude};
use mmate::{auth, keychain, launch, mcp, process, router};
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

mod inspect;
mod manage;
#[cfg(test)]
mod testkit;
mod tui;
use inspect::*;
use manage::*;

/// The exit code of a usage error.
const USAGE: u8 = 2;
/// The exit code of a launch mmate cannot start.
const CANNOT_START: u8 = 78;

#[derive(Parser)]
#[command(
    name = "mmate",
    version,
    about = "Run Claude Code, Codex, Copilot CLI, Antigravity CLI and VS Code on models from any provider, through a local router",
    after_help = "Run mmate with no command, in a terminal, for the dashboard: sessions, models, requests, routes.\nExit codes: 0 ok, 1 failed or needs attention (status, doctor, check), 2 usage error, 78 mmate cannot start the harness, 127 the harness is not installed.\nRun 'mmate help <command>' for a command's options."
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
    /// Point harnesses at the router: desktop, plugin (the band), vscode, claude-vscode, shims, antigravity (default: all)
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
    /// Run Claude Code on one of your `profiles`, or list them; arguments after the name go to Claude Code
    #[command(
        disable_help_flag = true,
        override_usage = "mmate run [PROFILE [ARGS]...]"
    )]
    Run {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "PROFILE [ARGS]"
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
    /// Run Antigravity CLI under mmate; every argument goes to agy
    #[command(disable_help_flag = true)]
    Agy {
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
        #[arg(long, value_name = "NAME", value_parser = ["claude", "codex", "copilot", "agy"], conflicts_with = "session")]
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
    /// Serve the Antigravity tools over the Model Context Protocol on stdin and stdout (for harnesses)
    #[command(hide = true)]
    Mcp,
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
        /// Print only what is wrong or throttled; exit 1 when something is wrong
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
    /// Find what is odd about a model: a battery of small requests, and the config that fixes each finding
    Probe {
        #[arg(value_name = "MODEL")]
        models: Vec<String>,
        /// Print the findings as JSON
        #[arg(long)]
        json: bool,
        /// Leave out the checks that send a lot of text or take long
        #[arg(long)]
        quick: bool,
        /// The largest prompt to try, in tokens: 2,000 up to 128,000, and never above the `context` of the model
        #[arg(long, value_name = "TOKENS", default_value_t = 32000)]
        context: u64,
    },
    /// Run the probe through each API a gateway serves a model with, and compare them in one table
    Compare {
        /// The model, as the config names it: through its own API first
        #[arg(value_name = "MODEL")]
        model: String,
        /// Another API of the gateway and where it is served: `messages=https://host/api`. Repeat for each
        #[arg(long = "with", value_name = "API=BASEURL", required = true)]
        with: Vec<String>,
        /// Leave out the checks that send a lot of text or take long
        #[arg(long)]
        quick: bool,
        /// The largest prompt to try, in tokens
        #[arg(long, value_name = "TOKENS", default_value_t = 32000)]
        context: u64,
        /// Also ask each effort level of the model this many times per API and show what it wrote and thought
        /// (a counting puzzle, up to 8000 tokens a request)
        #[arg(long, value_name = "SAMPLES")]
        effort: Option<usize>,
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
    /// Save the requests sent to providers (on), stop (off), delete them (clear), replay them, or measure effort levels and judges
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
    ("Run", &["claude", "run", "codex", "copilot", "agy"]),
    (
        "Router",
        &["start", "stop", "restart", "serve", "mode", "refresh"],
    ),
    (
        "Inspect",
        &[
            "status", "doctor", "models", "check", "probe", "compare", "logs", "debug",
        ],
    ),
];

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Target {
    Desktop,
    Plugin,
    Vscode,
    ClaudeVscode,
    Shims,
    Antigravity,
}

impl Target {
    fn name(self) -> &'static str {
        match self {
            Target::Desktop => "desktop",
            Target::ClaudeVscode => "claude-vscode",
            Target::Plugin => "plugin",
            Target::Vscode => "vscode",
            Target::Shims => "shims",
            Target::Antigravity => "antigravity",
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
    /// claude-vscode: the VS Code extensions folder to use instead of the usual ones
    #[arg(long, value_name = "DIR")]
    extensions_dir: Option<PathBuf>,
}

#[derive(Args)]
struct UninstallArgs {
    #[arg(value_enum, value_name = "TARGET")]
    targets: Vec<Target>,
    /// desktop: restore this Claude Code binary instead of the ones in Claude Desktop's folder
    #[arg(long, value_name = "FILE")]
    binary: Option<PathBuf>,
    /// claude-vscode: the VS Code extensions folder to restore instead of the usual ones
    #[arg(long, value_name = "DIR")]
    extensions_dir: Option<PathBuf>,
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
    /// Whether stored keys are kept in the OS keychain, as they are by default where there is one
    Keychain {
        #[arg(value_enum)]
        action: Option<OnOff>,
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
enum OnOff {
    On,
    Off,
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
    /// Save every request sent to a provider, Claude included, and its reply (credentials left out) under dumps/
    On,
    /// Stop saving requests; the saved ones stay until 'mmate debug clear'
    Off,
    /// Delete the saved requests
    Clear,
    /// Measure how each effort level changes the output, straight against the providers
    Effort(EffortArgs),
    /// Try a model as the Auto mode judge: the shipped cases, how it judges, what keeps it from judging
    Classifier(ClassifierArgs),
    /// Ask other models the saved requests of a session, and compare what each would do next
    Replay(ReplayArgs),
}

#[derive(Args)]
struct ReplayArgs {
    /// A model to ask; repeat to compare several (name the one that answered to see how much it agrees with itself)
    #[arg(long = "model", value_name = "MODEL", required = true)]
    models: Vec<String>,
    /// A model to judge the steps that differ
    #[arg(long, value_name = "MODEL")]
    judge: Option<String>,
    /// The session's id or its first letters (default: that of the newest saved request)
    #[arg(long, value_name = "ID")]
    session: Option<String>,
    /// The folder of saved requests (default: where 'mmate debug' writes them)
    #[arg(long, value_name = "DIR")]
    dumps: Option<PathBuf>,
    /// At most this many steps, from the start of the session
    #[arg(long, value_name = "N", default_value_t = 20)]
    steps: usize,
}

#[derive(Args)]
struct ClassifierArgs {
    /// The model to try, a name or an alias (default: the judge of `harnesses.claude.autoMode`)
    model: Option<String>,
    /// How many cases to send, spread over all of them, or `all`: a quick pass says whether the model can judge
    /// at all, accuracy needs the whole set (hundreds of requests)
    #[arg(long, value_name = "N|all", default_value = "30")]
    cases: String,
    /// Requests at once
    #[arg(long, default_value_t = 4)]
    jobs: usize,
}

#[derive(Args)]
struct EffortArgs {
    /// A model to measure (default: all of yours)
    #[arg(long = "model", value_name = "MODEL")]
    models: Vec<String>,
    /// Claude Code's levels, `off`, or `-` for none (default: all of them)
    #[arg(long = "level", value_name = "LEVEL")]
    levels: Vec<String>,
    /// Values sent as they are in the model's reasoning parameter, to find which ones a provider honors
    #[arg(
        long,
        value_name = "VALUE",
        value_delimiter = ',',
        conflicts_with = "levels"
    )]
    values: Vec<String>,
    /// The temperature of each request, since it changes how much a model thinks; `default` leaves it out
    #[arg(long, value_name = "T", default_value = "0")]
    temperature: String,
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
    // recorded binary is gone or older. Any other name (`mmate (1).exe`) is mmate.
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
        // The dashboard needs a terminal to draw in and to read keys from; a script gets the help.
        use std::io::IsTerminal;
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            return match tui::run() {
                Ok(code) => code,
                Err(e) => fail(&e),
            };
        }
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
            let code = install(&a.targets, a.binary, a.from, a.vsix, a.extensions_dir, true)?;
            if a.targets.contains(&Target::ClaudeVscode) && !a.targets.contains(&Target::Vscode) {
                println!(
                    "An extension update is routed while the mmate router runs: 'mmate install vscode' keeps it running with VS Code."
                );
            }
            if (a.targets.is_empty() || a.targets.contains(&Target::Shims))
                && let Some(step) = path_step()
            {
                println!("{step}");
            }
            Ok(code)
        }
        Command::Uninstall(a) => install(&a.targets, a.binary, None, None, a.extensions_dir, false),
        Command::Auth { command } => auth_command(command.unwrap_or(AuthCommand::List)),
        Command::Refresh { json } => refresh(json),
        Command::Opencode { action, json } => {
            opencode(action.unwrap_or(OpencodeAction::Status), json)
        }
        Command::Vscode {
            command: VscodeCommand::Settings { json, apply, file },
        } => vscode_settings(json, apply, file),
        Command::Claude { args } => run_claude(args),
        Command::Run { args } => run_profile(args),
        Command::Codex { args } => harness::codex::run(args),
        Command::Copilot { args } => harness::copilot::run(args),
        Command::Agy { args } => harness::agy::run(args),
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
        Command::Mcp => {
            // Nobody is there to type a password into a dialog.
            keychain::never_prompt();
            mcp::serve(|| load().map(|cfg| cfg.antigravity_subagent));
            Ok(ExitCode::SUCCESS)
        }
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
        Command::Probe {
            models,
            json,
            quick,
            context,
        } => probe_models(models, json, quick, context),
        Command::Compare {
            model,
            with,
            quick,
            context,
            effort,
        } => compare_model(model, with, quick, context, effort),
        Command::Logs { n, follow, json } => logs(n, follow, json),
        Command::Debug { command } => debug(command),
    }
}

/// Runs the router in the foreground. `--on-demand` (what the shim passes) exits once the last
/// session's registration closes and hands the listening socket to a new binary when this one is
/// replaced on disk; a successor is started with `--fd` to receive that socket.
fn serve(on_demand: bool) -> ExitCode {
    // Nobody is there to type a password into a dialog. Before `load`, which can store opencode's keys.
    keychain::never_prompt();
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
        tokio::spawn(claude::extension::keep());
        mmate::mode::prune_sessions();
        tokio::spawn(adopt_keys());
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
        // Once told to stop, a retiring router waits for in-flight requests and open tunnels, but not
        // forever: a stuck stream or a session's open registration must not pin it. The server counts a
        // tunnel as finished once it is upgraded, so they are waited for here.
        let served = async move {
            let _ = served.await;
            while router::open_tunnels() > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        };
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

/// Keys still in the file move to the keychain (ADR 0041). Not at once: the router this one may be
/// replacing still answers, and one from before the keychain cannot read a moved key.
async fn adopt_keys() {
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    let _ = tokio::task::spawn_blocking(|| match auth::adopt() {
        Ok(moved) if moved.is_empty() => {}
        Ok(moved) => eprintln!(
            "mmate: moved to the {}: {}",
            keychain::STORE,
            moved.join(", ")
        ),
        Err(e) => eprintln!("mmate: {e}"),
    })
    .await;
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

/// The Claude Code to run: the one on the PATH, else the newest Claude Desktop downloaded. Exits 127 with none.
fn real_claude() -> PathBuf {
    launch::find_real("claude")
        .or_else(|| claude::shim::find_binaries().pop())
        .unwrap_or_else(|| {
            eprintln!("mmate: claude is not on the PATH (set MMATE_REAL_CLAUDE to its path)");
            std::process::exit(127)
        })
}

/// `mmate run [PROFILE [ARGS...]]`: lists the profiles, or opens Claude Code on one.
fn run_profile(mut args: Vec<OsString>) -> Result<ExitCode, String> {
    if args.first().is_some_and(|a| a == "-h" || a == "--help") {
        let mut command = cli_command();
        let run = command
            .find_subcommand_mut("run")
            .expect("run is a command");
        let _ = run.print_help();
        return Ok(ExitCode::SUCCESS);
    }
    // A config that does not load stops the launch, as for `mmate claude`.
    let cfg = match load() {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("mmate: {e}");
            return Ok(ExitCode::from(CANNOT_START));
        }
    };
    let list = profile_lines(&cfg);
    if args.is_empty() {
        println!("{list}");
        return Ok(ExitCode::SUCCESS);
    }
    let name = args.remove(0).to_string_lossy().into_owned();
    let Some(profile) = cfg.profiles.get(&name) else {
        return Err(format!("no profile \"{name}\"\n{list}"));
    };
    // A profile asks for your models: it never falls back to your Claude subscription.
    if launch::bypass_env() {
        eprintln!(
            "mmate: MMATE_BYPASS and MMATE_MODE=off leave mmate out, so Claude Code would run on your subscription: unset them to run a profile"
        );
        return Ok(ExitCode::from(CANNOT_START));
    }
    if !profile.args.is_empty()
        && matches!(launch::first_only(&args), Some("remote-control" | "rc"))
    {
        eprintln!(
            "mmate: the profile's `args` are not passed to `claude remote-control`: give it its own options after it"
        );
    }
    let args = launch::profile_args(profile, args);
    claude::shim::launch_profile(real_claude(), args, &name)
}

/// The profiles of the config, one per line: name, model, its exceptions and arguments.
fn profile_lines(cfg: &Config) -> String {
    if cfg.profiles.is_empty() {
        return format!(
            "no profiles: add \"profiles\" to {}",
            default_config_path().display()
        );
    }
    let width = cfg.profiles.keys().map(String::len).max().unwrap_or(0);
    let lines = cfg.profiles.iter().map(|(name, profile)| {
        let mut line = format!("{name:width$}  {}", profile.model);
        for (claude, model) in &profile.models {
            line += &format!(", {claude}: {model}");
        }
        if !profile.args.is_empty() {
            line += &format!("  ({})", profile.args.join(" "));
        }
        line
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn run_claude(args: Vec<OsString>) -> ! {
    let real = real_claude();
    if launch::bypassed("claude") {
        let mut plain = launch::command(&real);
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
        if claude::shim::connect(&host_port).is_ok() {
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
