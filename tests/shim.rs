//! What `install` does to the binary Claude Desktop launches: replace it with the shim, keep the
//! original beside it, run the original from the shim, and put it back on `uninstall`. Driven
//! through the real binary with a stand-in original, so no config or network is involved.

#[cfg(windows)]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Output};

/// The binary this test was built with, which is what `cargo install` puts on disk.
const MMATE: &str = env!("CARGO_BIN_EXE_mmate");

/// The name Claude Desktop launches, and the shim replaces.
fn name() -> &'static str {
    #[cfg(windows)]
    {
        "claude.exe"
    }
    #[cfg(not(windows))]
    {
        "claude"
    }
}

struct Setup {
    dir: PathBuf,
    /// The harness binary, which `install` replaces with the shim.
    binary: PathBuf,
    state: PathBuf,
}

impl Setup {
    /// A folder holding a stand-in Claude Code that exits 42, whatever it is asked to do.
    fn new() -> Setup {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "mmate José & Ana ñ -shim-{}-{stamp}",
            std::process::id()
        ));
        let state = dir.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let binary = dir.join(name());
        #[cfg(windows)]
        {
            // A copy of a program every Windows has, renamed: only its exit code matters here.
            let cmd = Path::new(&std::env::var("WINDIR").unwrap()).join("System32/cmd.exe");
            std::fs::copy(cmd, &binary).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(
                &binary,
                "#!/bin/sh\nif [ \"$1\" = hold ]; then sleep 20; fi\nexit 42\n",
            )
            .unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Setup { dir, binary, state }
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(MMATE)
            .args(args)
            .arg("--binary")
            .arg(&self.binary)
            .env("MMATE_STATE", &self.state)
            .output()
            .unwrap()
    }

    /// Runs the harness binary as Desktop would, with the shim in place.
    fn launch(&self, args: &[&str], mode_off: bool) -> Output {
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .env("MMATE_STATE", &self.state)
            .env("MMATE_CONFIG", self.dir.join("missing.jsonc"))
            .env_remove("MMATE_MODE");
        if mode_off {
            command.env("MMATE_MODE", "off");
        }
        command.output().unwrap()
    }

    fn real(&self) -> PathBuf {
        PathBuf::from(format!("{}.real", self.binary.display()))
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        // Restored by then; anything still locked is left behind rather than failing the test.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The exit code of a run, with its output in the failure message.
fn report(out: &Output) -> String {
    format!(
        "exit {:?}
stdout:
{}
stderr:
{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn code(out: &Output) -> i32 {
    let text = format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.code().is_some(), "killed by a signal\n{text}");
    out.status.code().unwrap()
}

#[test]
fn install_replaces_the_harness_binary_and_uninstall_restores_it() {
    let setup = Setup::new();
    // What the state folder says about Desktop's own binaries, which a stand-in must not change.
    let marker = setup.state.join("uninstalled");
    std::fs::write(&marker, "\n").unwrap();

    let installed = setup.cli(&["install", "desktop"]);
    assert!(installed.status.success(), "{}", report(&installed));
    assert!(String::from_utf8_lossy(&installed.stdout).contains("installed"));
    assert!(
        setup.real().is_file(),
        "the original is kept beside the shim"
    );
    assert!(marker.is_file(), "the uninstall marker is left alone");
    assert!(!setup.state.join("bin").exists(), "no binary is recorded");
    std::fs::remove_file(&marker).unwrap();

    // With no config the shim refuses to start Claude Code, rather than quietly running the
    // subscription: 78 is the documented code for that.
    let refused = setup.launch(&[], false);
    assert_eq!(code(&refused), 78);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("cannot load the config"));

    // `mode off` is the deliberate bypass: the original runs, and its exit code comes back.
    let ran = setup.launch(args(), true);
    assert_eq!(code(&ran), 42);
    // Every argument is Claude Code's, even the name of one of mmate's own commands.
    for command in ["doctor", "install", "status"] {
        let with: Vec<&str> = args().iter().copied().chain([command]).collect();
        assert_eq!(code(&setup.launch(&with, true)), 42, "{command}");
    }

    // A second install is an update in place, which must also survive the file being the shim.
    let updated = setup.cli(&["install", "desktop"]);
    assert!(updated.status.success(), "{}", report(&updated));
    assert!(String::from_utf8_lossy(&updated.stdout).contains("updated"));
    assert_eq!(code(&setup.launch(args(), true)), 42);

    let restored = setup.cli(&["uninstall", "desktop"]);
    assert!(restored.status.success(), "{}", report(&restored));
    assert!(String::from_utf8_lossy(&restored.stdout).contains("restored"));
    assert!(!setup.real().exists());
    assert!(!marker.exists(), "no uninstall marker for a stand-in");
    assert_eq!(code(&setup.launch(args(), true)), 42);
    assert!(
        !setup.real().exists(),
        "a restored binary is no longer a shim"
    );
}

/// A session that keeps the shim running (and its file locked on Windows) while `install` updates it.
#[test]
fn install_updates_a_shim_that_is_running() {
    let setup = Setup::new();
    let installed = setup.cli(&["install", "desktop"]);
    assert!(installed.status.success(), "{}", report(&installed));

    let mut session = Command::new(&setup.binary)
        .args(hold_args())
        .env("MMATE_STATE", &setup.state)
        .env("MMATE_CONFIG", setup.dir.join("missing.jsonc"))
        .env("MMATE_MODE", "off")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(
        session.try_wait().unwrap().is_none(),
        "the session ended early"
    );

    let updated = setup.cli(&["install", "desktop"]);
    let _ = session.kill();
    let _ = session.wait();
    assert!(
        updated.status.success(),
        "{}",
        String::from_utf8_lossy(&updated.stderr)
    );
    assert!(String::from_utf8_lossy(&updated.stdout).contains("updated"));

    // The new shim runs the original, as the one it replaced did.
    assert_eq!(code(&setup.launch(args(), true)), 42);
}

/// Desktop checks the binary it downloaded and puts the original back where the shim was, leaving
/// the copy a previous install kept, which sessions may still be running. Windows lets a running
/// program be renamed but not replaced, so the next install must move that copy out of the way
/// instead of failing.
#[test]
fn install_after_desktop_restored_the_original() {
    let setup = Setup::new();
    let installed = setup.cli(&["install", "desktop"]);
    assert!(installed.status.success(), "{}", report(&installed));

    // A session started before the restore keeps running the original kept beside the shim.
    let mut session = Command::new(&setup.binary)
        .args(hold_args())
        .env("MMATE_STATE", &setup.state)
        .env("MMATE_CONFIG", setup.dir.join("missing.jsonc"))
        .env("MMATE_MODE", "off")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1500));

    // Desktop's new original arrives where the shim was, by a rename-aside as it would be done.
    std::fs::rename(&setup.binary, setup.dir.join("shim.gone")).unwrap();
    std::fs::copy(setup.real(), &setup.binary).unwrap();

    let again = setup.cli(&["install", "desktop"]);
    let _ = session.kill();
    let _ = session.wait();
    assert!(again.status.success(), "{}", report(&again));
    assert!(String::from_utf8_lossy(&again.stdout).contains("installed"));
    assert_eq!(code(&setup.launch(args(), true)), 42);
    assert!(
        setup.real().is_file(),
        "the original is kept beside the shim"
    );

    let restored = setup.cli(&["uninstall", "desktop"]);
    assert!(restored.status.success(), "{}", report(&restored));
    assert_eq!(code(&setup.launch(args(), true)), 42);
}

