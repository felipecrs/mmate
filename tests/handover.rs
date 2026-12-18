//! A router replaced on disk hands its listening socket to the new binary, so the port is never
//! unserved while sessions use it. This drives the real binary the way `cargo install` does:
//! start a router, hold a session registration, replace the binary on disk, and watch.
//! Nothing here talks to a provider.

use mmate::process;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The binary this test was built with, which is what `cargo install` puts on disk.
const BUILT: &str = env!("CARGO_BIN_EXE_mmate");

/// A router's own name, which makes it answer `serve` instead of acting as a shim.
fn router_name() -> &'static str {
    #[cfg(windows)]
    {
        "mmate.exe"
    }
    #[cfg(not(windows))]
    {
        "mmate"
    }
}

struct Setup {
    dir: PathBuf,
    config: PathBuf,
    state: PathBuf,
    port: u16,
}

impl Drop for Setup {
    fn drop(&mut self) {
        // The routers are gone by then; whatever is still locked is left behind.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A copy of the binary under a folder of its own, with a config that listens on a free port.
fn setup() -> Setup {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stamp = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "mmate José & Ana ñ -handover-{}-{stamp}",
        std::process::id()
    ));
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    put(&dir.join(router_name()), std::fs::read(BUILT).unwrap());

    // Freed right away, so the router can take it.
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = dir.join("config.jsonc");
    std::fs::write(
        &config,
        format!(r#"{{ "listen": {{ "port": {port} }}, "auditLog": "" }}"#),
    )
    .unwrap();
    Setup {
        dir,
        config,
        state,
        port,
    }
}

/// Writes `bytes` as a router program at `exe`.
fn put(exe: &Path, bytes: Vec<u8>) {
    std::fs::write(exe, bytes).unwrap();
    // A program file, which only matters where the system checks before running it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn start(setup: &Setup) -> Child {
    process::detached(Command::new(setup.dir.join(router_name())))
        .args(["serve", "--on-demand"])
        .env("MMATE_CONFIG", &setup.config)
        .env("MMATE_STATE", &setup.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

// TRACE-TEMP
fn mark(m: &str) {
    if let Some(p) = std::env::var_os("MMATE_TRACE")
        && let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
    {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            % 1_000_000;
        let _ = writeln!(f, "{ms:>7} TEST {m}");
    }
}
static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
fn why(r: &str) {
    let mut last = LAST.lock().unwrap();
    if *last != r {
        *last = r.to_string();
        mark(&format!("probe: {r}"));
    }
}

/// One request to the router, as the shim makes it: a reply starting `HTTP/1.1 2` means it answers.
fn answers(port: u16) -> bool {
    let mut stream = match TcpStream::connect(("127.0.0.1", port)) {
        Ok(s) => s,
        Err(e) => {
            why(&format!("connect failed: {e}"));
            return false;
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let request =
        format!("GET /__healthz HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\nconnection: close\r\n\r\n");
    if let Err(e) = stream.write_all(request.as_bytes()) {
        why(&format!("write failed: {e}"));
        return false;
    }
    let mut head = [0u8; 12];
    let mut filled = 0;
    while filled < head.len() {
        match stream.read(&mut head[filled..]) {
            Ok(0) => {
                why(&format!("closed after {filled} bytes"));
                break;
            }
            Err(e) => {
                why(&format!("read failed after {filled} bytes: {e}"));
                break;
            }
            Ok(n) => filled += n,
        }
    }
    let ok = head.starts_with(b"HTTP/1.1 2");
    if ok {
        why("answers");
    }
    ok
}

/// Holds the registration a session's shim holds, which keeps the router from idling out.
fn register(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let request = format!("GET /__register HTTP/1.1\r\nhost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).unwrap();
    stream
}

/// Waits until `condition` holds, for at most `limit`.
fn within(limit: Duration, what: &str, mut condition: impl FnMut() -> bool) {
    let started = Instant::now();
    while !condition() {
        assert!(
            started.elapsed() < limit,
            "{what} did not happen within {limit:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_replaced_router_hands_its_listener_to_the_new_binary() {
    let setup = setup();
    let port = setup.port;
    let exe = setup.dir.join(router_name());
    let mut first = start(&setup);
    mark(&format!("first router started pid={}", first.id()));
    within(Duration::from_secs(10), "the first router starting", || {
        answers(port)
    });
    mark("first router answers");

    let mut registration = register(port);
    // A registration takes a moment to be counted: without it the router could idle out.
    std::thread::sleep(Duration::from_millis(1500));

    // `cargo install` on a running router: Windows will not overwrite a running program's file,
    // so the old one is renamed away and the new one takes its path. The router notices the
    // binary's new modification time and hands over its listener.
    //
    // The new binary is made ready under another name and takes its path only complete, with the
    // modification time it is to be seen with. Written in place and touched afterwards, the router's
    // check, which runs every two seconds and fell just there on CI about four runs in ten, saw it
    // between the two and handed over to it, and a running program's file cannot be opened for
    // writing: the test waited for the successor to idle out, and then nothing was left to answer.
    let staged = setup.dir.join("staged");
    put(&staged, std::fs::read(BUILT).unwrap());
    mark("new binary written");
    // The new file may still be held for a moment (a virus scanner on CI), which Windows reports as
    // a sharing violation.
    let mut file = None;
    within(Duration::from_secs(60), "the new binary opening", || {
        file = std::fs::OpenOptions::new().write(true).open(&staged).ok();
        file.is_some()
    });
    let file = file.unwrap();
    mark("new binary opened for write");
    // A copy is written with the time of the writing, which is not the one the router started with
    // by much: a minute on is what no router started with.
    file.set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
        .unwrap();
    drop(file);
    let old = setup.dir.join("replaced");
    mark("renaming");
    std::fs::rename(&exe, &old).unwrap();
    within(
        Duration::from_secs(60),
        "the new binary taking its place",
        || std::fs::rename(&staged, &exe).is_ok(),
    );
    mark("modified time set");

    // The port stays served while the old router steps aside, and the sessions re-register. The
    // old router holds the port until the successor has run for a moment, so any successor that
    // merely tried to bind it would fail: only one that takes the passed socket can answer.
    let mut unserved = 0;
    let mut probes = 0;
    let started = Instant::now();
    while first.try_wait().unwrap().is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "the old router did not step aside"
        );
        probes += 1;
        // A connection the old router accepted just as it retired can be cut once; a port nobody
        // serves fails the second try too.
        unserved += usize::from(!answers(port) && !answers(port));
        std::thread::sleep(Duration::from_millis(50));
    }
    mark("old router exited");
    // The successor is the copied binary, run for the first time: a virus scanner on Windows CI can
    // hold it for much longer than a second, as it held the file open above.
    within(Duration::from_secs(60), "the successor answering", || {
        answers(port)
    });
    mark("successor answers");
    let _ = registration.set_read_timeout(Some(Duration::from_millis(200)));
    let mut buf = [0u8; 64];
    // Retiring closes every registration, so the successor counts them from zero. A reset, which
    // is how an aborted body arrives on Unix, ends it as surely as a clean close.
    within(
        Duration::from_secs(5),
        "the registration closing",
        || match registration.read(&mut buf) {
            Ok(0) => true,
            Ok(_) => false,
            Err(e) => !matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
        },
    );
    drop(registration);

    // With no session left, the successor exits by itself instead of staying around.
    within(Duration::from_secs(30), "the successor idling out", || {
        !answers(port)
    });
    assert!(
        probes > 0,
        "the old router stepped aside before it was watched"
    );
    assert_eq!(
        unserved, 0,
        "of {probes} probes, some found the port unserved"
    );
}
