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
        let dir = std::env::temp_dir().join(format!("mmate-shim-{}-{stamp}", std::process::id()));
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
            .arg("--target")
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

    let installed = setup.cli(&["install", "claude"]);
    assert!(installed.status.success(), "{}", report(&installed));
    assert!(String::from_utf8_lossy(&installed.stdout).contains("installed"));
    assert!(
        setup.real().is_file(),
        "the original is kept beside the shim"
    );

    // With no config the shim refuses to start Claude Code, rather than quietly running the
    // subscription: 78 is the documented code for that.
    let refused = setup.launch(&[], false);
    assert_eq!(code(&refused), 78);
    assert!(String::from_utf8_lossy(&refused.stderr).contains("cannot load the config"));

    // `mode off` is the deliberate bypass: the original runs, and its exit code comes back.
    let ran = setup.launch(args(), true);
    assert_eq!(code(&ran), 42);

    // A second install is an update in place, which must also survive the file being the shim.
    let updated = setup.cli(&["install", "claude"]);
    assert!(updated.status.success(), "{}", report(&updated));
    assert!(String::from_utf8_lossy(&updated.stdout).contains("updated"));
    assert_eq!(code(&setup.launch(args(), true)), 42);

    let restored = setup.cli(&["uninstall", "claude"]);
    assert!(restored.status.success(), "{}", report(&restored));
    assert!(String::from_utf8_lossy(&restored.stdout).contains("restored"));
    assert!(!setup.real().exists());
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
    let installed = setup.cli(&["install", "claude"]);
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

    let updated = setup.cli(&["install", "claude"]);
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
    let installed = setup.cli(&["install", "claude"]);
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

    let again = setup.cli(&["install", "claude"]);
    let _ = session.kill();
    let _ = session.wait();
    assert!(again.status.success(), "{}", report(&again));
    assert!(String::from_utf8_lossy(&again.stdout).contains("installed"));
    assert_eq!(code(&setup.launch(args(), true)), 42);
    assert!(
        setup.real().is_file(),
        "the original is kept beside the shim"
    );

    let restored = setup.cli(&["uninstall", "claude"]);
    assert!(restored.status.success(), "{}", report(&restored));
    assert_eq!(code(&setup.launch(args(), true)), 42);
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