/// Claude Desktop's own markers, as its downloader leaves them: `.verified` holds the manifest's
/// checksum of the download, `.payload` the size of the binary it unpacked (here the real 2.1.337's).
const CHECKSUM: &str = "898e4a1935aea454a0c3f14cdf70b359403f554cdd2e3dad66d6a0aa712de375";
const DESKTOP_SIZE: u64 = 381_035_680;

fn desktop_markers(setup: &Setup) {
    std::fs::write(setup.dir.join(".verified"), CHECKSUM).unwrap();
    std::fs::write(
        setup.dir.join(".payload"),
        format!("{{\"sha256\":\"22c6\",\"size\":{DESKTOP_SIZE}}}"),
    )
    .unwrap();
}

/// What Claude Desktop 18.57950.1 checks before it launches Claude Code (`binaryExistsForTarget`,
/// then `isCutShort`, in app.asar): `.verified` must equal the manifest's checksum, and a binary
/// more than 64 KiB smaller than `.payload` records is "cut short" and downloaded again over it.
fn desktop_accepts(setup: &Setup) -> bool {
    let verified = std::fs::read_to_string(setup.dir.join(".verified")).unwrap();
    let payload: serde_json::Value =
        serde_json::from_slice(&std::fs::read(setup.dir.join(".payload")).unwrap()).unwrap();
    let size = std::fs::metadata(&setup.binary).unwrap().len();
    verified.trim() == CHECKSUM && size + 65536 >= payload["size"].as_u64().unwrap()
}

