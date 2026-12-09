//! What `install` does to the binary Claude Desktop launches: replace it with the shim, keep the
//! original beside it, run the original from the shim, and put it back on `uninstall`. Driven
//! through the real binary with a stand-in original, so no config or network is involved.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The binary this test was built with, which is what `cargo install` puts on disk.
const MODMATE: &str = env!("CARGO_BIN_EXE_modmate");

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
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("modmate-shim-{}-{stamp}", std::process::id()));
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
            std::fs::write(&binary, "#!/bin/sh\nexit 42\n").unwrap();
            std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Setup { dir, binary, state }
    }

    fn cli(&self, args: &[&str]) -> Output {
        Command::new(MODMATE)
            .args(args)
            .arg("--target")
            .arg(&self.binary)
            .env("MODMATE_STATE", &self.state)
            .output()
            .unwrap()
    }

    /// Runs the harness binary as Desktop would, with the shim in place.
    fn launch(&self, args: &[&str], mode_off: bool) -> Output {
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .env("MODMATE_STATE", &self.state)
            .env("MODMATE_CONFIG", self.dir.join("missing.jsonc"))
            .env_remove("MODMATE_MODE");
        if mode_off {
            command.env("MODMATE_MODE", "off");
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
    assert!(installed.status.success(), "{}", code(&installed));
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
    assert!(updated.status.success(), "{}", code(&updated));
    assert!(String::from_utf8_lossy(&updated.stdout).contains("updated"));
    assert_eq!(code(&setup.launch(args(), true)), 42);

    let restored = setup.cli(&["uninstall", "claude"]);
    assert!(restored.status.success(), "{}", code(&restored));
    assert!(String::from_utf8_lossy(&restored.stdout).contains("restored"));
    assert!(!setup.real().exists());
    assert_eq!(code(&setup.launch(args(), true)), 42);
    assert!(
        !setup.real().exists(),
        "a restored binary is no longer a shim"
    );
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
