//! The shim is this same binary installed where Claude Desktop keeps Claude Code. It starts the
//! router when it is down, points Claude Code at it and then runs the original binary: the model
//! ids Claude Code was given reach the router unchanged, which maps them per request.

use super::{picker, profile, window};
#[cfg(windows)]
use crate::config::local_app_data;
use crate::config::{Config, Listen, Profile, default_config_path, state_dir};
use crate::outside;
use crate::process;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
#[cfg(unix)]
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

/// Variables this setup relies on: `doctor` looks for them in Claude Code, so a release that drops one is noticed.
pub const ENV_NAMES: [&str; 2] = [
    "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
];

pub const MARKER: &str = "mmate claude shim";

/// How long one health check of a launch waits for a reply: a slow disk, a first run that reads opencode, a virus
/// scanner or a loaded machine can take a few seconds.
const WAIT: Duration = Duration::from_secs(15);

/// How long a router that was started, or has answered, is probed again while its replies are no use.
const PATIENCE: Duration = Duration::from_secs(75);

/// How long a router that was started may take to listen, since loading its config can start opencode: what sixty
/// checks took while a refused connect was left to the system, which on Windows tries it for 2 s (144 s measured).
const LISTEN: Duration = Duration::from_secs(if cfg!(windows) { 145 } else { 15 });

/// How far apart a session starts routers while its own is gone: what it was while Windows took 2 s to refuse each of
/// its two connects.
const RESPAWN: Duration = Duration::from_millis(if cfg!(windows) { 4500 } else { 500 });

/// The handle behind a `--model` argument, when the router knows it: a picker entry or a handle
/// itself. The argument is left alone, so the id Claude Code was given still reaches the router,
/// which maps it per request (and can send it to Claude instead after `mode claude`).
pub fn launch_model(args: &[OsString], cfg: &Config, profile: Option<&Profile>) -> Option<String> {
    let mut pending = false;
    for arg in args {
        let text = arg.to_str();
        let value = if pending {
            text
        } else {
            text.and_then(|t| t.strip_prefix("--model="))
        };
        // A picker entry, or one of your models by its handle or its bare name.
        if let Some(v) = value {
            if let Some(handle) = profile.and_then(|p| super::route::profile_model(cfg, p, v)) {
                return Some(handle.to_string());
            }
            if let Some(handle) = cfg.harnesses.claude.models.get(v) {
                return Some(handle.clone());
            }
            if let Some(handle) = cfg.canonical(v) {
                return Some(handle.to_string());
            }
        }

        pending = !pending && text == Some("--model");
    }
    None
}

/// Where `mmate` lives, recorded by `install` so the shim can export it as `MMATE_BIN`.
fn bin_file() -> PathBuf {
    state_dir().join("bin")
}

pub fn record_bin() -> Result<(), String> {
    let me = process::stable(std::env::current_exe().map_err(|e| e.to_string())?);
    if let Some(dir) = bin_file().parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(bin_file(), me.display().to_string()).map_err(|e| e.to_string())
}

/// The program `install` recorded, for the router and `MMATE_BIN`; this one instead when the recorded one is older (a
/// record from before an upgrade, or from before `stable`).
pub fn recorded_bin() -> Option<PathBuf> {
    unless_older(record()?, VERSION, process::exe_path().ok())
}

/// `bin`, or this program when `bin` is an older mmate. Never the Desktop shim, which is named `claude`: run by its
/// path, it is Claude Code.
fn unless_older(bin: PathBuf, mine: &str, me: Option<PathBuf>) -> Option<PathBuf> {
    // The record usually names this very program, which needs no asking.
    if me.as_ref() == Some(&bin) || older_program(&bin, mine).is_none() {
        return Some(bin);
    }
    me.filter(|me| me.file_stem().is_none_or(|name| name != "claude"))
}

fn record() -> Option<PathBuf> {
    std::fs::read_to_string(bin_file())
        .ok()
        .map(|t| PathBuf::from(t.trim()))
        // A version that was removed since it was recorded is no use to anyone.
        .filter(|p| p.is_file())
}