/// Desktop's own repair when its check fails: the download lands over the binary and both markers
/// are written again.
fn desktop_restores(setup: &Setup) {
    let fresh = setup.dir.join("claude.download");
    std::fs::copy(setup.real(), &fresh).unwrap();
    std::fs::rename(&setup.binary, setup.dir.join("shim.gone")).unwrap();
    std::fs::rename(&fresh, &setup.binary).unwrap();
    desktop_markers(setup);
}

#[test]
fn desktop_keeps_the_shim_once_installed() {
    let setup = Setup::new();
    // The stand-in is far smaller than Desktop's record, as the shim is, so Desktop would reject it.
    desktop_markers(&setup);
    assert!(!desktop_accepts(&setup));
    // Leftovers of earlier installs that nothing runs any more.
    for aside in [".old", ".old.3", ".real.old"] {
        std::fs::write(setup.dir.join(format!("{}{aside}", name())), b"x").unwrap();
    }

    let installed = setup.cli(&["install", "desktop"]);
    assert!(installed.status.success(), "{}", report(&installed));
    assert!(
        desktop_accepts(&setup),
        "Desktop would download the original again"
    );
    assert!(mmate::harness::claude::shim::routes(&setup.binary));
    for aside in [".old", ".old.3", ".real.old"] {
        assert!(
            !setup.dir.join(format!("{}{aside}", name())).exists(),
            "{aside} left behind"
        );
    }
    assert_eq!(
        std::fs::read_to_string(setup.dir.join(".verified")).unwrap(),
        CHECKSUM,
        "Desktop's own marker is left alone"
    );

    // A Desktop that restores the original anyway (an update of the same version, an older
    // Desktop): the router sees it in two stats, and the next install routes it again.
    desktop_restores(&setup);
    assert!(!mmate::harness::claude::shim::routes(&setup.binary));
    let again = setup.cli(&["install", "desktop"]);
    assert!(again.status.success(), "{}", report(&again));
    assert!(desktop_accepts(&setup));
    assert!(mmate::harness::claude::shim::routes(&setup.binary));

    // Uninstall gives Desktop back its own record of the original.
    let restored = setup.cli(&["uninstall", "desktop"]);
    assert!(restored.status.success(), "{}", report(&restored));
    let payload = std::fs::read_to_string(setup.dir.join(".payload")).unwrap();
    assert!(payload.contains(&DESKTOP_SIZE.to_string()), "{payload}");
    assert!(!setup.dir.join(".payload.real").exists());
}

/// Arguments that keep the stand-in original running for a while.
fn hold_args() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["/c", "ping -n 30 127.0.0.1 >nul"]
    }
    #[cfg(not(windows))]
    {
        &["hold"]
    }
}

/// Arguments that make the stand-in original exit 42.
fn args() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &["/c", "exit 42"]
    }
    #[cfg(not(windows))]
    {
        &[]
    }
}

/// The shim of a Store build of Claude Desktop (ADR 0030): a copy of mmate in a `Claude-Data` folder under a
/// `%LOCALAPPDATA%` of its own, a stand-in Claude Code (`cmd.exe`) beside it, and a router of its own. No test
/// can be started from a Store app, so `MMATE_TEST_PACKAGE` says the shim's parent is one (in a debug build).
#[cfg(windows)]
mod store {
    use super::{MMATE, report};
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus, Output, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

    /// The package the shim's parent is, for a test.
    const PACKAGE: &str = "Claude_test";

    /// Every process: its id, its parent's, and the name of its program.
    fn processes() -> Vec<(u32, u32, String)> {
        let mut found = Vec::new();
        // SAFETY: the snapshot and the entry are used as the calls document, and the snapshot is closed.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry);
            while more != 0 {
                let name =
                    &entry.szExeFile[..entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)];
                found.push((
                    entry.th32ProcessID,
                    entry.th32ParentProcessID,
                    String::from_utf16_lossy(name),
                ));
                more = Process32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
        found
    }

