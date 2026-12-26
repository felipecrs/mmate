//! Several editors and sessions start a router when none answers, at the same moment: the first to bind serves them
//! all, and the others must leave quietly (exit 0), not as a failure that makes their caller give up.

use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const MMATE: &str = env!("CARGO_BIN_EXE_mmate");

/// One test of this file at a time, on macOS. It has no `pipe2`, so std marks a new pipe close-on-exec only after
/// making it: a command another test starts in between keeps the pipe, and so does the router it starts. `output()`
/// then waits for that router to leave, 10 s or more, instead of for its own command.
// TODO: remove once https://github.com/rust-lang/rust/issues/95584 is fixed in the toolchain in use.
fn alone() -> Option<MutexGuard<'static, ()>> {
    static ONE: Mutex<()> = Mutex::new(());
    cfg!(target_os = "macos").then(|| ONE.lock().unwrap_or_else(PoisonError::into_inner))
}

#[test]
fn a_second_router_on_a_taken_port_exits_quietly() {
    let _alone = alone();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir =
        std::env::temp_dir().join(format!("mmate José & Ana ñ -serve-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.jsonc"),
        format!(r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "sources": {{ "codex": false }} }}"#),
    )
    .unwrap();
    let start = || {
        Command::new(MMATE)
            .args(["serve", "--on-demand"])
            .env("MMATE_CONFIG", dir.join("config.jsonc"))
            .env("MMATE_STATE", &dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut first = start();
    let up = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            up.elapsed() < Duration::from_secs(10),
            "the first router did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut second = start();
    let waited = Instant::now();
    let status = loop {
        if let Some(s) = second.try_wait().unwrap() {
            break s;
        }
        assert!(
            waited.elapsed() < Duration::from_secs(10),
            "the second router did not leave"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status}");
    let _ = first.kill();
    let _ = first.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

/// A config on a free private port, in a fresh folder that is also the state folder.
fn private(name: &str) -> (std::path::PathBuf, u16) {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir =
        std::env::temp_dir().join(format!("mmate José & Ana ñ -{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.jsonc"),
        format!(r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "sources": {{ "codex": false }} }}"#),
    )
    .unwrap();
    (dir, port)
}

fn mmate(dir: &std::path::Path, state: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(MMATE)
        .args(args)
        .env("MMATE_CONFIG", dir.join("config.jsonc"))
        .env("MMATE_STATE", state)
        .output()
        .unwrap()
}

fn text(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// `mmate start` starts the router when none answers and prints its address, and does the same again without
/// starting a second one. `mmate stop` stops only the router this state folder started.
#[test]
fn start_runs_one_router_and_stop_stops_only_its_own() {
    let _alone = alone();
    let (dir, port) = private("start");
    let first = mmate(&dir, &dir, &["start"]);
    assert!(first.status.success(), "{}", text(&first));
    let address = format!("http://127.0.0.1:{port}");
    assert_eq!(String::from_utf8_lossy(&first.stdout).trim(), address);
    let second = mmate(&dir, &dir, &["start"]);
    assert_eq!(String::from_utf8_lossy(&second.stdout).trim(), address);

    // The same port, another state folder: not its router to stop.
    let other = dir.join("other");
    let refused = mmate(&dir, &other, &["stop"]);
    assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
    assert!(
        text(&refused).starts_with("mmate: the router on 127.0.0.1:"),
        "{}",
        text(&refused)
    );
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());

    let stopped = mmate(&dir, &dir, &["stop"]);
    assert!(stopped.status.success(), "{}", text(&stopped));
    assert!(text(&stopped).contains("stopped the router"));
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    let again = mmate(&dir, &dir, &["stop"]);
    assert!(again.status.success());
    assert!(
        text(&again).contains("no router runs on"),
        "{}",
        text(&again)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A port another program holds fails at once, with the setting that fixes it, instead of waiting for a
/// router that can never bind it.
#[test]
fn a_port_held_by_another_program_fails_at_once() {
    let _alone = alone();
    let holder = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = holder.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in holder.incoming().flatten() {
            use std::io::{Read, Write};
            let mut s = s;
            let mut request = [0u8; 512];
            let _ = s.read(&mut request);
            let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n");
        }
    });
    let dir =
        std::env::temp_dir().join(format!("mmate José & Ana ñ -taken-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.jsonc"),
        format!(r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "sources": {{ "codex": false }} }}"#),
    )
    .unwrap();
    let asked = Instant::now();
    let out = mmate(&dir, &dir, &["start"]);
    assert!(asked.elapsed() < Duration::from_secs(5));
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out).contains(&format!(
            "port {port} is in use by another program; set \"listen\""
        )),
        "{}",
        text(&out)
    );
    let served = mmate(&dir, &dir, &["serve"]);
    assert_eq!(served.status.code(), Some(1));
    assert!(
        text(&served).contains(&format!(
            "127.0.0.1:{port} is in use; a router may already run"
        )),
        "{}",
        text(&served)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `mmate attach` is what the editor holds open: it prints the router's address, keeps running while its input is
/// open, and ends when the input closes, the way the editor ending closes it.
#[test]
fn attach_stays_while_its_input_is_open_and_ends_with_it() {
    use std::io::{BufRead, BufReader};
    let _alone = alone();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir =
        std::env::temp_dir().join(format!("mmate José & Ana ñ -attach-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.jsonc"),
        format!(r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "sources": {{ "codex": false }} }}"#),
    )
    .unwrap();
    let mut attach = Command::new(MMATE)
        .arg("attach")
        .env("MMATE_CONFIG", dir.join("config.jsonc"))
        .env("MMATE_STATE", &dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(attach.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line.trim(), format!("http://127.0.0.1:{port}"));
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        attach.try_wait().unwrap().is_none(),
        "it ended while its input was open"
    );
    // The editor ending closes the input.
    drop(attach.stdin.take());
    let waited = Instant::now();
    let status = loop {
        if let Some(s) = attach.try_wait().unwrap() {
            break s;
        }
        assert!(
            waited.elapsed() < Duration::from_secs(10),
            "it did not end with its input"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());
    // The router it started drains by itself once nothing is registered: wait for it to leave.
    let gone = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
        assert!(
            gone.elapsed() < Duration::from_secs(30),
            "the router did not drain after the last attach ended"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