/// `doctor`'s line for a record that names an older mmate, which this one passes over and older shims still start.
pub fn stale_record() -> Option<crate::harness::Check> {
    let bin = record()?;
    let version = older_program(&bin, VERSION)?;
    Some(crate::harness::Check::fail(format!(
        "`mmate install` recorded {}, which is mmate {version}, older than this one ({VERSION}). Fix: run 'mmate install' naming what you use: desktop, plugin, vscode, claude-vscode or shims",
        bin.display()
    )))
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether version `theirs` is older than `mine`, number by number; a pre-release suffix is ignored. A build from source
/// (`0.0.0-development`) is not: its version says nothing about its age.
fn older(theirs: &str, mine: &str) -> bool {
    let numbers = |v: &str| {
        let release = v.split('-').next().unwrap_or(v);
        release
            .split('.')
            .map(|n| n.parse().unwrap_or(0))
            .collect::<Vec<u32>>()
    };
    !theirs.ends_with("-development") && numbers(theirs) < numbers(mine)
}

/// The version of the mmate at `program` when it is older than `mine`; `None` also when it does not say.
fn older_program(program: &Path, mine: &str) -> Option<String> {
    crate::opencode::version_of(program.to_str()?).filter(|theirs| older(theirs, mine))
}

#[cfg(unix)]
static CHILD: AtomicI32 = AtomicI32::new(0);

/// Forwards a signal to the original binary, which is this process's child until the exec.
#[cfg(unix)]
extern "C" fn forward_signal(sig: libc::c_int) {
    let child = CHILD.load(Ordering::SeqCst);
    if child > 0 {
        // SAFETY: kill is async-signal-safe.
        unsafe { libc::kill(child, sig) };
    }
}

/// The shared router's URL, started on demand: the first session spawns `serve --on-demand` and
/// later ones reuse it. It exits by itself once the last session's registration closes, and a new
/// binary takes over its listening socket, and the router it replaces gives requests and `CONNECT` tunnels in
/// flight 30 s to end (`main`).
pub fn shared_router(cfg: &Config) -> Result<String, String> {
    shared_router_by(cfg, PATIENCE, |host_port| spawn_router(host_port).map(Some))
}

/// `shared_router`, told how long to be patient and how to start a router: a test stands in for both.
fn shared_router_by(
    cfg: &Config,
    patience: Duration,
    spawn: impl Fn(&str) -> Result<Option<Child>, String>,
) -> Result<String, String> {
    if cfg.listen.port == 0 {
        return Err("the shared router needs a fixed `listen` port, not 0".into());
    }
    let host_port = format!("{}:{}", cfg.listen.host, cfg.listen.port);
    let (mut refused, mut started) = (None, false);
    let mut router_process: Option<Child> = None;
    let mut answers = 0;
    let mut since = Instant::now();
    loop {
        // Looked at before the port: once the router started here has failed, what listens now is all there will be.
        let failed = router_process
            .as_mut()
            .and_then(|child| child.try_wait().ok().flatten())
            .filter(|status| !status.success());
        match ask(&host_port, "/__healthz", WAIT) {
            Some(reply) => {
                match router_in(&reply) {
                    Some(router) => match not_outdated(&host_port, &router, VERSION) {
                        Ok(()) => return Ok(format!("http://{host_port}")),
                        // It may have been upgraded a moment ago: an on-demand router then hands over to a successor,
                        // which it gives as long as this loop lasts, so it is refused only once it outlasts the loop.
                        Err(why) => refused = Some(why),
                    },
                    // Something else holds the port, whether it says something else, closes, or says nothing for the
                    // whole wait: the router started now could never bind it. A router that exits closes its listener
                    // before its connections, so a port that no longer accepts is free for the next round to take.
                    None if !started && refused.is_none() && connect(&host_port).is_ok() => {
                        return Err(port_taken(cfg.listen.port));
                    }
                    None => {}
                }
                // A router that was started, or did answer, can cut a reply, be silent or still be the old one for long,
                // as while it starts or hands over.
                answers += 1;
                if answers == 60 || since.elapsed() >= patience {
                    break;
                }
            }
            None if !started => {
                router_process = spawn(&host_port)?;
                // Nothing listens any more, so an older router that answered is gone. The one started now gets the
                // whole wait.
                (refused, started, answers) = (None, true, 0);
                since = Instant::now();
                // A router started now listens within tens of milliseconds, so it is first asked sooner.
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            None => {
                if let Some(status) = failed {
                    return Err(format!(
                        "the router started here stopped ({status}) and nothing listens on {host_port}; run `mmate serve` to see why"
                    ));
                }
                // A round in which nothing listens is short on some systems, so these are bounded by time, not counted.
                if since.elapsed() >= LISTEN {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err(refused.unwrap_or_else(|| {
        format!(
            "the router did not answer on {host_port} within {} seconds of being started",
            since.elapsed().as_secs()
        )
    }))
}

/// Refuses a router older than this mmate, which would silently drop what this one counts on (0.14.0 forwarded only the
/// new messages of a Claude Code thread). One that names no version is from before routers did. It is not stopped here:
/// a session is likely using it, since an on-demand router exits ten seconds after its last one.
fn not_outdated(host_port: &str, router: &serde_json::Value, mine: &str) -> Result<(), String> {
    let theirs = router["version"].as_str();
    if theirs.is_some_and(|theirs| !older(theirs, mine)) {
        return Ok(());
    }
    Err(format!(
        "the router on {host_port} is an older mmate{} than this one ({mine}); run `mmate install` naming what you use (desktop, plugin, vscode, claude-vscode or shims), then `mmate restart`",
        theirs.map(|v| format!(" ({v})")).unwrap_or_default()
    ))
}

/// Starts a shared router in the background, whether one is running or not: a second one finds
/// the port taken and exits, so a stray call is harmless.
fn spawn_router(host_port: &str) -> Result<Child, String> {
    let bin = recorded_bin()
        .or_else(|| process::exe_path().ok())
        .ok_or_else(|| "cannot find the mmate binary".to_string())?;
    process::keep_std_handles_private();
    let mut command = process::detached(Command::new(&bin));
    without_itself(&mut command, host_port, |k| std::env::var(k).ok());
    let spawned = command
        .args(["serve", "--on-demand"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    spawned.map_err(|e| format!("cannot start {} serve: {e}", bin.display()))
}

/// A router that starts inside a session (the shim of a session of a session) finds the proxy variables of that session
/// in its environment, which name it: it would send what it opens to itself. Those are left out of its environment.
fn without_itself(command: &mut Command, host_port: &str, env: impl Fn(&str) -> Option<String>) {
    let port = host_port.rsplit(':').next().unwrap_or_default();
    let own = [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
        host_port.to_string(),
    ];
    for name in [
        "HTTP_PROXY",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if env(name).is_some_and(|value| own.iter().any(|own| value.contains(own))) {
            command.env_remove(name);
        }
    }
}

/// What to do when another program holds the router's port.
pub fn port_taken(port: u16) -> String {
    format!(
        "port {port} is in use by another program; set \"listen\": {{\"port\": N}} in {}",
        default_config_path().display()
    )
}

/// The process id of the mmate router answering at `host_port`. `None` when nothing answers, or something that is not
/// mmate's router.
pub fn router_pid(host_port: &str) -> Option<u32> {
    health(host_port, Duration::from_secs(1))?["pid"]
        .as_u64()?
        .try_into()
        .ok()
}

/// What the router at `host_port` says of itself, from one tiny blocking GET of its health endpoint.
fn health(host_port: &str, patience: Duration) -> Option<serde_json::Value> {
    router_in(&ask(host_port, "/__healthz", patience)?)
}

/// What a router says of itself, when `reply` is mmate's router answering its health check.
fn router_in(reply: &[u8]) -> Option<serde_json::Value> {
    json(reply).filter(|body| body["ok"] == true && body["pid"].is_u64())
}

/// The JSON a router at `host_port` answers `path` with.
pub fn get(host_port: &str, path: &str) -> Option<serde_json::Value> {
    json(&ask(host_port, path, Duration::from_secs(1))?)
}

/// `TcpStream::connect`, giving up on each address after 250 ms: on Windows a connect that loopback refuses is tried
/// again for 2 s. A port that listens is connected to at once, however busy its program is.
pub fn connect(host_port: &str) -> std::io::Result<TcpStream> {
    let mut failed = std::io::Error::from(std::io::ErrorKind::AddrNotAvailable);
    for address in host_port.to_socket_addrs()? {
        match TcpStream::connect_timeout(&address, Duration::from_millis(250)) {
            Ok(stream) => return Ok(stream),
            Err(e) => failed = e,
        }
    }
    Err(failed)
}

/// What comes back from one tiny blocking GET that reads only 4 KiB: empty when nothing is said within `patience`,
/// `None` when nothing listens.
fn ask(host_port: &str, path: &str, patience: Duration) -> Option<Vec<u8>> {
    let mut stream = connect(host_port).ok()?;
    let _ = stream.set_read_timeout(Some(patience));
    let request = format!("GET {path} HTTP/1.1\r\nhost: {host_port}\r\nconnection: close\r\n\r\n");
    let mut reply = Vec::new();
    // Only the start of a reply is waited for that long, so that a program which says something else and keeps the
    // connection open is known at once.
    if stream.write_all(request.as_bytes()).is_ok() && stream.peek(&mut [0]).is_ok() {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        // The reply is small and the connection closes after it.
        let _ = stream.take(4096).read_to_end(&mut reply);
    }
    Some(reply)
}

/// The body of a successful reply.
fn json(reply: &[u8]) -> Option<serde_json::Value> {
    let reply = String::from_utf8_lossy(reply);
    if !reply.starts_with("HTTP/1.1 2") {
        return None;
    }
    serde_json::from_str(reply.split("\r\n\r\n").nth(1)?).ok()
}

/// Holds one registration open for the session's lifetime: the router counts these and exits
/// when the last one closes, which a crashed shim's kernel-closed socket does by itself.
pub fn register(host_port: &str) {
    let host_port = host_port.to_string();
    std::thread::spawn(move || {
        let request = format!("GET /__register HTTP/1.1\r\nhost: {host_port}\r\n\r\n");
        let mut spawned: Option<Instant> = None;
        loop {
            if let Ok(mut stream) = connect(&host_port)
                && stream.write_all(request.as_bytes()).is_ok()
            {
                let mut buf = [0u8; 64];
                // The router never answers; the socket stays open until it exits.
                while matches!(stream.read(&mut buf), Ok(n) if n > 0) {}
            }
            // Covers a handover and a router lost mid-session: the next one is started on demand,
            // so requests keep working instead of retrying into a dead port until a restart.
            if router_pid(&host_port).is_none() && spawned.is_none_or(|at| at.elapsed() >= RESPAWN)
            {
                let _ = spawn_router(&host_port);
                spawned = Some(Instant::now());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

fn refuse(reason: &str) -> ! {
    eprintln!(
        "{MARKER}: {reason}. Fix it (`mmate doctor`), or bypass the router on purpose with `mmate mode off` or MMATE_MODE=off."
    );
    std::process::exit(78)
}

/// Never returns: it runs the original Claude Code under its own router and exits with its status.
/// A missing binary exits 127, a config or router that cannot start exits 78.
pub fn run(args: Vec<OsString>) -> ! {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from(&args[0]));
    // A PATH shim on Windows is this program too: it hands over to the installed mmate (ADR 0042).
    if let Some(mmate) = crate::launch::shim_forwards_to(&exe) {
        let harness = exe.file_stem().unwrap_or_default().to_ascii_lowercase();
        let mut command = Command::new(&mmate);
        // `--`, or `mmate claude` takes a first `--` of the caller's for its own.
        command.arg(harness).arg("--").args(&args[1..]);
        // Or that mmate gets a second copy of the pipes a caller captures this through, and the router it starts keeps
        // them.
        process::keep_std_handles_private();
        // A console program started with no console opens a window of its own.
        #[cfg(windows)]
        // SAFETY: GetConsoleCP only reads; it returns 0 when this process has no console.
        if unsafe { windows_sys::Win32::System::Console::GetConsoleCP() } == 0 {
            command = process::hidden(command);
        }
        supervise(command, &mmate)
    }
    start(original_of(&exe), &args[0], args[1..].to_vec(), true, None)
}

/// Runs Claude Code from `real` under the router: the shim does it for the binary it replaced,
/// `mmate claude` for the one found on the PATH.
pub fn launch(real: PathBuf, name: &OsString, rest: Vec<OsString>) -> ! {
    start(real, name, rest, false, None)
}

/// `launch` for `mmate run`: the session runs on the profile `name`, in mode `on`.
pub fn launch_profile(real: PathBuf, rest: Vec<OsString>, name: &str) -> ! {
    // With no Claude Code on the PATH, `real` is Desktop's, which may be the shim: run as itself it would start over
    // without the profile.
    let original = original_of(&real);
    let real = if original.is_file() { original } else { real };
    start(real, &"claude".into(), rest, false, Some(name))
}

fn start(
    real: PathBuf,
    name: &OsString,
    mut rest: Vec<OsString>,
    shim: bool,
    profile: Option<&str>,
) -> ! {
    let mut command = crate::launch::command(&real);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // The original runs as a child, under the name it was launched with; this
        // process waits for it and exits with its status.
        command.arg0(name);
    }
    #[cfg(not(unix))]
    let _ = name;

    // UI mods run inside Claude Code and need `mmate` without relying on PATH.
    if let Some(bin) = recorded_bin() {
        command.env("MMATE_BIN", bin);
    }

    // Predictable: `off` is the one way to run plain Claude Code. A broken config or router stops the
    // launch with the reason, never a silent run on the Claude subscription.
    // A profile asks for your models, so the saved mode is not asked.
    let mode = match profile {
        Some(_) => crate::mode::Mode::On,
        None => crate::mode::at_launch("claude"),
    };
    let start_outside = if mode != crate::mode::Mode::Off {
        let cfg = Config::load(&default_config_path())
            .unwrap_or_else(|e| refuse(&format!("cannot load the config: {e}")));
        let profile = profile.map(|name| {
            let found = cfg.profiles.get(name);
            (
                name,
                found.unwrap_or_else(|| refuse(&format!("no profile \"{name}\""))),
            )
        });
        let url = shared_router(&cfg).unwrap_or_else(|e| refuse(&e));
        let cwd = std::env::current_dir().unwrap_or_default();
        let env = |k: &str| std::env::var(k).ok();
        // A source build passes the version check whatever its age, and one that does not know profiles would
        // send Claude ids to Claude.
        let host_port = url.trim_start_matches("http://");
        if profile.is_some()
            && health(host_port, WAIT).is_none_or(|router| router["profiles"] != true)
        {
            eprintln!(
                "mmate: the router on {host_port} does not know profiles: run `mmate restart`"
            );
            std::process::exit(78)
        }
        if let Some((name, _)) = profile {
            let (user, managed) = (claude_dir(), managed_dir());
            let named = profile::with_header(rest, name, &cwd, &user, &managed, &state_dir(), env)
                // Not `refuse`: a profile does not run with mmate off.
                .unwrap_or_else(|e| {
                    eprintln!("mmate: {e}");
                    std::process::exit(78)
                });
            rest = named.args;
            if let Some(headers) = named.headers {
                command.env(profile::HEADERS, headers);
            }
        }
        let profile = profile.map(|(_, profile)| profile);
        // Before the picker's `--settings` goes in front of the command.
        let asks_a_model = !crate::launch::asks_no_model(&rest);
        // Claude Desktop's picker is a list of its own; the VS Code extension's comes from Claude Code.
        if (!shim || env("CLAUDE_CODE_ENTRYPOINT").as_deref() == Some("claude-vscode"))
            && crate::launch::opens_session(&rest)
            && let Err(e) = picker::add_rows(&mut rest, &cfg, &claude_dir(), &state_dir())
        {
            eprintln!("{MARKER}: your models are not in `/model`: {e}");
        }
        let proxy =
            proxy_that_keeps_the_router_out(&cwd, &rest, &claude_dir(), &managed_dir(), env);
        // `mmate run` has looked already, and takes no base URL at all.
        if profile.is_none()
            && asks_a_model
            && let Err(why) =
                stays_on_the_router(&cwd, &rest, &claude_dir(), &managed_dir(), env, |base| {
                    reaches_the_router(base, &cfg.listen, proxy.is_none())
                })
        {
            refuse(&why)
        }
        match proxy {
            Some(why) => {
                // The router as the base URL, as before Remote Control: Claude Code would send the request around it.
                command.env("ANTHROPIC_BASE_URL", &url);
                eprintln!(
                    "{MARKER}: {why}, so Claude Code keeps the router as its base URL and Remote Control is not available in this session (ADR 0031)."
                );
            }
            None => route_through(&mut command, &url),
        }
        command.env("MMATE_URL", &url);
        register(url.trim_start_matches("http://"));
        // Claude Code keeps its own model names (`sonnet` is the Sonnet it knows): the router decides
        // from the id each request carries which of them your models answer.
        let picked = launch_model(&rest, &cfg, profile);
        // Claude Code sizes and compacts the session from these: the smallest window among the
        // models it can reach, so a mid-session flip never outgrows the model that answers.
        let limits = window::context_limits(&cfg, picked.as_deref(), profile);
        // Only when your models answer: `native` leaves Claude's own models, with their own windows, in charge.
        let boundary = limits
            .auto_compact_at
            .filter(|_| mode == crate::mode::Mode::On);
        context_env(&mut command, boundary, |k| std::env::var(k).ok());
        shim && breakaway(&cfg)
    } else {
        context_env(&mut command, None, |k| std::env::var(k).ok());
        false
    };

    command.args(rest);
    if start_outside {
        supervise_outside(&command, &real);
    }
    supervise(command, &real)
}

/// Where Claude Code believes it sends its requests. Claude Code refuses Remote Control when `ANTHROPIC_BASE_URL`
/// names any host but `api.anthropic.com` (an endpoint on another port fails too), so the router is not the base URL:
/// it is the HTTP proxy of `http://api.anthropic.com`. Claude Code sends its HTTPS (sign-in, Remote Control) through
/// the proxy as well, as `CONNECT`, which the router tunnels without reading it (ADR 0031).
///
/// Claude Code takes `HTTPS_PROXY` before `HTTP_PROXY` (2.1.353, with both set the router saw nothing), so both name
/// the router. A proxy of the user's own in the environment is the router's to use: it reads it when it starts and
/// opens its tunnels, and what it sends for a provider, through it.
fn route_through(command: &mut Command, router: &str) {
    command.env("ANTHROPIC_BASE_URL", ANTHROPIC);
    // Unix reads one spelling or the other, so all say the same.
    for name in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
        command.env(name, router);
    }
    // Local servers (an MCP server, a dev server) stay out of the proxy. The user's own list does not carry over: it
    // was for their proxy, which is the router's now, and an entry that covers `api.anthropic.com` would send Claude
    // Code to port 80 of Anthropic.
    for name in ["NO_PROXY", "no_proxy"] {
        command.env(name, "localhost,127.0.0.1,::1,[::1]");
    }
    // A script of the session that reads `ANTHROPIC_BASE_URL` (the Anthropic SDK for Node) would send its own key in
    // clear text to port 80 of Anthropic: Node's `fetch` ignores `HTTP_PROXY` unless asked.
    command.env("NODE_USE_ENV_PROXY", "1");
}

/// What a plain launch from here would refuse to start with, for `doctor`.
pub fn launch_refusal(listen: &Listen) -> Option<String> {
    let env = |k: &str| std::env::var(k).ok();
    let cwd = std::env::current_dir().unwrap_or_default();
    let (user, managed) = (claude_dir(), managed_dir());
    let proxied = proxy_that_keeps_the_router_out(&cwd, &[], &user, &managed, env).is_none();
    stays_on_the_router(&cwd, &[], &user, &managed, env, |base| {
        reaches_the_router(base, listen, proxied)
    })
    .err()
}

/// Why Claude Code would ask somewhere else than this router, as the error: a base URL that does not reach it, or a
/// switch to a cloud provider, in its settings files, its global config or `--settings`, all applied over the
/// environment the launcher sets, or a switch in the environment itself. A settings file that cannot be read is one.
fn stays_on_the_router(
    cwd: &Path,
    args: &[OsString],
    user: &Path,
    managed: &Path,
    env: impl Fn(&str) -> Option<String>,
    reaches: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let cannot = |file: String| format!("mmate cannot read {file}, which Claude Code reads");
    let yours = match profile::last_settings(args) {
        Some((_, _, value)) => {
            let text = if value.trim_start().starts_with('{') {
                Some(value)
            } else {
                read_settings(&cwd.join(value))
            };
            let env = text.map_or(Ok(None), |text| env_of(&text));
            let env = env.map_err(|()| cannot("your `--settings`".into()))?;
            env.map(|env| ("`--settings`".to_string(), env))
        }
        None => None,
    };
    let project = project_files(cwd, args);
    let own = own_files(user, env("CLAUDE_CONFIG_DIR").is_some(), args);
    // What Claude Code takes of blocks that are not managed, which depends on what started it.
    let env = &env;
    let taken = |blocks: Vec<profile::Block>, project: bool| {
        blocks.into_iter().map(move |(source, mut block)| {
            block.retain(|variable, _| !profile::host_ignores(variable, project, env));
            (source, block)
        })
    };
    let mut blocks = profile::env_blocks(managed_files(managed)).map_err(cannot)?;
    blocks.extend(taken(yours.into_iter().collect(), false));
    blocks.extend(taken(profile::env_blocks(project).map_err(cannot)?, true));
    blocks.extend(taken(profile::env_blocks(own).map_err(cannot)?, false));
    match profile::sends_around(|variable| profile::set_in(&blocks, variable), env, reaches) {
        Some((source, variable)) => Err(format!(
            "{source} sets {variable}, which would send Claude Code around mmate"
        )),
        None => Ok(()),
    }
}

/// Whether Claude Code's requests to `base` reach this router: its own address, or, while it is Claude Code's proxy,
/// `http://api.anthropic.com`. Any other host the router passes on, and HTTPS it tunnels unread (ADR 0031).
fn reaches_the_router(base: &str, listen: &Listen, proxied: bool) -> bool {
    base.parse::<axum::http::Uri>().is_ok_and(|uri| {
        let host = uri.host().unwrap_or_default();
        let own = (host.eq_ignore_ascii_case(&listen.host)
            || host.eq_ignore_ascii_case("localhost"))
            && uri.port_u16() == Some(listen.port);
        uri.scheme_str() == Some("http")
            && (own || proxied && host.eq_ignore_ascii_case("api.anthropic.com"))
    })
}

/// Why Claude Code cannot be given the router as its HTTP proxy, which Remote Control needs: a proxy that would take
/// the request around it, or one the router cannot open a tunnel through.
fn proxy_that_keeps_the_router_out(
    cwd: &Path,
    args: &[OsString],
    user: &Path,
    managed: &Path,
    env: impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let config_dir = env("CLAUDE_CONFIG_DIR").is_some();
    if let Some(file) = settings_with_proxy(cwd, args, user, managed, config_dir) {
        return Some(format!(
            "{file} sets a proxy in its `env`, which Claude Code applies over the environment"
        ));
    }
    // The router opens a tunnel through an `http://` proxy only, and Claude Code, which also speaks TLS to its proxy, would
    // have gone through it by itself. A SOCKS `ALL_PROXY` is not used by Claude Code, and kept out the same way.
    let (name, proxy) = crate::router::proxy_in_env(env)?;
    let (scheme, _) = proxy.split_once("://")?;
    (!scheme.eq_ignore_ascii_case("http")).then(|| {
        format!(
            "{} is a {}:// proxy, which the router cannot open a tunnel through",
            name.to_ascii_uppercase(),
            scheme.to_ascii_lowercase()
        )
    })
}

/// The settings file of Claude Code whose `env` block sets a proxy (`HTTP_PROXY`, `HTTPS_PROXY` or `NO_PROXY`, in any
/// case), looked for where Claude Code reads settings from: its user folder, the project's two files (the local one
/// also at the root of the repository), the global config, `--settings`, and the managed file and folder. Claude Code
/// applies an `env` block over the environment after it has started, so a proxy there takes the request, the login
/// token with it, to that proxy in clear text, around the router. Not seen: managed settings from the registry, a
/// configuration profile or the claude.ai console.
fn settings_with_proxy(
    cwd: &Path,
    args: &[OsString],
    user: &Path,
    managed: &Path,
    config_dir: bool,
) -> Option<String> {
    let sets_a_proxy = |text: &str| {
        env_of(text).ok().flatten().is_some_and(|env| {
            env.keys().any(|name| {
                ["http_proxy", "https_proxy", "no_proxy"]
                    .iter()
                    .any(|proxy| name.eq_ignore_ascii_case(proxy))
            })
        })
    };
    let mut files = settings_files(cwd, user, config_dir, args);
    files.extend(managed_files(managed));
    // `--settings <file-or-json>`, or `--settings=<file-or-json>`.
    let mut args = args.iter().map(|arg| arg.to_string_lossy().into_owned());
    while let Some(arg) = args.next() {
        let value = match arg.strip_prefix("--settings=") {
            Some(value) => Some(value.to_string()),
            None if arg == "--settings" => args.next(),
            None => None,
        };
        if let Some(value) = value {
            if value.trim_start().starts_with('{') {
                if sets_a_proxy(&value) {
                    return Some("`--settings`".into());
                }
            } else {
                files.push(cwd.join(value));
            }
        }
    }
    files
        .into_iter()
        .find(|file| read_settings(file).is_some_and(|text| sets_a_proxy(&text)))
        .map(|file| file.display().to_string())
}

/// A settings file's text as Claude Code reads it (2.1.358): UTF-16 after that byte order mark, else UTF-8 with what is
/// not replaced.
pub(super) fn read_settings(file: &Path) -> Option<String> {
    let bytes = std::fs::read(file).ok()?;
    Some(match bytes.strip_prefix(&[0xff, 0xfe]) {
        Some(wide) => {
            let units = wide
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| u16::from_le_bytes(*b));
            String::from_utf16_lossy(&units.collect::<Vec<_>>())
        }
        None => String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// The `env` block of a settings file of Claude Code. `Err` when the file is JSON, so Claude Code may still find a block
/// there, and mmate cannot. Broken JSON it ignores too, or refuses to start on (2.1.358).
pub(super) fn env_of(text: &str) -> Result<Option<serde_json::Map<String, serde_json::Value>>, ()> {
    use serde_json::Value;
    #[derive(serde::Deserialize)]
    struct Settings {
        env: Option<Value>,
    }
    // Claude Code takes a file that starts with a byte order mark (PowerShell 5 and Notepad write one), JSON does not.
    let text = text.trim_start_matches('\u{feff}');
    let env = match serde_json::from_str::<Value>(text) {
        Ok(mut settings) => settings.get_mut("env").map(Value::take),
        // Claude Code takes a lone surrogate or `1e400` and serde does not: `env` alone is read then.
        Err(_) => match serde_json::from_str::<Settings>(text) {
            Ok(settings) => settings.env,
            Err(_) if serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok() => return Err(()),
            Err(_) => None,
        },
    };
    Ok(match env {
        Some(Value::Object(env)) => Some(env),
        _ => None,
    })
}

/// The settings files of the project in `cwd` and of the user that Claude Code reads with `args`, highest precedence
/// first.
pub(super) fn settings_files(
    cwd: &Path,
    user: &Path,
    config_dir: bool,
    args: &[OsString],
) -> Vec<PathBuf> {
    let mut files = project_files(cwd, args);
    files.extend(own_files(user, config_dir, args));
    files
}

/// Whether Claude Code reads the settings of `source` (`user`, `project` or `local`): all of them without
/// `--setting-sources`, else what the last one lists. The global config, `--settings` and managed settings apply
/// whatever it says (2.1.358, ADR 0031).
fn reads(args: &[OsString], source: &str) -> bool {
    let mut listed = None;
    let words = args.iter().map(|arg| arg.to_str().unwrap_or_default());
    let mut words = words.take_while(|word| *word != "--");
    while let Some(word) = words.next() {
        if word == "--setting-sources" {
            listed = words.next();
        } else if let Some(list) = word.strip_prefix("--setting-sources=") {
            listed = Some(list);
        }
    }
    listed.is_none_or(|list| list.split(',').any(|name| name.trim() == source))
}

/// The project's two settings files: the local one (also at the root of the repository and, in a worktree, of the main
/// checkout) and the shared one.
fn project_files(cwd: &Path, args: &[OsString]) -> Vec<PathBuf> {
    let local = |dir: &Path| dir.join(".claude").join("settings.local.json");
    let mut files = vec![];
    if reads(args, "local") {
        files.push(local(cwd));
        if let Some(root) = cwd.ancestors().find(|dir| dir.join(".git").exists()) {
            files.push(local(root));
            // In a worktree `.git` is a file that points into the main checkout, where Claude Code keeps the local file.
            if let Some(main) = std::fs::read_to_string(root.join(".git"))
                .ok()
                .and_then(|link| main_checkout(&link))
            {
                files.push(local(&main));
            }
        }
    }
    if reads(args, "project") {
        files.push(cwd.join(".claude").join("settings.json"));
    }
    files
}

/// The user's settings file and the global config, whose `env` Claude Code applies over the environment too. It reads
/// one global config: the older `.config.json` of its folder when there is one, else `.claude.json`, in
/// `CLAUDE_CONFIG_DIR` when that is set (`config_dir`) and beside `~/.claude` otherwise (2.1.358).
fn own_files(user: &Path, config_dir: bool, args: &[OsString]) -> Vec<PathBuf> {
    let mut files = vec![];
    if reads(args, "user") {
        files.push(user.join("settings.json"));
    }
    let older = user.join(".config.json");
    files.push(if older.exists() {
        older
    } else if config_dir {
        user.join(".claude.json")
    } else {
        user.with_file_name(".claude.json")
    });
    files
}

/// The managed settings files, which outrank every other, the one that wins first: the drop-ins, last one first, then
/// the managed file.
pub(super) fn managed_files(managed: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(managed.join("managed-settings.d"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    files.reverse();
    files.push(managed.join("managed-settings.json"));
    files
}

/// The main checkout a worktree's `.git` file points into: `gitdir: <main>/.git/worktrees/<name>`.
fn main_checkout(link: &str) -> Option<PathBuf> {
    let dir = link
        .trim()
        .strip_prefix("gitdir:")?
        .trim()
        .replace('\\', "/");
    let (main, _) = dir.split_once("/.git/worktrees/")?;
    Some(PathBuf::from(main))
}

/// Where Claude Code keeps its user settings: `CLAUDE_CONFIG_DIR`, else `.claude` in the home folder.
fn claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::home().join(".claude"))
}

/// The folder an organization puts Claude Code's managed settings in.
fn managed_dir() -> PathBuf {
    if cfg!(windows) {
        let programs =
            std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
        PathBuf::from(programs).join("ClaudeCode")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/ClaudeCode")
    } else {
        PathBuf::from("/etc/claude-code")
    }
}

/// The address Claude Code is told it talks to.
const ANTHROPIC: &str = "http://api.anthropic.com";

/// Whether the shim starts Claude Code outside the Store package of a Claude Desktop (ADR 0030): when the
/// process that started the shim is an app of a package, unless the config says `false`. On other systems
/// it never is.
// TODO: remove this, with `outside`, once https://github.com/anthropics/claude-code/issues/96870 is closed and
// the fix (a Windows update for bindflt.sys, or a Desktop that stops the package's file system
// virtualization for Claude Code) has reached the Windows build in use.
fn breakaway(cfg: &Config) -> bool {
    cfg.harnesses.claude.breakaway && outside::parent_package().is_some()
}

/// Runs the command outside the package and exits with its status. Returns only when that could not be done,
/// which leaves the session to start as Desktop would: working, but leaking where it did before.
#[cfg(windows)]
fn supervise_outside(command: &Command, real: &Path) {
    match outside::outside(command) {
        // Started: whatever happens now, a second copy is never started.
        Ok(child) => std::process::exit(child.wait().map_or(1, |code| code as i32)),
        Err(error) => eprintln!(
            "{MARKER}: cannot start {} outside Claude Desktop's package ({error}); starting it inside, as Desktop does (ADR 0030, or set harnesses.claude.breakaway to false)",
            real.display()
        ),
    }
}

/// Nothing is outside a package on other systems: `breakaway` is never true there.
#[cfg(not(windows))]
fn supervise_outside(_command: &Command, _real: &Path) {}

/// The variable that says the shim set the window limits of a session, and to what. A session that starts another
/// (a subagent's `claude`, a session launched from a session) inherits them; one that is not limited this time
/// takes back what the shim set and nothing the user set by hand.
const LIMIT_MARK: &str = "MMATE_CONTEXT_LIMIT";
const LIMITS: [&str; 2] = [
    "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
];

fn context_env(command: &mut Command, boundary: Option<u64>, env: impl Fn(&str) -> Option<String>) {
    if let Some(boundary) = boundary {
        for key in LIMITS {
            command.env(key, boundary.to_string());
        }
        command.env(LIMIT_MARK, boundary.to_string());
    } else if let Some(set) = env(LIMIT_MARK) {
        for key in LIMITS {
            if env(key).is_some_and(|v| v == set) {
                command.env_remove(key);
            }
        }
        command.env_remove(LIMIT_MARK);
    }
}

/// Runs the command as a child, passes signals on and exits with its status. A missing binary exits 127.
pub fn supervise(mut command: Command, real: &Path) -> ! {
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(error) => {
            eprintln!("mmate: cannot start {}: {error}", real.display());
            std::process::exit(127)
        }
    };
    #[cfg(unix)]
    {
        CHILD.store(child.id() as i32, Ordering::SeqCst);
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT] {
            // SAFETY: the handler only calls kill.
            unsafe {
                libc::signal(
                    sig,
                    forward_signal as extern "C" fn(libc::c_int) as libc::sighandler_t,
                )
            };
        }
    }
    let status = loop {
        match child.wait() {
            Ok(s) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => std::process::exit(1),
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        std::process::exit(
            status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        )
    }
    #[cfg(not(unix))]
    std::process::exit(status.code().unwrap_or(1))
}

/// Where `install` moved the binary a shim replaced, so the shim can run it from there.
pub fn original_of(shim: &Path) -> PathBuf {
    PathBuf::from(format!("{}.real", shim.display()))
}

/// Every Claude Code binary Claude Desktop has downloaded: one per version, under its data
/// folder. Desktop removes the older versions itself, so these are the ones it can still launch.
pub fn find_binaries() -> Vec<PathBuf> {
    let mut found = Vec::new();
    for root in data_folders() {
        // `<data>/claude-code/<version>/<checksum>/`, then the binary.
        for version in subdirectories(&root) {
            for install in subdirectories(&version) {
                let binary = install.join(binary_inside_install());
                // Only the kept original: a swap that stopped half way, which `install` puts right.
                if binary.is_file() || original_of(&binary).is_file() {
                    found.push(binary);
                }
            }
        }
    }
    found.sort();
    found
}

/// The `claude-code` folders under Claude Desktop's data folders.
fn data_folders() -> Vec<PathBuf> {
    #[cfg(unix)]
    {
        use crate::config::home;
        vec![home().join("Library/Application Support/Claude/claude-code")]
    }
    #[cfg(windows)]
    {
        // The data folder of the Store package is `Claude-Data`, with a folder per package, and
        // `Claude-3p` is the one of Desktop's `-3p` variant: its code names the data folder `Claude`,
        // `Claude-Data` or `Claude-3p`, and the Store package leaves both of the last two out of its private
        // copy of AppData (ADR 0030). Not every computer has each.
        let Some(local) = local_app_data() else {
            return vec![];
        };
        let mut roots: Vec<PathBuf> = subdirectories(&local.join("Claude-Data"))
            .map(|package| package.join("claude-code"))
            .collect();
        roots.extend(["Claude-3p", "Claude"].map(|name| local.join(name).join("claude-code")));
        roots
    }
}

/// The path of Claude Code's binary inside an install folder.
fn binary_inside_install() -> PathBuf {
    #[cfg(unix)]
    {
        PathBuf::from("claude.app/Contents/MacOS/claude")
    }
    #[cfg(windows)]
    {
        PathBuf::from("claude.exe")
    }
}

fn subdirectories(path: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(path)
        .map(|rd| rd.flatten().map(|e| e.path()).collect::<Vec<PathBuf>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.is_dir())
}

/// The shim is a few MB; Claude Code itself is hundreds, so never read that. A file that cannot be read is an error,
/// never "not the shim": `install` would keep a shim as the original, over the original.
pub fn is_shim(path: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let mut file = match std::fs::File::open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        open => open?,
    };
    // The marker is in this program's own text, so it is looked for in chunks: a debug build is
    // far larger than any size worth refusing, and Claude Code's own binary must not be read whole.
    let marker = MARKER.as_bytes();
    let mut buf = vec![0u8; 1 << 20];
    let mut kept = 0;
    loop {
        let n = file.read(&mut buf[kept..])?;
        if n == 0 {
            return Ok(false);
        }
        let end = kept + n;
        if memchr::memmem::find(&buf[..end], marker).is_some() {
            return Ok(true);
        }
        // Keep the tail, so a marker split between two chunks is still found.
        kept = (marker.len() - 1).min(end);
        buf.copy_within(end - kept..end, 0);
    }
}

/// Puts the shim in place of `binary`, keeping the original beside it. A `stand_in` (`--binary`)
/// leaves the state folder alone: the recorded binary and the `uninstall` marker are about
/// Desktop's own binaries.
pub fn install(binary: &Path, stand_in: bool) -> Result<&'static str, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let real = original_of(binary);
    let restored = restore_missing(binary)?;
    let already = is_shim(binary).map_err(|e| cannot("read", binary, &e))?;
    if already && !routes(binary) {
        return Err(format!(
            "{} is mmate's shim with no Claude Code beside it: reinstall the extension, or Claude Desktop",
            binary.display()
        ));
    }
    // Replace by rename, never in place: running sessions keep the old file mapped.
    let staged = PathBuf::from(format!("{}.new", binary.display()));
    std::fs::copy(&me, &staged).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        // Desktop only launches a Mach-O whose header it checks, and the system only runs one
        // that is signed: so the shim is this binary, signed again now that it is copied.
        let signed = Command::new("/usr/bin/codesign")
            .args(["--force", "-s", "-"])
            .arg(&staged)
            .output();
        if !matches!(signed, Ok(ref o) if o.status.success()) {
            return Err("codesign failed".into());
        }
    }
    // Desktop downloads Claude Code again when the binary is smaller than its `.payload` records
    // (ADR 0011), which put the original back over the shim. So `.payload` records the shim, and
    // is written before the swap: Desktop never sees the shim with the original's size.
    // Desktop's own record is kept for `uninstall`: on a first install, and on the update of a shim
    // from before mmate kept it (which left Desktop's record as it was).
    let payload = payload_of(binary);
    let saved = saved_payload(binary);
    // What `.payload` says now, put back if the shim does not end up in place.
    let before = std::fs::read(&payload).ok();
    let undo_payload = || {
        if let Some(bytes) = &before {
            let _ = std::fs::write(&payload, bytes);
        }
    };
    if before.is_some() {
        // Put back above, `.payload` may record the shim: the record already saved is Desktop's own.
        let written = if (already || restored) && saved.is_file() {
            Ok(0)
        } else {
            std::fs::copy(&payload, &saved)
        }
        .and_then(|_| write_payload(&payload, &staged));
        if let Err(e) = written {
            undo_payload();
            let _ = std::fs::remove_file(&staged);
            return Err(format!("cannot write {}: {e}", payload.display()));
        }
    }
    // The original gets a second name before the shim takes the first, so `binary` is never missing, whenever this
    // stops. Desktop puts a fresh original back where an earlier shim was, so a copy kept by an earlier install may
    // still be there, and running: it is moved aside, which Windows allows.
    if !already {
        let free = match real.exists() {
            true => rename(&real, &aside(&real)),
            false => Ok(()),
        };
        let kept =
            free.and_then(|()| hard_link(binary, &real).or_else(|_| copy_whole(binary, &real)));
        if let Err(e) = kept {
            undo_payload();
            let _ = std::fs::remove_file(&staged);
            return Err(cannot("keep a copy of", binary, &e));
        }
    }
    if let Err(e) = replace(&staged, binary) {
        // With `binary` missing, `.real` is all that is left of it.
        if !already && binary.exists() {
            let _ = std::fs::remove_file(&real);
        }
        undo_payload();
        let _ = std::fs::remove_file(&staged);
        return Err(cannot("replace", binary, &e));
    }
    sweep_asides(binary);
    seal_bundle(binary)?;
    if !stand_in {
        record_bin()?;
        let _ = std::fs::remove_file(uninstalled_marker());
    }
    Ok(if already { "updated" } else { "installed" })
}

/// Signs the `.app` bundle `binary` is in again, so its seal covers the files it holds now. macOS 27
/// kills anything run from a bundle whose seal does not match (the original beside the shim, or
/// the original put back by `uninstall`). A binary outside a bundle (`--binary` stand-ins) and
/// every other system have no seal.
fn seal_bundle(binary: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if let Some(app) = binary
        .ancestors()
        .find(|a| a.extension().is_some_and(|e| e == "app"))
    {
        codesign(&["--force", "--deep", "-s", "-"], app)?;
        // macOS keeps each privacy grant (Documents, Chrome's data, Full Disk Access) against the app's
        // designated requirement, which for an ad hoc signature is the hash of its files: every
        // reinstall and every Desktop update was a new app, and the grant stopped working. Pinned to the
        // bundle's identifier it is the same app each time (ADR 0029). Shallow: the files inside keep theirs.
        let said = codesign(&["-d", "-v"], app)?;
        let id = said
            .lines()
            .find_map(|l| l.strip_prefix("Identifier="))
            .ok_or_else(|| format!("{} has no code signing identifier", app.display()))?;
        let requirement = format!("-r=designated => identifier \"{id}\"");
        codesign(&["--force", "-s", "-", &requirement], app)?;
    }
    let _ = binary;
    Ok(())
}

/// Runs `codesign` on `app` and returns what it said (it reports `-d` on stderr).
#[cfg(target_os = "macos")]
fn codesign(args: &[&str], app: &Path) -> Result<String, String> {
    let out = Command::new("/usr/bin/codesign")
        .args(args)
        .arg(app)
        .output()
        .map_err(|e| format!("cannot run codesign: {e}"))?;
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(said)
    } else {
        Err(format!("codesign of {} failed: {said}", app.display()))
    }
}

/// Desktop's record of the binary it installed: `{"sha256", "size"}` of the decompressed file.
fn payload_of(binary: &Path) -> PathBuf {
    binary.with_file_name(".payload")
}

/// Desktop's own `.payload`, kept by `install` for `uninstall`, as the original is.
fn saved_payload(binary: &Path) -> PathBuf {
    binary.with_file_name(".payload.real")
}

fn write_payload(payload: &Path, binary: &Path) -> std::io::Result<()> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(binary)?;
    let sha256: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let text = serde_json::json!({ "sha256": sha256, "size": bytes.len() });
    std::fs::write(payload, format!("{text:#}\n"))
}

/// Removes the copies earlier installs moved aside (`claude.exe.old`, `claude.exe.real.old.2`)
/// that nothing runs any more; a running one stays until a later install.
pub(crate) fn sweep_asides(binary: &Path) {
    let (Some(dir), Some(name)) = (binary.parent(), binary.file_name().and_then(|n| n.to_str()))
    else {
        return;
    };
    let prefixes = [format!("{name}.old"), format!("{name}.real.old")];
    let is_aside = |file: &str| {
        prefixes.iter().any(|p| {
            file.strip_prefix(p.as_str()).is_some_and(|rest| {
                rest.is_empty()
                    || rest
                        .strip_prefix('.')
                        .is_some_and(|n| n.parse::<u32>().is_ok())
            })
        })
    };
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_str().is_some_and(is_aside) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether `binary` is the shim with its original beside it, in two `stat`s, so the router can
/// ask per request. The shim is a few MB and Claude Code hundreds: a binary the size of the
/// original kept beside it is that original, put back by Desktop.
pub fn routes(binary: &Path) -> bool {
    match (
        std::fs::metadata(binary),
        std::fs::metadata(original_of(binary)),
    ) {
        (Ok(b), Ok(r)) => b.len() != r.len(),
        _ => false,
    }
}

/// Desktop's Claude Code binaries that run without mmate, so sessions started from them use the
/// Claude subscription. Empty after a deliberate `mmate uninstall desktop`.
pub fn unrouted() -> Vec<PathBuf> {
    if uninstalled_marker().exists() {
        return vec![];
    }
    find_binaries().into_iter().filter(|b| !routes(b)).collect()
}

/// The Claude Code version of a binary under Desktop's `claude-code/<version>/` folder, else its path.
pub fn version_of(binary: &Path) -> String {
    binary
        .ancestors()
        .find(|a| {
            a.parent()
                .and_then(Path::file_name)
                .is_some_and(|n| n == "claude-code")
        })
        .and_then(Path::file_name)
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_else(|| binary.display().to_string())
}

/// Puts the original back. A `stand_in` (`--binary`) leaves the state folder alone: what it says
/// about Desktop's own binaries stays true.
pub fn uninstall(binary: &Path, stand_in: bool) -> Result<&'static str, String> {
    let restored = restore_missing(binary)?;
    if is_shim(binary).map_err(|e| cannot("read", binary, &e))? {
        replace(&original_of(binary), binary).map_err(|e| cannot("restore", binary, &e))?;
    } else if !restored {
        return Ok("not installed");
    }
    let saved = saved_payload(binary);
    if saved.is_file() {
        let _ = rename(&saved, &payload_of(binary));
    }
    seal_bundle(binary)?;
    // So `doctor` and the band do not ask to reinstall what was removed on purpose.
    if !stand_in {
        let _ = std::fs::write(uninstalled_marker(), b"\n");
    }
    Ok("restored")
}

/// Set by `uninstall`, cleared by `install`: the setup is deliberately not in place.
pub fn uninstalled_marker() -> PathBuf {
    state_dir().join("uninstalled")
}

/// Renames a file, giving Windows a moment: it can keep a program's file locked for a short while
/// after the process exits, so an uninstall right behind a session would otherwise fail.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(not(windows))]
    return std::fs::rename(from, to);
    #[cfg(windows)]
    {
        for _ in 0..10 {
            match std::fs::rename(from, to) {
                Ok(()) => return Ok(()),
                // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION.
                Err(e) if matches!(e.raw_os_error(), Some(5 | 32)) => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(e) => return Err(e),
            }
        }
        std::fs::rename(from, to)
    }
}

/// The first free `.old` name for `binary`: one an earlier move left behind is removed if nothing runs it.
pub(crate) fn aside(binary: &Path) -> PathBuf {
    (0..)
        .map(|n| match n {
            0 => PathBuf::from(format!("{}.old", binary.display())),
            _ => PathBuf::from(format!("{}.old.{n}", binary.display())),
        })
        .find(|p| !p.exists() || std::fs::remove_file(p).is_ok())
        .expect("an unbounded range ends at a free name")
}

/// A swap that stopped half way leaves only the kept original: puts it back where Claude Code is looked for. Only a
/// file system without hard links can leave that, as there `replace` may have to move `binary` away first.
fn restore_missing(binary: &Path) -> Result<bool, String> {
    let real = original_of(binary);
    let there = binary.try_exists();
    if there.map_err(|e| cannot("read", binary, &e))? || !real.is_file() {
        return Ok(false);
    }
    rename(&real, binary).map_err(|e| cannot("restore", binary, &e))?;
    Ok(true)
}

/// A second name for the file `from`, which some file systems (exFAT) do not give.
fn hard_link(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if tests::NO_HARD_LINKS.get() {
        return Err(std::io::ErrorKind::Unsupported.into());
    }
    std::fs::hard_link(from, to)
}

/// Copies `from` to `to`, which is never half a file: a `.real` cut short would pass for the original.
fn copy_whole(from: &Path, to: &Path) -> std::io::Result<()> {
    let part = PathBuf::from(format!("{}.new", to.display()));
    std::fs::copy(from, &part)
        .and_then(|_| rename(&part, to))
        .inspect_err(|_| drop(std::fs::remove_file(&part)))
}

/// Renames `from` over `to`, which is never missing meanwhile. Windows refuses to rename over a running program that
/// has one name, so there `to` first gets a second, `.old`: a name an earlier install left behind is removed if its
/// sessions are gone, and otherwise the next free one is used.
// shortcut: an aside that is still running stays until a later replace finds it gone.
pub(crate) fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    if to.exists() {
        let aside = aside(to);
        if hard_link(to, &aside).is_ok() {
            let renamed = rename(from, to);
            let _ = std::fs::remove_file(&aside);
            return renamed;
        }
        // Without hard links a plain rename goes through unless `to` runs. Then it is moved first, and is missing for
        // a moment (`restore_missing`).
        if std::fs::rename(from, to).is_ok() {
            return Ok(());
        }
        rename(to, &aside)?;
        if let Err(e) = rename(from, to) {
            let _ = rename(&aside, to);
            return Err(e);
        }
        let _ = std::fs::remove_file(&aside);
        return Ok(());
    }
    rename(from, to)
}

/// Why a file could not be moved, and what to do about it where that is known.
fn cannot(action: &str, binary: &Path, e: &std::io::Error) -> String {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut text = format!("cannot {action} {}: {e}", binary.display());
    #[cfg(windows)]
    if matches!(e.raw_os_error(), Some(5 | 32)) {
        // ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION: another program has the file open.
        text.push_str(
            " (another program holds it: close Claude Desktop, or wait for the antivirus, and try again)",
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_pid_tells_a_live_router_from_another_program() {
        let serve = |reply: &'static [u8]| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                // As a real server does: the request is read before the reply, since Windows resets a
                // connection closed with unread data in it.
                let mut request = [0u8; 256];
                let _ = s.read(&mut request);
                s.write_all(reply).unwrap();
            });
            addr
        };
        let router =
            serve(b"HTTP/1.1 200 OK\r\ncontent-length: 22\r\n\r\n{\"ok\":true,\"pid\":4242}");
        assert_eq!(router_pid(&router), Some(4242));
        let other = serve(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nhi");
        assert_eq!(router_pid(&other), None);
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = dead.local_addr().unwrap().port();
        drop(dead);
        assert_eq!(router_pid(&format!("127.0.0.1:{dead_port}")), None);
    }

    #[test]
    fn a_connect_to_nothing_is_given_up_on_soon_and_localhost_finds_its_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(connect(&format!("localhost:{port}")).is_ok());
        drop(listener);
        let asked = Instant::now();
        assert!(connect(&format!("127.0.0.1:{port}")).is_err());
        // Windows itself would try for 2 s.
        assert!(
            asked.elapsed() < Duration::from_millis(1500),
            "{:?}",
            asked.elapsed()
        );
    }

    /// A newer launcher once reused a 0.14.0 router, which forwarded only the last message of a thread.
    #[test]
    fn a_router_older_than_the_launcher_is_refused_not_used() {
        // A router that answers its health check with each reply in turn, then with the last one.
        let start = |replies: Vec<String>| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for (i, mut s) in listener.incoming().flatten().enumerate() {
                    let mut request = [0u8; 256];
                    let _ = s.read(&mut request);
                    let reply = &replies[i.min(replies.len() - 1)];
                    let _ = write!(s, "HTTP/1.1 200 OK\r\n\r\n{reply}");
                }
            });
            let cfg = format!(r#"{{ "listen": {{ "port": {port} }} }}"#);
            shared_router(&Config::parse(&cfg).unwrap())
        };
        // Routers from before the health check named a version.
        let old = r#"{"ok":true,"pid":1}"#.to_string();
        let new = format!(r#"{{"ok":true,"pid":2,"version":"{VERSION}"}}"#);
        let e = start(vec![old.clone()]).unwrap_err();
        assert!(e.contains("`mmate restart`"), "{e}");
        assert!(start(vec![new.clone()]).is_ok());
        // Upgraded a moment ago: the old one still answers while it hands over.
        assert!(start(vec![old.clone(), old.clone(), new.clone()]).is_ok());
        // A reply cut while it hands over is not another program on the port.
        assert!(start(vec![old, String::new(), new]).is_ok());

        let named = |version: &str| {
            let router = serde_json::json!({ "ok": true, "pid": 1, "version": version });
            not_outdated("127.0.0.1:1", &router, "0.19.0")
        };
        let e = named("0.18.0").unwrap_err();
        assert!(e.contains("older mmate (0.18.0)"), "{e}");
        assert!(named("0.19.0").is_ok());
        // By number, not by text.
        assert!(named("0.100.0").is_ok());
        assert!(named("0.9.0").is_err());
        // A build from source says nothing about its age.
        assert!(named("0.0.0-development").is_ok());
    }

    /// On a loaded machine a router took over a second to answer, and the launch called it another program.
    #[test]
    fn a_slow_or_silent_port_is_waited_for_and_another_program_is_not() {
        // Writes `reply` after `delay` and, with `keep`, holds every connection open. How long the launch took, and how
        // it ended.
        let start = |delay: Duration, reply: String, keep: bool| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let mut open = Vec::new();
                for mut s in listener.incoming().flatten() {
                    let mut request = [0u8; 256];
                    let _ = s.read(&mut request);
                    std::thread::sleep(delay);
                    let _ = s.write_all(reply.as_bytes());
                    if keep {
                        open.push(s);
                    }
                }
            });
            let cfg = format!(r#"{{ "listen": {{ "port": {port} }} }}"#);
            let asked = Instant::now();
            let ended = shared_router(&Config::parse(&cfg).unwrap());
            (asked.elapsed(), ended)
        };
        let router =
            format!("HTTP/1.1 200 OK\r\n\r\n{{\"ok\":true,\"pid\":2,\"version\":\"{VERSION}\"}}");
        let (_, ended) = start(Duration::from_millis(1500), router, true);
        assert!(ended.is_ok(), "{ended:?}");

        // Says something else, or closes without a word.
        for (reply, keep) in [("SSH-2.0-other\r\n", true), ("", false)] {
            let (took, ended) = start(Duration::ZERO, reply.into(), keep);
            assert!(took < WAIT / 2, "{reply:?} {took:?}");
            assert!(ended.unwrap_err().contains("another program"));
        }

        let (took, ended) = start(Duration::ZERO, String::new(), true);
        assert!(took >= WAIT && took < WAIT * 2, "{took:?}");
        assert!(ended.unwrap_err().contains("another program"));
    }

    /// Serves `listener` as a router whose health check says `body`, each time after `delay`.
    fn stand_in(
        listener: std::net::TcpListener,
        body: String,
        delay: impl Fn() -> Duration + Copy + Send + 'static,
    ) {
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let body = body.clone();
                std::thread::spawn(move || {
                    let _ = s.read(&mut [0u8; 256]);
                    std::thread::sleep(delay());
                    let _ = write!(s, "HTTP/1.1 200 OK\r\n\r\n{body}");
                });
            }
        });
    }

    #[test]
    fn a_router_that_exits_during_the_health_check_is_replaced() {
        let exiting = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = exiting.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = exiting.accept().unwrap();
            let _ = s.read(&mut [0u8; 256]);
            drop(exiting);
            // Another test's child holds a copy of the listener until it execs, so it can still accept for a moment.
            while connect(&format!("127.0.0.1:{port}")).is_ok() {
                std::thread::sleep(Duration::from_millis(10));
            }
            drop(s);
        });
        let cfg = Config::parse(&format!(r#"{{ "listen": {{ "port": {port} }} }}"#)).unwrap();
        let url = shared_router_by(&cfg, PATIENCE, |host_port| {
            let listener = std::net::TcpListener::bind(host_port).unwrap();
            let new = format!(r#"{{"ok":true,"pid":2,"version":"{VERSION}"}}"#);
            stand_in(listener, new, || Duration::ZERO);
            Ok(None)
        });
        assert!(url.is_ok(), "{url:?}");
    }

    #[test]
    fn an_older_router_that_answers_slowly_is_refused_at_the_deadline() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        stand_in(listener, r#"{"ok":true,"pid":1}"#.into(), || {
            Duration::from_millis(500)
        });
        let cfg = Config::parse(&format!(r#"{{ "listen": {{ "port": {port} }} }}"#)).unwrap();
        let asked = Instant::now();
        let e = shared_router_by(&cfg, Duration::from_secs(1), |_| Ok(None)).unwrap_err();
        assert!(e.contains("older mmate"), "{e}");
        // Sixty rounds would take 45 s.
        assert!(asked.elapsed() < WAIT, "{:?}", asked.elapsed());
    }

    /// The router started now may be an older mmate, from a stale record: it is not given the time to listen, or to
    /// be replaced, that a silent port gets.
    #[test]
    fn an_older_router_started_now_is_refused_after_sixty_checks() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let cfg = Config::parse(&format!(r#"{{ "listen": {{ "port": {port} }} }}"#)).unwrap();
        let asked = Instant::now();
        let e = shared_router_by(&cfg, PATIENCE, |host_port| {
            let listener = std::net::TcpListener::bind(host_port).unwrap();
            stand_in(listener, r#"{"ok":true,"pid":1}"#.into(), || Duration::ZERO);
            Ok(None)
        })
        .unwrap_err();
        assert!(e.contains("older mmate"), "{e}");
        assert!(asked.elapsed() < WAIT * 2, "{:?}", asked.elapsed());
    }

    /// A port below those `bind` hands out, so no other test's listener can be given it.
    const NOBODY: &str = r#"{ "listen": { "port": 1 } }"#;

    /// Where a refused connect is immediate, sixty checks were 15 s.
    #[cfg(unix)]
    #[test]
    fn a_router_that_never_listens_is_given_up_on_after_15_seconds() {
        let cfg = Config::parse(NOBODY).unwrap();
        let asked = Instant::now();
        let e = shared_router_by(&cfg, PATIENCE, |_| Ok(None)).unwrap_err();
        assert!(e.contains("within 15 seconds"), "{e}");
        assert!(asked.elapsed() < WAIT * 2, "{:?}", asked.elapsed());
    }

    /// Loading its config can keep a router from listening for longer than sixty short rounds take.
    #[cfg(windows)]
    #[test]
    fn a_router_started_now_may_be_long_to_listen() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let cfg = Config::parse(&format!(r#"{{ "listen": {{ "port": {port} }} }}"#)).unwrap();
        let url = shared_router_by(&cfg, PATIENCE, |host_port| {
            let host_port = host_port.to_string();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(35));
                let listener = std::net::TcpListener::bind(host_port).unwrap();
                let new = format!(r#"{{"ok":true,"pid":2,"version":"{VERSION}"}}"#);
                stand_in(listener, new, || Duration::ZERO);
            });
            Ok(None)
        });
        assert!(url.is_ok(), "{url:?}");
    }

    /// A router that failed before it listened never will, so nothing is waited for.
    #[test]
    fn a_router_that_stops_before_listening_is_reported_at_once() {
        let cfg = Config::parse(NOBODY).unwrap();
        let asked = Instant::now();
        let e = shared_router_by(&cfg, PATIENCE, |_| {
            // Any program that fails: this test binary, told something it does not know.
            Command::new(std::env::current_exe().unwrap())
                .arg("--no-such-option")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map(Some)
                .map_err(|e| e.to_string())
        })
        .unwrap_err();
        assert!(e.contains("stopped"), "{e}");
        assert!(asked.elapsed() < WAIT, "{:?}", asked.elapsed());
    }

    /// A router just started may be busy for long: one silent health check does not end the launch.
    #[test]
    fn a_router_started_now_may_answer_after_a_silent_health_check() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let cfg = Config::parse(&format!(r#"{{ "listen": {{ "port": {port} }} }}"#)).unwrap();
        // Stands in for the router: it listens at once and answers only once a whole health check has passed.
        let url = shared_router_by(&cfg, PATIENCE, |host_port| {
            let listener = std::net::TcpListener::bind(host_port).unwrap();
            let ready = Instant::now() + WAIT + Duration::from_secs(2);
            let new = format!(r#"{{"ok":true,"pid":2,"version":"{VERSION}"}}"#);
            stand_in(listener, new, move || {
                ready.saturating_duration_since(Instant::now())
            });
            Ok(None)
        });
        assert!(url.is_ok(), "{url:?}");
    }

    /// Stands in for an older mmate: it only says `mmate 0.0`, which is below every release and below the `0.0.0` of the
    /// build under test. A file of the repository, so no test holds it open for writing while another runs it.
    #[cfg(windows)]
    const OLDER: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        r"\tests\fixtures\older-mmate.cmd"
    );
    #[cfg(unix)]
    const OLDER: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/older-mmate");

    #[test]
    fn an_older_recorded_program_gives_way_to_this_one() {
        let old = PathBuf::from(OLDER);
        let me = process::exe_path().ok();
        assert_eq!(unless_older(old.clone(), "0.17.0", me.clone()), me);
        // Never the Desktop shim: run by its path, it is Claude Code.
        assert_eq!(
            unless_older(old.clone(), "0.17.0", Some("claude".into())),
            None
        );
        assert_eq!(unless_older(old.clone(), "0.0", me), Some(old));
        assert_eq!(older_program(Path::new("no-such-mmate"), "0.17.0"), None);
    }

    /// What a command is told about its environment: the changes made so far, as `(name, value)`.
    fn set(command: &Command) -> Vec<(String, Option<String>)> {
        command
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    /// A variable's value, found as Windows finds it: without regard to case.
    fn var(env: &[(String, Option<String>)], name: &str) -> Option<String> {
        env.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.clone())
    }

    /// Claude Code refuses Remote Control unless `ANTHROPIC_BASE_URL` is `api.anthropic.com` on port 80 or 443
    /// (checked with 2.1.352: the base URL of the router, of `api.anthropic.com:PORT` and of a lookalike all refuse).
    #[test]
    fn claude_code_is_told_it_talks_to_anthropic_and_the_router_is_its_proxy() {
        let mut command = Command::new("claude");
        route_through(&mut command, "http://127.0.0.1:8789");
        let env = set(&command);
        assert_eq!(
            var(&env, "ANTHROPIC_BASE_URL").as_deref(),
            Some("http://api.anthropic.com")
        );
        // Claude Code takes HTTPS_PROXY before HTTP_PROXY, for the plain-HTTP request to the API too (2.1.353), so
        // both are the router: a proxy of the user's own is the router's to use, not Claude Code's.
        for name in ["HTTP_PROXY", "HTTPS_PROXY"] {
            assert_eq!(
                var(&env, name).as_deref(),
                Some("http://127.0.0.1:8789"),
                "{name}"
            );
        }
        // Local servers (an MCP server, a dev server) are not sent through it, and nothing of the user's list is:
        // an entry that covers the API would send Claude Code to port 80 of Anthropic.
        assert_eq!(
            var(&env, "NO_PROXY").as_deref(),
            Some("localhost,127.0.0.1,::1,[::1]")
        );
        // Node's `fetch`, as the script of a session that reads ANTHROPIC_BASE_URL uses it, would else skip the proxy.
        assert_eq!(var(&env, "NODE_USE_ENV_PROXY").as_deref(), Some("1"));
        // Unix tells the spellings apart and reads one of them.
        #[cfg(unix)]
        for name in ["http_proxy", "https_proxy", "no_proxy"] {
            assert!(env.iter().any(|(k, _)| k == name), "{name}");
        }
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mmate-shim-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, file: &str, text: &str) {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    /// Claude Code applies the `env` of a settings file over the environment after it has started (the docs, and 2.1.353:
    /// with the router in the environment and a proxy in the file, 0 requests reached the router), so a proxy there
    /// takes the request, the login token with it, around the router, in clear text.
    #[test]
    fn a_proxy_in_the_settings_of_claude_code_is_found_where_claude_code_reads_it() {
        let root = folder("settings");
        let (user, managed) = (root.join("user"), root.join("managed"));
        let repo = root.join("repo");
        let cwd = repo.join("src/deep");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let found = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            settings_with_proxy(&cwd, &args, &user, &managed, false)
        };
        assert_eq!(found(&[]), None);

        // Settings that say nothing about a proxy, one that is not JSON, and an `env` that is not a block.
        write(
            &user,
            "settings.json",
            r#"{ "env": { "FOO": "1" }, "model": "x" }"#,
        );
        write(&repo, ".claude/settings.json", "{ not json");
        write(
            &managed,
            "managed-settings.json",
            r#"{ "env": "HTTPS_PROXY" }"#,
        );
        assert_eq!(found(&[]), None);

        // Each place, and a name in any case.
        let proxy = r#"{ "env": { "Https_Proxy": "http://corp:3128" } }"#;
        for (dir, file) in [
            (&user, "settings.json"),
            (&managed, "managed-settings.json"),
            (&managed, "managed-settings.d/20-network.json"),
            // The shared file is read from the working directory, the local one also from the repository root.
            (&cwd, ".claude/settings.json"),
            (&cwd, ".claude/settings.local.json"),
            (&repo, ".claude/settings.local.json"),
            // The global config, beside the user folder, and the older one inside it.
            (&root, ".claude.json"),
            (&user, ".config.json"),
        ] {
            write(dir, file, proxy);
            let at = found(&[]).unwrap_or_else(|| panic!("{file} was not found"));
            assert!(at.replace('\\', "/").ends_with(file), "{at}");
            std::fs::remove_file(dir.join(file)).unwrap();
            assert_eq!(found(&[]), None, "{file}");
        }
        // With `CLAUDE_CONFIG_DIR` set, the global config is inside that folder.
        write(&user, ".claude.json", proxy);
        assert_eq!(found(&[]), None);
        assert!(settings_with_proxy(&cwd, &[], &user, &managed, true).is_some());
        std::fs::remove_file(user.join(".claude.json")).unwrap();
        // The shared file in the root of the repository is not read from a folder under it.
        write(&repo, ".claude/settings.json", proxy);
        assert_eq!(found(&[]), None);
        // `NO_PROXY` alone counts: one that covers the API sends Claude Code to port 80 of Anthropic.
        write(
            &user,
            "settings.json",
            r#"{ "env": { "no_proxy": "anthropic.com" } }"#,
        );
        assert!(found(&[]).is_some());
        std::fs::remove_file(user.join("settings.json")).unwrap();

        // A file that starts with a byte order mark, which PowerShell 5 and Notepad write and Claude Code applies
        // (measured with 2.1.353: the same 12 requests to the file's proxy), is not missed.
        write(&user, "settings.json", &format!("\u{feff}{proxy}"));
        assert!(found(&[]).is_some());
        std::fs::remove_file(user.join("settings.json")).unwrap();

        // A worktree keeps its `.git` as a file that points into the main checkout, where Claude Code keeps the local file.
        let main = root.join("main");
        let tree = root.join("tree");
        std::fs::create_dir_all(main.join(".git/worktrees/tree")).unwrap();
        std::fs::create_dir_all(&tree).unwrap();
        write(
            &tree,
            ".git",
            &format!("gitdir: {}\n", main.join(".git/worktrees/tree").display()),
        );
        write(&main, ".claude/settings.local.json", proxy);
        let from_tree = settings_with_proxy(&tree, &[], &user, &managed, false);
        assert!(from_tree.is_some_and(|at| at.contains("main")));
        assert_eq!(
            main_checkout("gitdir: /a/b/.git/worktrees/c\n"),
            Some(PathBuf::from("/a/b"))
        );
        assert_eq!(
            main_checkout(r"gitdir: C:\a\b\.git\worktrees\c"),
            Some(PathBuf::from("C:/a/b"))
        );
        assert_eq!(main_checkout("gitdir: /a/b/.git/modules/c"), None);

        // `--settings`: inline JSON or a file, both spellings.
        assert_eq!(
            found(&["--settings", r#"{ "env": { "HTTP_PROXY": "x" } }"#]).as_deref(),
            Some("`--settings`")
        );
        assert!(found(&[r#"--settings={"env":{"NO_PROXY":"x"}}"#]).is_some());
        assert_eq!(found(&["--settings", r#"{ "model": "x" }"#]), None);
        write(&cwd, "extra.json", proxy);
        assert!(
            found(&["--settings", "extra.json"])
                .unwrap()
                .ends_with("extra.json")
        );
        assert!(found(&["--settings=extra.json"]).is_some());
        // A flag with no value after it, and one that is only named alike.
        assert_eq!(found(&["--settings"]), None);
        assert_eq!(found(&["--settings-file", "extra.json"]), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Only the router's own address and, through the proxy, `http://api.anthropic.com` keep a session on mmate
    /// (measured with 2.1.358: any other value, an empty one included, took it around the router).
    #[test]
    fn a_setting_that_would_take_claude_code_around_the_router_is_found() {
        let root = folder("around");
        let (user, managed) = (root.join("user"), root.join("managed"));
        let listen = Listen::default();
        let found_with = |args: &[&str], proxied: bool, shell: &[(&str, &str)]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            let env = |k: &str| {
                let set = shell.iter().find(|(name, _)| *name == k);
                set.map(|(_, value)| value.to_string())
            };
            stays_on_the_router(&root, &args, &user, &managed, env, |base| {
                reaches_the_router(base, &listen, proxied)
            })
            .err()
        };
        let found = |args: &[&str], proxied: bool| found_with(args, proxied, &[]);
        let base = |url: &str| format!(r#"{{ "env": {{ "ANTHROPIC_BASE_URL": "{url}" }} }}"#);
        assert_eq!(found(&[], true), None);

        for url in ["http://127.0.0.1:8789", "http://localhost:8789/"] {
            write(&user, "settings.json", &base(url));
            assert_eq!((found(&[], true), found(&[], false)), (None, None), "{url}");
        }
        write(&user, "settings.json", &base("http://API.anthropic.com/"));
        assert_eq!(found(&[], true), None);
        // With the router as the base URL, that is Anthropic's own port 80.
        assert!(found(&[], false).is_some());
        for url in [
            "",
            "https://api.anthropic.com",
            "http://gateway",
            "http://api.anthropic.com.example",
            "http://api.anthropic.com@example",
            "http://127.0.0.1:1",
        ] {
            write(&user, "settings.json", &base(url));
            let why = found(&[], true).unwrap_or_else(|| panic!("{url:?} was not found"));
            assert!(
                why.contains("settings.json sets ANTHROPIC_BASE_URL"),
                "{why}"
            );
        }

        // The value in effect counts: a project file outranks the user's, `--settings` both, managed settings all.
        let ok = base("http://api.anthropic.com");
        write(&root, ".claude/settings.json", &ok);
        assert_eq!(found(&[], true), None);
        let gateway = base("http://gateway");
        let why = found(&["--settings", &ok, "--settings", &gateway], true).unwrap();
        assert!(why.starts_with("`--settings` sets "), "{why}");
        assert_eq!(
            found(&["--settings", &gateway, "--settings", &ok], true),
            None
        );
        write(&root, "mine.json", &gateway);
        assert!(found(&["--settings=mine.json"], true).is_some());
        write(&managed, "managed-settings.json", &ok);
        assert_eq!(found(&["--settings", &gateway], true), None);
        std::fs::remove_file(managed.join("managed-settings.json")).unwrap();
        std::fs::remove_file(root.join(".claude/settings.json")).unwrap();
        std::fs::remove_file(user.join("settings.json")).unwrap();

        // The global config, and a cloud provider.
        write(
            &root,
            ".claude.json",
            r#"{ "env": { "CLAUDE_CODE_USE_BEDROCK": "1" } }"#,
        );
        let why = found(&[], true).unwrap();
        assert!(
            why.contains(".claude.json sets CLAUDE_CODE_USE_BEDROCK"),
            "{why}"
        );
        write(
            &user,
            "settings.json",
            r#"{ "env": { "CLAUDE_CODE_USE_BEDROCK": "0" } }"#,
        );
        assert_eq!(found(&[], true), None);

        // The environment's cloud switches stay, unless a setting turns them off; its base URL is replaced.
        let vertex = [("CLAUDE_CODE_USE_VERTEX", "1")];
        let why = found_with(&[], true, &vertex).unwrap();
        assert!(
            why.starts_with("your environment sets CLAUDE_CODE_USE_VERTEX"),
            "{why}"
        );
        let shell = [
            ("CLAUDE_CODE_USE_BEDROCK", "1"),
            ("ANTHROPIC_BASE_URL", "http://gateway"),
        ];
        assert_eq!(found_with(&[], true, &shell), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// What Claude Code takes from settings depends on what started it, and only some values turn a switch on (both
    /// measured with 2.1.358, ADR 0031).
    #[test]
    fn what_claude_code_ignores_does_not_stop_the_launch() {
        let root = folder("host");
        let (user, managed) = (root.join("user"), root.join("managed"));
        let found = |shell: &[(&str, &str)]| {
            let env = |k: &str| {
                let set = shell.iter().find(|(name, _)| *name == k);
                set.map(|(_, value)| value.to_string())
            };
            stays_on_the_router(&root, &[], &user, &managed, env, |_| false).err()
        };
        let set =
            |variable: &str, value: &str| format!(r#"{{ "env": {{ "{variable}": "{value}" }} }}"#);
        let desktop = [("CLAUDE_CODE_ENTRYPOINT", "claude-desktop")];
        let host = [("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST", "1")];

        write(
            &user,
            "settings.json",
            &set("ANTHROPIC_BASE_URL", "http://gateway"),
        );
        assert_eq!((found(&desktop), found(&host)), (None, None));
        assert!(found(&[]).is_some());
        assert!(found(&[("CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST", "0")]).is_some());
        assert!(found(&[("CLAUDE_CODE_ENTRYPOINT", "claude-vscode")]).is_some());
        write(
            &managed,
            "managed-settings.json",
            &set("ANTHROPIC_BASE_URL", "http://gateway"),
        );
        assert!(found(&desktop).is_some() && found(&host).is_some());
        std::fs::remove_file(managed.join("managed-settings.json")).unwrap();

        write(&user, "settings.json", &set("CLAUDE_CODE_USE_BEDROCK", "1"));
        assert!(found(&desktop).is_some());
        assert_eq!(found(&host), None);
        // A Desktop session takes no switch of a project's, not even one that would turn yours off.
        write(
            &root,
            ".claude/settings.json",
            &set("CLAUDE_CODE_USE_BEDROCK", "0"),
        );
        assert!(found(&desktop).is_some());
        assert_eq!(found(&[]), None);
        std::fs::remove_file(user.join("settings.json")).unwrap();
        write(
            &root,
            ".claude/settings.json",
            &set("CLAUDE_CODE_USE_BEDROCK", "1"),
        );
        assert_eq!(found(&desktop), None);
        assert!(found(&[]).is_some());
        // The environment's switches are the host's own.
        assert!(found(&[host[0], ("CLAUDE_CODE_USE_VERTEX", "1")]).is_some());
        std::fs::remove_file(root.join(".claude/settings.json")).unwrap();

        for value in ["1", "true", "TRUE", " yes ", "on"] {
            assert!(
                found(&[("CLAUDE_CODE_USE_BEDROCK", value)]).is_some(),
                "{value:?}"
            );
        }
        for value in ["", "0", "false", "off", "no", "2", "enabled"] {
            assert_eq!(
                found(&[("CLAUDE_CODE_USE_BEDROCK", value)]),
                None,
                "{value:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `--setting-sources` drops the user's and the project's files it does not list, never the global config (2.1.358).
    #[test]
    fn a_settings_file_claude_code_skips_does_not_stop_the_launch() {
        let root = folder("sources");
        let (user, managed) = (root.join("user"), root.join("managed"));
        let found = |args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            stays_on_the_router(&root, &args, &user, &managed, |_| None, |_| false).is_err()
        };
        let bedrock = r#"{ "env": { "CLAUDE_CODE_USE_BEDROCK": "1" } }"#;
        for (folder, file, source) in [
            (&user, "settings.json", "user"),
            (&root, ".claude/settings.json", "project"),
            (&root, ".claude/settings.local.json", "local"),
        ] {
            write(folder, file, bedrock);
            assert!(
                found(&[]) && found(&["--setting-sources", source]),
                "{source}"
            );
            assert!(found(&[
                "--setting-sources=",
                "--setting-sources",
                &format!("x, {source}")
            ]));
            assert!(found(&["--", "--setting-sources", ""]));
            assert!(!found(&["--setting-sources", ""]), "{source}");
            assert!(!found(&["--setting-sources="]), "{source}");
            std::fs::remove_file(folder.join(file)).unwrap();
        }
        // The global config, beside the folder without `CLAUDE_CONFIG_DIR`.
        write(&root, ".claude.json", bedrock);
        assert!(found(&["--setting-sources", ""]));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Claude Code reads JSON that serde does not, and UTF-16: none of it passes unseen (2.1.358).
    #[test]
    fn a_settings_file_serde_cannot_parse_does_not_pass_unseen() {
        let root = folder("unread");
        let (user, managed) = (root.join("user"), root.join("managed"));
        let found = || stays_on_the_router(&root, &[], &user, &managed, |_| None, |_| false).err();
        let bedrock = r#""env": { "CLAUDE_CODE_USE_BEDROCK": "1" }"#;
        let named = |why: Option<String>| {
            why.is_some_and(|why| why.contains("sets CLAUDE_CODE_USE_BEDROCK"))
        };
        // `env` is read by itself when the rest cannot be.
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        for other in [
            r#""x": "\ud83d""#,
            r#""x": 1e400"#,
            &format!(r#""x": {deep}"#),
        ] {
            write(&user, "settings.json", &format!("{{ {other}, {bedrock} }}"));
            assert!(named(found()), "{other}");
        }
        let mut latin1 = b"{ \"x\": \"\xe9\", ".to_vec();
        latin1.extend(format!("{bedrock} }}").bytes());
        let mut wide = vec![0xff, 0xfe];
        wide.extend(
            format!("{{ {bedrock} }}")
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        for bytes in [latin1, wide] {
            std::fs::write(user.join("settings.json"), bytes).unwrap();
            assert!(named(found()));
        }
        // `env` itself cannot be read.
        write(&user, "settings.json", r#"{ "env": { "X": "\ud83d" } }"#);
        assert!(found().unwrap().starts_with("mmate cannot read "));
        // Broken JSON Claude Code ignores too.
        for broken in [
            format!("{{ {bedrock}, }}"),
            format!("{{ {bedrock}"),
            format!("{{ // c\n {bedrock} }}"),
            format!("{{ \"x\": NaN, {bedrock} }}"),
            format!("{{ \"x\": \"\t\", {bedrock} }}"),
        ] {
            write(&user, "settings.json", &broken);
            assert_eq!(found(), None, "{broken}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Claude Code takes one proxy for everything, `HTTPS_PROXY` before `HTTP_PROXY` before `ALL_PROXY` (2.1.353: each
    /// alone and in pairs, 12 requests each to the one it took; a SOCKS `ALL_PROXY` is not used). The router follows it
    /// for its tunnels. Where it cannot open one (SOCKS, or a proxy reached over TLS), Claude Code keeps the router as its
    /// base URL, as it was before, instead of getting a 502 for every HTTPS request.
    #[test]
    fn a_proxy_the_router_cannot_open_a_tunnel_through_keeps_the_router_out() {
        let nothing = std::env::temp_dir().join("mmate-shim-no-settings");
        let why = |vars: &[(&str, &str)]| {
            let env = |k: &str| {
                vars.iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| v.to_string())
            };
            proxy_that_keeps_the_router_out(&nothing, &[], &nothing, &nothing, env)
        };
        assert_eq!(why(&[]), None);
        // `http://` and a host and port with no scheme, which Claude Code takes for the same, are the router's to use.
        assert_eq!(why(&[("HTTPS_PROXY", "http://corp:3128")]), None);
        assert_eq!(why(&[("HTTP_PROXY", "corp:3128")]), None);
        assert_eq!(why(&[("ALL_PROXY", "HTTP://u:p@corp:3128")]), None);
        // The first one Claude Code takes is the one that counts.
        assert_eq!(
            why(&[
                ("HTTP_PROXY", "http://corp"),
                ("ALL_PROXY", "socks5://corp:1080")
            ]),
            None
        );
        let tls = why(&[("HTTPS_PROXY", "https://corp:3128")]).unwrap();
        assert!(tls.contains("HTTPS_PROXY is a https:// proxy"), "{tls}");
        let socks = why(&[("HTTPS_PROXY", "http://a"), ("ALL_PROXY", "socks5://b")]);
        assert_eq!(socks, None);
        let socks = why(&[("ALL_PROXY", "socks5h://u:secret@corp:1080")]).unwrap();
        assert!(socks.contains("ALL_PROXY is a socks5h:// proxy"), "{socks}");
        // What the user's password is never in what is printed.
        assert!(!socks.contains("secret"), "{socks}");
    }

    /// A router started inside a session finds that session's `HTTP_PROXY` and `HTTPS_PROXY`, which are itself: it
    /// would open what it sends through itself (6,620 connections in a few seconds, measured with `HTTP_PROXY` alone).
    #[test]
    fn a_router_started_inside_a_session_does_not_inherit_itself_as_its_proxy() {
        let mut command = Command::new("mmate");
        let env = |k: &str| match k {
            "HTTP_PROXY" | "https_proxy" => Some("http://127.0.0.1:8789".to_string()),
            "ALL_PROXY" => Some("http://localhost:8789/".to_string()),
            // A proxy of the user's, even on the same port number of another host.
            "HTTPS_PROXY" => Some("http://corp:8789".to_string()),
            _ => None,
        };
        without_itself(&mut command, "127.0.0.1:8789", env);
        let removed: Vec<String> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().to_lowercase())
            .collect();
        // Unix tells `HTTPS_PROXY` from `https_proxy`: the one that is the user's own is kept. Windows does not.
        let mut want = vec!["http_proxy", "https_proxy", "all_proxy"];
        if !cfg!(windows) {
            assert!(removed.len() == 3, "{removed:?}");
        } else {
            want.retain(|name| *name != "https_proxy");
        }
        for name in want {
            assert!(removed.iter().any(|r| r == name), "{name}: {removed:?}");
        }
        // `HTTPS_PROXY` of the user's, which names another host, is not among what is taken out on Unix.
        #[cfg(unix)]
        assert!(
            command
                .get_envs()
                .all(|(name, value)| name != "HTTPS_PROXY" || value.is_some())
        );
    }

    fn cfg() -> Config {
        Config::parse(r#"{"sources": {"codex": false}, "providers": {"g":{"api":"messages","baseUrl":"http://x"}}, "models": {"glm":{"provider":"g","id":"vendor/glm","context":256000},"flash":{"provider":"g","id":"vendor/flash"}},
            "harnesses": {"claude":{"models":{"claude-haiku-4-5-20251001":"glm","claude-fable-5-1":"flash"}}}}"#)
            .unwrap()
    }

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn finds_the_handle_behind_a_model_argument() {
        let c = cfg();
        assert_eq!(
            launch_model(
                &os(&["--effort=low", "--model=claude-haiku-4-5-20251001", "-p"]),
                &c,
                None
            )
            .as_deref(),
            Some("glm")
        );
        assert_eq!(
            launch_model(&os(&["--model", "claude-fable-5-1", "x"]), &c, None).as_deref(),
            Some("flash")
        );
        assert_eq!(
            launch_model(&os(&["--model=glm"]), &c, None).as_deref(),
            Some("glm")
        );
        // The handle itself, too.
        assert_eq!(
            launch_model(&os(&["--model=glm"]), &c, None).as_deref(),
            Some("glm")
        );
    }

    #[test]
    fn a_profile_answers_the_launched_claude_model() {
        let mut c = cfg();
        c.profiles.insert(
            "u".into(),
            serde_json::from_str(r#"{ "model": "flash", "models": { "opus": "glm" } }"#).unwrap(),
        );
        let picked = |model| launch_model(&os(&["--model", model]), &c, c.profiles.get("u"));
        assert_eq!(picked("sonnet").as_deref(), Some("flash"));
        assert_eq!(picked("claude-opus-5-5").as_deref(), Some("glm"));
        assert_eq!(picked("glm").as_deref(), Some("glm"));
    }

    #[test]
    fn other_models_and_values_are_left_alone() {
        let c = cfg();
        assert_eq!(
            launch_model(&os(&["--model=claude-sonnet-5-5"]), &c, None),
            None
        );
        assert_eq!(
            launch_model(
                &os(&[
                    "--model=claude-sonnet-5-5",
                    "--append-system-prompt",
                    "claude-fable-5-1"
                ]),
                &c,
                None
            ),
            None
        );
    }

    thread_local! {
        /// Set by a test to run as on a file system without hard links.
        pub(super) static NO_HARD_LINKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Desktop's record of the original it installed.
    const DESKTOP: &str = r#"{"sha256":"22c6","size":381035680}"#;

    /// A folder as Desktop leaves it: a stand-in original and its `.payload`.
    fn desktop(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("mmate-payload-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join("claude");
        std::fs::write(&binary, b"the original").unwrap();
        std::fs::write(payload_of(&binary), DESKTOP).unwrap();
        (dir, binary)
    }

    fn text(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// Nothing moved: the original in place, Desktop's record as it was, no staged copy left.
    fn untouched(binary: &Path) {
        assert_eq!(text(binary), "the original");
        assert_eq!(text(&payload_of(binary)), DESKTOP);
        assert!(!original_of(binary).exists());
        assert!(!PathBuf::from(format!("{}.new", binary.display())).exists());
    }

    #[test]
    fn an_update_of_a_shim_from_before_payload_keeps_desktops_record() {
        let (dir, binary) = desktop("older");
        // An older shim replaced the binary and left `.payload` as Desktop wrote it.
        std::fs::write(original_of(&binary), b"the original").unwrap();
        std::fs::write(&binary, MARKER).unwrap();
        assert_eq!(install(&binary, true), Ok("updated"));
        assert_eq!(text(&saved_payload(&binary)), DESKTOP);
        assert_ne!(text(&payload_of(&binary)), DESKTOP);
        uninstall(&binary, true).unwrap();
        assert_eq!(text(&payload_of(&binary)), DESKTOP);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_record_that_cannot_be_saved_stops_the_install() {
        let (dir, binary) = desktop("save");
        std::fs::create_dir(saved_payload(&binary)).unwrap();
        let e = install(&binary, true).unwrap_err();
        assert!(e.starts_with("cannot write"), "{e}");
        untouched(&binary);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_record_that_cannot_be_written_stops_the_install() {
        let (dir, binary) = desktop("write");
        let payload = payload_of(&binary);
        let mut readonly = std::fs::metadata(&payload).unwrap().permissions();
        readonly.set_readonly(true);
        std::fs::set_permissions(&payload, readonly).unwrap();
        // Root writes anyway: nothing to test there.
        if std::fs::OpenOptions::new()
            .write(true)
            .open(&payload)
            .is_err()
        {
            let e = install(&binary, true).unwrap_err();
            assert!(e.starts_with("cannot write"), "{e}");
            untouched(&binary);
        }
        for file in [payload, saved_payload(&binary)] {
            if let Ok(m) = std::fs::metadata(&file) {
                let mut writable = m.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                writable.set_readonly(false);
                let _ = std::fs::set_permissions(&file, writable);
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_swap_that_fails_puts_desktops_record_back() {
        let (dir, binary) = desktop("swap");
        // Gone between the look and the move, as Desktop's cleanup can do.
        std::fs::remove_file(&binary).unwrap();
        let e = install(&binary, true).unwrap_err();
        assert!(e.starts_with("cannot keep a copy of"), "{e}");
        assert_eq!(text(&payload_of(&binary)), DESKTOP);
        assert!(!binary.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Windows refuses to move a file another program holds without sharing delete: the update of a
    /// shim fails at the swap, and the old shim's record must still describe the old shim.
    #[cfg(windows)]
    #[test]
    fn an_update_that_cannot_replace_the_shim_leaves_its_record() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, binary) = desktop("busy");
        std::fs::write(original_of(&binary), b"the original").unwrap();
        std::fs::write(&binary, MARKER).unwrap();
        std::fs::write(saved_payload(&binary), DESKTOP).unwrap();
        let old = r#"{"sha256":"the old shim","size":17}"#;
        std::fs::write(payload_of(&binary), old).unwrap();
        // FILE_SHARE_READ only.
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&binary)
            .unwrap();
        let e = install(&binary, true).unwrap_err();
        drop(held);
        assert!(e.starts_with("cannot replace"), "{e}");
        assert_eq!(text(&payload_of(&binary)), old);
        assert_eq!(text(&saved_payload(&binary)), DESKTOP);
        assert_eq!(text(&binary), MARKER);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An antivirus can open a file sharing nothing: the shim must not then be taken for an original, and moved over
    /// the one kept beside it.
    #[cfg(windows)]
    #[test]
    fn an_install_that_cannot_read_the_binary_leaves_the_original_kept() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, binary) = desktop("unread");
        std::fs::write(original_of(&binary), b"the original").unwrap();
        std::fs::write(&binary, MARKER).unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&binary)
            .unwrap();
        let e = install(&binary, true).unwrap_err();
        drop(held);
        assert!(e.starts_with("cannot read"), "{e}");
        assert_eq!(text(&original_of(&binary)), "the original");
        assert_eq!(text(&binary), MARKER);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn without_hard_links_the_original_is_copied_whole_or_not_at_all() {
        NO_HARD_LINKS.set(true);
        let (dir, binary) = desktop("copy");
        // The name the copy is made under is taken: the copy fails, and there is no `.real` to pass for one.
        let part = PathBuf::from(format!("{}.new", original_of(&binary).display()));
        std::fs::create_dir(&part).unwrap();
        let e = install(&binary, true).unwrap_err();
        assert!(e.starts_with("cannot keep a copy of"), "{e}");
        untouched(&binary);
        std::fs::remove_dir(&part).unwrap();

        assert_eq!(install(&binary, true), Ok("installed"));
        assert_eq!(text(&original_of(&binary)), "the original");
        assert!(!part.exists());
        assert_eq!(install(&binary, true), Ok("updated"));
        assert_eq!(uninstall(&binary, true), Ok("restored"));
        assert_eq!(text(&binary), "the original");
        assert_eq!(text(&payload_of(&binary)), DESKTOP);
        NO_HARD_LINKS.set(false);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A swap stopped between its two renames leaves only `.real`.
    #[test]
    fn install_and_uninstall_put_back_an_original_left_alone() {
        let (dir, binary) = desktop("alone");
        assert_eq!(install(&binary, true), Ok("installed"));
        std::fs::remove_file(&binary).unwrap();
        assert_eq!(install(&binary, true), Ok("installed"));
        assert_eq!(text(&original_of(&binary)), "the original");
        assert_eq!(text(&saved_payload(&binary)), DESKTOP);
        std::fs::remove_file(&binary).unwrap();
        assert_eq!(uninstall(&binary, true), Ok("restored"));
        assert_eq!(text(&binary), "the original");
        assert_eq!(text(&payload_of(&binary)), DESKTOP);
        assert!(!original_of(&binary).exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn install_records_the_binary_where_the_shim_reads_it() {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            // SAFETY: runs once before any assertion reads the variable back.
            unsafe {
                std::env::set_var(
                    "MMATE_STATE",
                    std::env::temp_dir().join(format!("mmate-shim-{}", std::process::id())),
                );
            }
        });
        let _ = std::fs::remove_file(state_dir().join("bin"));
        assert_eq!(recorded_bin(), None);
        record_bin().unwrap();
        assert_eq!(recorded_bin(), std::env::current_exe().ok());
        // Removed since, as a version manager does with an old version.
        std::fs::write(state_dir().join("bin"), "/no/such/mmate").unwrap();
        assert_eq!(recorded_bin(), None);
        // Older than the running one, as after an upgrade.
        std::fs::write(state_dir().join("bin"), OLDER).unwrap();
        assert_eq!(recorded_bin(), process::exe_path().ok());
        let _ = std::fs::remove_file(state_dir().join("bin"));
    }

    #[test]
    fn a_session_that_is_not_limited_drops_the_limits_its_parent_set_and_keeps_the_users() {
        use std::ffi::OsStr;
        let value = |c: &Command, k: &str| {
            c.get_envs()
                .find(|(n, _)| *n == OsStr::new(k))
                .map(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
        };
        let mut limited = Command::new("claude");
        context_env(&mut limited, Some(128000), |_| None);
        assert_eq!(
            value(&limited, "CLAUDE_CODE_AUTO_COMPACT_WINDOW"),
            Some(Some("128000".into()))
        );
        assert_eq!(value(&limited, LIMIT_MARK), Some(Some("128000".into())));
        // The parent's limits are in this process's environment: native takes back what the shim set.
        let parent = |k: &str| match k {
            "MMATE_CONTEXT_LIMIT" | "CLAUDE_CODE_AUTO_COMPACT_WINDOW" => Some("128000".to_string()),
            "CLAUDE_CODE_MAX_CONTEXT_TOKENS" => Some("500000".to_string()), // the user's own
            _ => None,
        };
        let mut native = Command::new("claude");
        context_env(&mut native, None, parent);
        assert_eq!(
            value(&native, "CLAUDE_CODE_AUTO_COMPACT_WINDOW"),
            Some(None),
            "removed"
        );
        assert_eq!(value(&native, LIMIT_MARK), Some(None));
        assert_eq!(
            value(&native, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"),
            None,
            "the user's own value stays"
        );
        // Nothing inherited, nothing to do.
        let mut plain = Command::new("claude");
        context_env(&mut plain, None, |_| None);
        assert_eq!(plain.get_envs().count(), 0);
    }
}