    /// The file a process runs from, so that a stand-in is told from the ones other tests start.
    fn image(pid: u32) -> Option<PathBuf> {
        use windows_sys::Win32::System::Threading::{
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        };
        // SAFETY: the handle is closed, and the buffer is as long as the length given.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let mut buffer = [0u16; 1024];
            let mut len = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut len);
            CloseHandle(process);
            (ok != 0).then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..len as usize])))
        }
    }

    fn kill(pid: u32) {
        // SAFETY: the handle is closed.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !process.is_null() {
                TerminateProcess(process, 1);
                CloseHandle(process);
            }
        }
    }

    /// The process of the Windows shell, when this session has one (a desktop does, a service does not). A CI
    /// runner without one fails the test, so that a green run is never a run that checked nothing.
    fn shell() -> Option<u32> {
        let mut pid = 0;
        // SAFETY: both calls only read; pid is writable.
        let shell = unsafe {
            let window = GetShellWindow();
            (!window.is_null() && GetWindowThreadProcessId(window, &mut pid) != 0).then_some(pid)
        };
        if shell.is_none() {
            assert!(
                std::env::var_os("CI").is_none(),
                "this CI runner has no Windows shell window to be the parent: mark these tests #[ignore], to run where there is one"
            );
            eprintln!("SKIPPED: this session has no Windows shell window to be the parent");
        }
        shell
    }

    /// A folder with a shim, a stand-in Claude Code (`claude.exe.real`) and a tool (`tool.exe`, another copy
    /// of `cmd.exe`) in it, and a config with a router port of its own. What still runs from it is ended, and
    /// it is removed, when it is dropped: a router started by the shim holds its copy of mmate.
    struct Store {
        dir: PathBuf,
        local: PathBuf,
        data: PathBuf,
        port: u16,
    }

    impl Store {
        fn new(config: &str) -> Store {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let stamp = NEXT.fetch_add(1, Ordering::SeqCst);
            let dir =
                std::env::temp_dir().join(format!("mmate store {}-{stamp}", std::process::id()));
            let local = dir.join("Local");
            let data = local.join("Claude-Data/claude_test/claude-code/1/abc");
            std::fs::create_dir_all(&data).unwrap();
            // What the package keeps for itself of the config folder in `Roaming`.
            let copy = local.join(format!("Packages/{PACKAGE}/LocalCache/Roaming/claude"));
            std::fs::create_dir_all(copy).unwrap();
            std::fs::copy(MMATE, data.join("claude.exe")).unwrap();
            let cmd = Path::new(&std::env::var("WINDIR").unwrap()).join("System32/cmd.exe");
            std::fs::copy(&cmd, data.join("claude.exe.real")).unwrap();
            std::fs::copy(&cmd, data.join("tool.exe")).unwrap();
            let port = {
                let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                free.local_addr().unwrap().port()
            };
            std::fs::write(
                dir.join("config.jsonc"),
                format!(
                    r#"{{ "listen": {{ "port": {port} }}, "sources": {{ "codex": false }},
                    "providers": {{ "g": {{ "api": "messages", "baseUrl": "http://127.0.0.1:9" }} }},
                    "models": {{ "m": {{ "provider": "g", "id": "x" }} }}{config} }}"#
                ),
            )
            .unwrap();
            Store {
                dir,
                local,
                data,
                port,
            }
        }

        /// A file of the data folder as Windows names the file of a process: with backslashes only.
        fn path(&self, name: &str) -> String {
            self.data.join(name).to_string_lossy().replace('/', "\\")
        }

        /// The shim, run in the data folder, with `package` as the one its parent is (none: a parent that is
        /// no Store app) and `env` (paths below the store's folder) added to its environment.
        fn command(
            &self,
            args: &[&str],
            package: Option<&str>,
            env: &[(&str, PathBuf)],
        ) -> Command {
            let mut command = Command::new(self.path("claude.exe"));
            command
                .args(args)
                .current_dir(&self.data)
                .env("LOCALAPPDATA", &self.local)
                .env("APPDATA", self.dir.join("Roaming"))
                .env("MMATE_STATE", self.dir.join("state"))
                .env("MMATE_CONFIG", self.dir.join("config.jsonc"))
                .env("MMATE_MODE", "on")
                // Not the settings of whoever runs the tests: Claude Code's are looked at for a proxy (ADR 0031).
                .env("USERPROFILE", self.dir.join("home"))
                .env_remove("CLAUDE_CONFIG_DIR")
                // Written with other letters than the shim's, which it still replaces.
                .env("Anthropic_Base_Url", "http://elsewhere.invalid")
                .env("Http_Proxy", "http://elsewhere.invalid")
                .env("Https_Proxy", "http://elsewhere.invalid");
            match package {
                Some(package) => command.env("MMATE_TEST_PACKAGE", package),
                None => command.env_remove("MMATE_TEST_PACKAGE"),
            };
            for (name, value) in env {
                command.env(name, self.dir.join(value));
            }
            command
        }

        /// The id and the parent of the process of this folder that runs the program `name`. Other tests run
        /// programs of the same name from folders of their own. A program a process started from its working
        /// folder is named with the long form of the folder, and the one this test started with the short
        /// form (`FELIPE~1`) its path has: both are compared as the file system names the file.
        fn find(&self, name: &str) -> Option<(u32, u32)> {
            let path = std::fs::canonicalize(self.path(name)).ok()?;
            processes()
                .into_iter()
                .find(|(pid, _, n)| {
                    n.eq_ignore_ascii_case(name)
                        && image(*pid)
                            .and_then(|p| std::fs::canonicalize(p).ok())
                            .as_ref()
                            == Some(&path)
                })
                .map(|(pid, parent, _)| (pid, parent))
        }

        /// Whoever started it, it shows within the router's start-up time.
        fn wait_for(&self, name: &str) -> (u32, u32) {
            let wait = Instant::now();
            loop {
                if let Some(found) = self.find(name) {
                    return found;
                }
                assert!(
                    wait.elapsed() < Duration::from_secs(30),
                    "{name} never started"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        /// Whether the programs named have all ended, within `limit`.
        fn ended(&self, names: &[&str], limit: Duration) -> bool {
            let wait = Instant::now();
            while names.iter().any(|name| self.find(name).is_some()) {
                if wait.elapsed() > limit {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            true
        }
    }

    impl Drop for Store {
        fn drop(&mut self) {
            let Ok(under) = std::fs::canonicalize(&self.dir) else {
                return;
            };
            for _ in 0..100 {
                // The router and the shim are `claude.exe`, the stand-in and the tool the other two. What they
                // started (a `ping`) holds the folder as its working folder until it ends.
                let all = processes();
                let ours: Vec<u32> = all
                    .iter()
                    .filter(|(pid, _, name)| {
                        ["claude.exe", "claude.exe.real", "tool.exe"]
                            .iter()
                            .any(|n| name.eq_ignore_ascii_case(n))
                            && image(*pid)
                                .and_then(|p| std::fs::canonicalize(p).ok())
                                .is_some_and(|p| p.starts_with(&under))
                    })
                    .map(|(pid, ..)| *pid)
                    .collect();
                for (pid, parent, _) in &all {
                    if ours.contains(pid) || ours.contains(parent) {
                        kill(*pid);
                    }
                }
                if std::fs::remove_dir_all(&self.dir).is_ok() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    /// How long a test waits for a shim to end. A run takes seconds: a shim that is still there after this
    /// is stuck, and a stuck test must fail instead of holding the job until it is cancelled.
    const LIMIT: Duration = Duration::from_secs(60);

    /// Waits for the shim to end, at most `LIMIT`. When it does not, it is killed, which ends Claude Code and
    /// what it started (the job the shim holds closes with it), and the test fails.
    fn ends(shim: &mut Child) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = shim.try_wait().unwrap() {
                return status;
            }
            if started.elapsed() > LIMIT {
                let _ = shim.kill();
                let _ = shim.wait();
                panic!("the shim did not end within {LIMIT:?}: it was killed");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// `Child::wait_with_output` with the same limit, for the shim and for the pipes: a copy of one that stays
    /// open somewhere would otherwise keep reading for ever.
    fn finish(mut shim: Child) -> Output {
        let read = |pipe: Box<dyn Read + Send>| {
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let mut pipe = pipe;
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = sender.send(bytes);
            });
            receiver
        };
        let stdout = read(Box::new(shim.stdout.take().unwrap()));
        let stderr = read(Box::new(shim.stderr.take().unwrap()));
        let status = ends(&mut shim);
        let drained = |pipe: mpsc::Receiver<Vec<u8>>, name: &str| {
            pipe.recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("the shim ended but its {name} is still open"))
        };
        Output {
            status,
            stdout: drained(stdout, "stdout"),
            stderr: drained(stderr, "stderr"),
        }
    }

    /// What a run showed: the shim's output, and the parent of the stand-in while it ran.
    struct Run {
        output: Output,
        stand_in_parent: u32,
        shim: u32,
        port: u16,
    }

    /// Runs the shim with `config` added to the config, stdin "hello". The stand-in echoes its stdin, prints
    /// `ANTHROPIC_BASE_URL` and `HTTP_PROXY`, waits a few seconds so that its parent can be looked at, and exits 42.
    fn run(config: &str, package: Option<&str>, env: &[(&str, PathBuf)]) -> Run {
        let store = Store::new(config);
        let mut command = store.command(
            &[
                "/d",
                "/c",
                "more & echo url=%ANTHROPIC_BASE_URL% & echo proxy=%HTTP_PROXY% & echo sproxy=%HTTPS_PROXY% & ping -n 4 127.0.0.1 >nul & exit 42",
            ],
            package,
            env,
        );
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let shim = child.id();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"hello\r\n").unwrap();
        drop(stdin);
        let (_, stand_in_parent) = store.wait_for("claude.exe.real");
        Run {
            output: finish(child),
            stand_in_parent,
            shim,
            port: store.port,
        }
    }

    /// stdin reached the stand-in, its output came back, its environment has the router, and its exit code is
    /// the shim's.
    fn works(run: &Run) {
        let out = String::from_utf8_lossy(&run.output.stdout);
        assert_eq!(
            run.output.status.code(),
            Some(42),
            "{}",
            report(&run.output)
        );
        assert!(out.contains("hello"), "{}", report(&run.output));
        // Claude Code is told it talks to Anthropic, and the router is its proxy (ADR 0031).
        for want in [
            "url=http://api.anthropic.com".to_string(),
            format!("proxy=http://127.0.0.1:{}", run.port),
            format!("sproxy=http://127.0.0.1:{}", run.port),
        ] {
            assert!(out.contains(&want), "{want}: {}", report(&run.output));
        }
    }

    #[test]
    fn the_shim_starts_claude_code_as_a_child_of_the_shell() {
        let Some(shell) = shell() else {
            return;
        };
        let run = run("", Some(PACKAGE), &[]);
        works(&run);
        assert_eq!(run.stand_in_parent, shell);
        assert_ne!(run.stand_in_parent, run.shim);
    }

    #[test]
    fn breakaway_off_starts_claude_code_as_before() {
        let run = run(
            r#", "harnesses": { "claude": { "breakaway": false } }"#,
            Some(PACKAGE),
            &[],
        );
        works(&run);
        assert_eq!(run.stand_in_parent, run.shim);
    }

    #[test]
    fn a_shim_that_no_store_app_started_starts_claude_code_as_before() {
        // Desktop outside a package (the exe installer's) has no private copy of AppData to leave.
        let run = run("", None, &[]);
        works(&run);
        assert_eq!(run.stand_in_parent, run.shim);
    }

    #[test]
    fn a_config_folder_in_the_private_copy_keeps_claude_code_inside() {
        let run = run(
            "",
            Some(PACKAGE),
            &[("CLAUDE_CONFIG_DIR", PathBuf::from("Roaming/claude"))],
        );
        works(&run);
        assert_eq!(run.stand_in_parent, run.shim);
        let stderr = String::from_utf8_lossy(&run.output.stderr);
        assert!(stderr.contains("CLAUDE_CONFIG_DIR"), "{stderr}");
        assert!(stderr.contains("LocalCache"), "{stderr}");
    }

    #[test]
    fn a_path_both_views_see_does_not_keep_claude_code_inside() {
        let Some(shell) = shell() else {
            return;
        };
        // A per-user Git for Windows: the package's processes read the real file through their copy.
        let run = run(
            "",
            Some(PACKAGE),
            &[(
                "CLAUDE_CODE_GIT_BASH_PATH",
                PathBuf::from("Local/Programs/Git/bin/bash.exe"),
            )],
        );
        works(&run);
        assert_eq!(run.stand_in_parent, shell);
    }

    /// Runs a stand-in Claude Code that starts the tool (`tool.exe`, which waits 20 seconds) and then `script`.
    fn with_tool(store: &Store, script: &str) -> std::process::Child {
        store
            .command(
                &[
                    "/d",
                    "/c",
                    &format!("start /b tool.exe /d /c ping -n 20 127.0.0.1 >nul & {script}"),
                ],
                Some(PACKAGE),
                &[],
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn killing_the_shim_ends_claude_code_and_what_it_started() {
        if shell().is_none() {
            return;
        }
        let store = Store::new("");
        let mut shim = with_tool(&store, "ping -n 20 127.0.0.1 >nul");
        store.wait_for("claude.exe.real");
        store.wait_for("tool.exe");
        // A crash, or `taskkill /T /F`: nothing runs the shim's own clean-up.
        shim.kill().unwrap();
        shim.wait().unwrap();
        assert!(
            store.ended(&["claude.exe.real", "tool.exe"], Duration::from_secs(15)),
            "Claude Code or its tool still runs after the shim was killed"
        );
    }

    #[test]
    fn what_claude_code_started_outlives_it_when_it_ends_by_itself() {
        if shell().is_none() {
            return;
        }
        let store = Store::new("");
        let mut shim = with_tool(&store, "exit 5");
        // Claude Code's own exit code is the shim's, and the shim leaves the tool running.
        assert_eq!(ends(&mut shim).code(), Some(5));
        std::thread::sleep(Duration::from_secs(2));
        assert!(
            store.find("tool.exe").is_some(),
            "the tool ended with Claude Code"
        );
    }
}

/// Claude Code draws the VS Code extension's model list, so the shim adds your models there; Desktop draws its own.
#[test]
fn only_the_vs_code_extension_gets_your_models_from_the_shim() {
    let setup = Setup::new();
    let installed = setup.cli(&["install", "desktop"]);
    assert!(installed.status.success(), "{}", report(&installed));
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = setup.dir.join("config.jsonc");
    std::fs::write(
        &config,
        format!(
            r#"{{ "listen": {{ "port": {port} }}, "sources": {{ "codex": false, "opencode": false }},
            "providers": {{ "p": {{ "api": "messages", "baseUrl": "http://127.0.0.1:9" }} }},
            "models": {{ "m": {{ "provider": "p", "id": "x" }} }} }}"#
        ),
    )
    .unwrap();
    let at = |program: &std::path::Path| {
        let mut command = Command::new(program);
        command
            .current_dir(&setup.dir)
            .env("MMATE_STATE", &setup.state)
            .env("MMATE_CONFIG", &config)
            .env("MMATE_KEYCHAIN", "off")
            .env("MMATE_MODE", "on")
            .env("CLAUDE_CONFIG_DIR", setup.dir.join("claude-config"));
        command
    };
    let mut router = at(MMATE.as_ref())
        .arg("serve")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err()
        && started.elapsed().as_secs() < 30
    {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // The rows go in a settings file of mmate's own, in its state folder.
    let listed = |entrypoint: &str| {
        let _ = std::fs::remove_dir_all(setup.state.join("profiles"));
        let out = at(&setup.binary)
            .args(args())
            .env("CLAUDE_CODE_ENTRYPOINT", entrypoint)
            .output()
            .unwrap();
        (setup.state.join("profiles").is_dir(), report(&out))
    };
    let (vscode, desktop) = (listed("claude-vscode"), listed("claude-desktop"));
    let _ = router.kill();
    let _ = router.wait();

    assert!(vscode.0, "{}", vscode.1);
    assert!(!desktop.0, "{}", desktop.1);
}

/// The Claude Code extension for VS Code: `install` adds mmate's extension beside it, and the router puts the shim in the
/// folder an update adds, until `uninstall`.
#[test]
fn the_router_keeps_the_claude_code_extension_routed() {
    let setup = Setup::new();
    let extensions = setup.dir.join("extensions");
    let version = |v: &str| {
        let dir = extensions.join(format!(
            "anthropic.claude-code-{v}-x64/resources/native-binary"
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(&setup.binary, dir.join(name())).unwrap();
        dir.join(name())
    };
    let kept = |binary: &PathBuf| PathBuf::from(format!("{}.real", binary.display()));
    let config = setup.dir.join("config.jsonc");
    std::fs::write(
        &config,
        r#"{ "sources": { "codex": false, "opencode": false }, "listen": { "port": 0 } }"#,
    )
    .unwrap();
    // A stand-in for `code`, so that no real editor is touched: it "installs" into the folder it is told.
    #[cfg(windows)]
    let (code, script) = (
        setup.dir.join("code.cmd"),
        "@echo off\r\nmkdir \"%~5\\felipecrs.mmate-0.0.0\"\r\necho installed\r\n",
    );
    #[cfg(unix)]
    let (code, script) = (
        setup.dir.join("code.sh"),
        "#!/bin/sh\nmkdir -p \"$5/felipecrs.mmate-0.0.0\"\necho installed\n",
    );
    std::fs::write(&code, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&code, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // An editor runs from the home folder.
    let home = setup.dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mmate = |args: &[&str]| {
        let mut command = Command::new(MMATE);
        command
            .args(args)
            .env("MMATE_STATE", &setup.state)
            .env("MMATE_CONFIG", &config)
            .env("MMATE_KEYCHAIN", "off")
            .env("MMATE_REAL_CODE", &code)
            .env("MMATE_REAL_CODE-INSIDERS", &code)
            .env("MMATE_VSIX", setup.dir.join("mmate.vsix"))
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("LOCALAPPDATA", home.join("Local"));
        command
    };
    let on_extension = |verb: &str| {
        let mut command = mmate(&[verb, "claude-vscode", "--extensions-dir"]);
        command.arg(&extensions).output().unwrap()
    };
    let status =
        || String::from_utf8_lossy(&mmate(&["status"]).output().unwrap().stdout).into_owned();

    let first = version("1.0.0");
    let installed = on_extension("install");
    assert!(installed.status.success(), "{}", report(&installed));
    assert!(kept(&first).is_file(), "{}", report(&installed));
    let theirs = extensions.join("felipecrs.mmate-0.0.0");
    assert!(theirs.is_dir(), "{}", report(&installed));
    // New to the user, it is told to send nothing as they type. One they had is left as it is.
    let off = setup.state.join("vscode-completions-off");
    assert!(off.is_file(), "{}", report(&installed));
    std::fs::remove_file(&off).unwrap();
    let again = on_extension("install");
    assert!(!off.exists(), "{}", report(&again));
    std::fs::remove_dir_all(&theirs).unwrap();
    let without = status();
    assert!(
        without.contains("mmate's VS Code extension is not in"),
        "{without}"
    );

    // The shim with nothing beside it: writing it again would change nothing, and it must not hold the others up.
    let orphan = version("0.9.0");
    std::fs::copy(MMATE, &orphan).unwrap();
    let broken = status();
    assert!(broken.contains("0.9.0 is not routed"), "{broken}");

    let log = setup.dir.join("router.log");
    let mut router = mmate(&["serve"])
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    // Added once the router has had its first look, which fails on the orphan.
    std::thread::sleep(std::time::Duration::from_secs(3));
    let update = version("2.0.0");
    let started = std::time::Instant::now();
    while !kept(&update).is_file() && started.elapsed().as_secs() < 60 {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let routed = kept(&update).is_file();
    // Another spelling of the same folder forgets it all the same.
    let spelled = setup.dir.join(if cfg!(windows) {
        "EXTENSIONS"
    } else {
        "extensions/../extensions"
    });
    let restored = mmate(&["uninstall", "claude-vscode", "--extensions-dir"])
        .arg(&spelled)
        .output()
        .unwrap();
    let after = version("3.0.0");
    // Longer than the router's five seconds between looks.
    std::thread::sleep(std::time::Duration::from_secs(7));
    let _ = router.kill();
    let _ = router.wait();

    let log = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).into_owned();
    assert!(
        routed,
        "the router did not put the shim in the update\n{log}"
    );
    // Refused and left for later, not rewritten on each look.
    assert_eq!(
        log.matches("with no Claude Code beside it").count(),
        1,
        "{log}"
    );
    for binary in [first, update, after] {
        assert!(!kept(&binary).exists(), "{}", report(&restored));
    }
}
