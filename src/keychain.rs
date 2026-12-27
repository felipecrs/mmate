//! The operating system's keychain (ADR 0041): Windows Credential Manager, the macOS Keychain, or
//! the Secret Service through libsecret's `secret-tool`. An entry belongs to the service `mmate`;
//! `credentials.json` keeps its account name, never the key.

/// What the store is called where the user reads it.
pub const STORE: &str = if cfg!(windows) {
    "Windows Credential Manager"
} else if cfg!(target_os = "macos") {
    "macOS Keychain"
} else {
    "Secret Service (libsecret)"
};

/// A new account name for the credential `name`. The random part keeps two state folders (and the
/// tests) apart in the one keychain; the rest is for whoever looks at the entry.
pub fn account(name: &str) -> Result<String, String> {
    let name: String = name
        .chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':') => c,
            _ => '_',
        })
        .collect();
    Ok(format!("{name}-{}", &crate::auth::random_token()?[..12]))
}

/// Writes, reads back and deletes a throwaway entry: whether this session has a keychain at all.
pub fn check() -> Result<(), String> {
    let account = account("check")?;
    set(&account, "check")?;
    let read = get(&account);
    delete(&account)?;
    read.map(|_| ())
}

#[cfg(test)]
use fake as store;
#[cfg(not(test))]
use os as store;

/// Credential Manager takes 2,560 bytes an entry and a `security -i` line about 4,000. An OAuth token
/// can be longer, so a long key takes several entries, `<account>.0` and on, and `<account>` says how
/// many.
const PART: usize = 2000;
const PARTS: &str = "mmate-parts:";

fn parts(entry: &str) -> Option<usize> {
    entry.strip_prefix(PARTS)?.parse().ok()
}

pub fn set(account: &str, secret: &str) -> Result<(), String> {
    if secret.len() <= PART {
        return store::set(account, secret);
    }
    let mut pieces = Vec::new();
    let mut rest = secret;
    while !rest.is_empty() {
        let mut end = rest.len().min(PART);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        pieces.push(&rest[..end]);
        rest = &rest[end..];
    }
    let written = pieces
        .iter()
        .enumerate()
        .try_for_each(|(i, piece)| store::set(&format!("{account}.{i}"), piece))
        .and_then(|()| store::set(account, &format!("{PARTS}{}", pieces.len())));
    if written.is_err() {
        for i in 0..pieces.len() {
            let _ = store::delete(&format!("{account}.{i}"));
        }
    }
    written
}

pub fn get(account: &str) -> Result<String, String> {
    let entry = store::get(account)?;
    match parts(&entry) {
        Some(n) => (0..n)
            .map(|i| store::get(&format!("{account}.{i}")))
            .collect(),
        None => Ok(entry),
    }
}

pub fn delete(account: &str) -> Result<(), String> {
    // Without this read the parts would be left behind, so a failure here deletes nothing.
    if let Some(n) = parts(&store::get(account)?) {
        (0..n).try_for_each(|i| store::delete(&format!("{account}.{i}")))?;
    }
    store::delete(account)
}

#[cfg(test)]
pub use fake::count;

/// A keychain in memory for the unit tests, which never touch the real one. An account that starts
/// with `locked` cannot be written or read.
#[cfg(test)]
mod fake {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    static ENTRIES: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

    fn open(account: &str) -> Result<(), String> {
        match account.starts_with("locked") {
            true => Err("the keychain is locked".into()),
            false => Ok(()),
        }
    }

    /// How many entries have an account that starts with `prefix`.
    pub fn count(prefix: &str) -> usize {
        let entries = ENTRIES.lock().unwrap();
        entries.keys().filter(|a| a.starts_with(prefix)).count()
    }

    pub fn set(account: &str, secret: &str) -> Result<(), String> {
        open(account)?;
        // As Credential Manager does.
        if secret.len() > 2560 {
            return Err("too long for one entry".into());
        }
        ENTRIES
            .lock()
            .unwrap()
            .insert(account.into(), secret.into());
        Ok(())
    }

    pub fn get(account: &str) -> Result<String, String> {
        open(account)?;
        let entries = ENTRIES.lock().unwrap();
        entries.get(account).cloned().ok_or("no such entry".into())
    }

    pub fn delete(account: &str) -> Result<(), String> {
        ENTRIES.lock().unwrap().remove(account);
        Ok(())
    }
}

#[cfg(all(windows, not(test)))]
mod os {
    use windows_sys::Win32::Foundation::ERROR_NOT_FOUND;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn target(account: &str) -> Vec<u16> {
        wide(&format!("mmate:{account}"))
    }

    pub fn set(account: &str, secret: &str) -> Result<(), String> {
        let (mut target, mut user) = (target(account), wide(account));
        // SAFETY: CREDENTIALW is a plain C struct whose zero value is "not set".
        let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_mut_ptr();
        credential.UserName = user.as_mut_ptr();
        credential.CredentialBlobSize = secret.len() as u32;
        // Windows only reads the blob.
        credential.CredentialBlob = secret.as_ptr().cast_mut();
        // Kept on this computer: it does not roam with a domain profile.
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        // SAFETY: every pointer is to a buffer that outlives the call, and the strings end in 0.
        match unsafe { CredWriteW(&credential, 0) } {
            0 => Err(std::io::Error::last_os_error().to_string()),
            _ => Ok(()),
        }
    }

