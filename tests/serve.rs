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
