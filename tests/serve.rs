//! Several editors and sessions start a router when none answers, at the same moment: the first to bind serves them
//! all, and the others must leave quietly (exit 0), not as a failure that makes their caller give up.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MMATE: &str = env!("CARGO_BIN_EXE_mmate");

#[test]
fn a_second_router_on_a_taken_port_exits_quietly() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir = std::env::temp_dir().join(format!("mmate-serve-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.jsonc"),
        format!(r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "harnesses": {{ "codex": {{ "login": false }} }} }}"#),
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

/// `mmate up` is what editors call: it starts the router when none answers, prints its address, and does the same
/// again without starting a second one.
#[test]
fn up_starts_the_router_once_and_prints_where_it_is() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir = std::env::temp_dir().join(format!("mmate-up-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.jsonc"),
        format!(r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "harnesses": {{ "codex": {{ "login": false }} }} }}"#),
    )
    .unwrap();
    let up = || {
        Command::new(MMATE)
            .arg("up")
            .env("MMATE_CONFIG", dir.join("config.jsonc"))
            .env("MMATE_STATE", &dir)
            .output()
            .unwrap()
    };
    let first = up();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let address = format!("http://127.0.0.1:{port}");
    assert_eq!(String::from_utf8_lossy(&first.stdout).trim(), address);
    let second = up();
    assert_eq!(String::from_utf8_lossy(&second.stdout).trim(), address);
    // One router answers, and it is a single process: stop it by the pid it reports.
    let reply = std::net::TcpStream::connect(("127.0.0.1", port)).and_then(|mut s| {
        use std::io::{Read, Write};
        s.write_all(b"GET /__healthz HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")?;
        let mut text = String::new();
        s.read_to_string(&mut text)?;
        Ok(text)
    });
    let pid = reply
        .unwrap()
        .split("\"pid\":")
        .nth(1)
        .and_then(|r| {
            r.split(|c: char| !c.is_ascii_digit())
                .next()
                .map(String::from)
        })
        .unwrap();
    #[cfg(windows)]
    let _ = Command::new("taskkill").args(["/PID", &pid, "/F"]).output();
    #[cfg(not(windows))]
    let _ = Command::new("kill").arg(&pid).output();
    let _ = std::fs::remove_dir_all(&dir);
}

/// `mmate attach` is what the editor holds open: it prints the router's address, keeps running while its input is
/// open, and ends when the input closes, the way the editor ending closes it.
#[test]
fn attach_stays_while_its_input_is_open_and_ends_with_it() {
    use std::io::{BufRead, BufReader};
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let dir = std::env::temp_dir().join(format!("mmate-attach-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.jsonc"),
        format!(r#"{{ "listen": {{ "port": {port} }}, "auditLog": "", "harnesses": {{ "codex": {{ "login": false }} }} }}"#),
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