    pub fn get(account: &str) -> Result<String, String> {
        let target = target(account);
        let mut credential = std::ptr::null_mut();
        // SAFETY: the name ends in 0, and `credential` receives a buffer that CredFree releases.
        if unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // SAFETY: a successful CredReadW gives a valid CREDENTIALW with a blob of that size.
        let secret = unsafe {
            let c = &*credential;
            let blob = match c.CredentialBlob.is_null() {
                true => &[][..],
                false => {
                    std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize)
                }
            };
            let secret = String::from_utf8(blob.to_vec());
            CredFree(credential.cast());
            secret
        };
        secret.map_err(|_| "the entry is not text".into())
    }

    pub fn delete(account: &str) -> Result<(), String> {
        let target = target(account);
        // SAFETY: the name ends in 0.
        if unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) } != 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error() == Some(ERROR_NOT_FOUND as i32) {
            true => Ok(()),
            false => Err(error.to_string()),
        }
    }
}

/// macOS and Linux through their own command line tools: no library to link, and the key goes over
/// stdin, never on a command line.
#[cfg(all(unix, not(test)))]
mod os {
    use std::io::Write;
    use std::process::{Command, Output, Stdio};
    use std::time::{Duration, Instant};

    /// Long enough to type the password a locked keyring asks for.
    const WAIT: Duration = Duration::from_secs(30);

    fn run(program: &str, args: &[&str], input: &str) -> Result<Output, String> {
        let mut command = Command::new(crate::launch::own_program(program));
        // It is handed your key, and libsecret may start `dbus-launch` by name.
        crate::launch::at_home(&mut command);
        let mut child = command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound if program == "secret-tool" => {
                    "secret-tool is not installed (libsecret-tools on Debian and Ubuntu, libsecret elsewhere)"
                        .to_string()
                }
                _ => format!("cannot run {program}: {e}"),
            })?;
        // Dropped at the end of the statement, which ends the input.
        let written = child
            .stdin
            .take()
            .expect("piped")
            .write_all(input.as_bytes());
        // Both tools print a key or a line of error, which fits in the pipe while we wait.
        let started = Instant::now();
        while child.try_wait().map_err(|e| e.to_string())?.is_none() {
            if started.elapsed() > WAIT {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the keychain did not answer in 30 seconds (is it locked?)".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("{program}: {e}"))?;
        // A tool that failed says why itself, which beats the broken pipe of its unread input.
        if out.status.success() {
            written.map_err(|e| format!("{program}: {e}"))?;
        }
        Ok(out)
    }

    fn failure(program: &str, out: &Output) -> String {
        match String::from_utf8_lossy(&out.stderr).trim() {
            "" => format!("{program}: no such entry ({})", out.status),
            said => said.to_string(),
        }
    }

    #[cfg(target_os = "macos")]
    mod tool {
        use super::{failure, run};

        const SECURITY: &str = "/usr/bin/security";
        /// `errSecItemNotFound`, as `security` exits with it.
        const NOT_FOUND: i32 = 44;

        pub fn set(account: &str, secret: &str) -> Result<(), String> {
            if !secret
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\\'))
            {
                return Err(
                    "the key has a quote, a backslash, a space or a non-ASCII character".into(),
                );
            }
            // `-i` reads commands from stdin, which keeps the key off a command line. A line of up
            // to 4,095 bytes is read whole, more than a part of a key needs.
            let command =
                format!("add-generic-password -U -s mmate -a \"{account}\" -w \"{secret}\"\n");
            let out = run(SECURITY, &["-i"], &command)?;
            // `-i` can exit with 0 after a command that failed: read the key back.
            match get(account) {
                Ok(stored) if stored == secret => Ok(()),
                _ => Err(failure("security", &out)),
            }
        }

        pub fn get(account: &str) -> Result<String, String> {
            let out = run(
                SECURITY,
                &["find-generic-password", "-s", "mmate", "-a", account, "-w"],
                "",
            )?;
            match out.status.success() {
                true => Ok(String::from_utf8_lossy(&out.stdout)
                    .trim_end_matches('\n')
                    .to_string()),
                false => Err(failure("security", &out)),
            }
        }

        pub fn delete(account: &str) -> Result<(), String> {
            let out = run(
                SECURITY,
                &["delete-generic-password", "-s", "mmate", "-a", account],
                "",
            )?;
            match out.status.success() || out.status.code() == Some(NOT_FOUND) {
                true => Ok(()),
                false => Err(failure("security", &out)),
            }
        }
    }

    #[cfg(not(target_os = "macos"))]
    mod tool {
        use super::{failure, run};

        fn secret_tool(
            verb: &[&str],
            account: &str,
            input: &str,
        ) -> Result<std::process::Output, String> {
            let mut args = verb.to_vec();
            args.extend(["service", "mmate", "account", account]);
            run("secret-tool", &args, input)
        }

        pub fn set(account: &str, secret: &str) -> Result<(), String> {
            let label = format!("--label=mmate: {account}");
            let out = secret_tool(&["store", &label], account, secret)?;
            match out.status.success() {
                true => Ok(()),
                false => Err(failure("secret-tool", &out)),
            }
        }

        pub fn get(account: &str) -> Result<String, String> {
            let out = secret_tool(&["lookup"], account, "")?;
            match out.status.success() {
                true => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
                false => Err(failure("secret-tool", &out)),
            }
        }

        pub fn delete(account: &str) -> Result<(), String> {
            let out = secret_tool(&["clear"], account, "")?;
            // Nothing to clear is a failure with nothing to say.
            match out.status.success() || out.stderr.is_empty() {
                true => Ok(()),
                false => Err(failure("secret-tool", &out)),
            }
        }
    }

    pub use tool::{delete, get, set};
}
