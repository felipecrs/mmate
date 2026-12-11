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
