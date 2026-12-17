//! Starting Claude Code outside Claude Desktop's Microsoft Store package (ADR 0030): the Windows
//! start itself, and what is decided about it without Windows.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Components, Path};

/// What `rest` holds below `root`, when it is below it: Windows paths do not differ by case, which
/// `Path::strip_prefix` does.
fn below<'a>(path: &'a Path, root: &Path) -> Option<Components<'a>> {
    let mut rest = path.components();
    for want in root.components() {
        let got = rest.next()?;
        if !got.as_os_str().eq_ignore_ascii_case(want.as_os_str()) {
            return None;
        }
    }
    Some(rest)
}

fn is(part: Option<Component>, name: &str) -> bool {
    part.is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(name))
}

/// Whether `binary` sits in a data folder of Claude Desktop's Store package: under `local`
/// (`%LOCALAPPDATA%`), `Claude-Data`, or `Claude-3p`, the two folders its manifest leaves out of the
/// package's private copy of AppData. A Claude Code run from there is started by a Desktop whose
/// processes that copy applies to (ADR 0030).
pub fn in_store_data(binary: &Path, local: &Path) -> bool {
    below(binary, local).is_some_and(|mut rest| {
        let first = rest.next();
        is(first, "Claude-Data") || is(first, "Claude-3p")
    })
}

/// Whether a path is somewhere only the package sees: below `%LOCALAPPDATA%` or `%APPDATA%`, except
/// the folders both views share (its data folders, `Temp`, and `Claude\logs`).
// shortcut: a path spelled with 8.3 names (`FELIPE~1`) is not recognized; Desktop passes long ones.
fn private_path(path: &Path, local: &Path, roaming: &Path) -> bool {
    if let Some(mut rest) = below(path, local) {
        let first = rest.next();
        return first.is_some()
            && !(is(first, "Claude-Data") || is(first, "Claude-3p") || is(first, "Temp"))
            && !(is(first, "Claude") && is(rest.next(), "logs"));
    }
    below(path, roaming).is_some_and(|mut rest| rest.next().is_some())
}

/// The first thing in what the Claude Code about to start is given that points into the package's
/// private copy of AppData (`CLAUDE_CONFIG_DIR` there, say): started outside, it would read the real,
/// empty folder instead. A variable of Claude Code's (`CLAUDE…`, `ANTHROPIC…`), or an argument, or
/// the value of `--name=value`.
pub fn private_appdata_use(
    env: &[(OsString, OsString)],
    args: &[OsString],
    local: &Path,
    roaming: &Path,
) -> Option<String> {
    let private = |v: &OsStr| private_path(Path::new(v), local, roaming);
    for (name, value) in env {
        let upper = name.to_ascii_uppercase();
        let upper = upper.to_string_lossy();
        if (upper.starts_with("CLAUDE") || upper.starts_with("ANTHROPIC")) && private(value) {
            return Some(format!(
                "{} is {}",
                name.to_string_lossy(),
                value.to_string_lossy()
            ));
        }
    }
    for arg in args {
        let text = arg.to_string_lossy();
        let value = match text
            .strip_prefix("--")
            .and_then(|rest| rest.split_once('='))
        {
            Some((_, value)) => value,
            None => &text,
        };
        if private(OsStr::new(value)) {
            return Some(format!("the argument {text}"));
        }
    }
    None
}

/// The environment of a child: the variables of this process, then the changes of the command
/// (`None` removes). A name matches without regard to case, as Windows reads it and as `Command` does
/// there, so a variable the user wrote as `Anthropic_Base_Url` is replaced, not kept beside the new
/// one. Sorted by name, which `CreateProcessW` asks for.
pub fn environment(
    base: impl IntoIterator<Item = (OsString, OsString)>,
    changes: impl IntoIterator<Item = (OsString, Option<OsString>)>,
) -> Vec<(OsString, OsString)> {
    let mut vars = BTreeMap::new();
    for (name, value) in base {
        vars.insert(name.to_ascii_uppercase(), (name, value));
    }
    for (name, value) in changes {
        let key = name.to_ascii_uppercase();
        match value {
            Some(value) => vars.insert(key, (name, value)),
            None => vars.remove(&key),
        };
    }
    vars.into_values().collect()
}

/// One argument as a Windows command line carries it, quoted by the rules `CommandLineToArgvW` undoes.
#[cfg(any(windows, test))]
fn quote(arg: &[u16], out: &mut Vec<u16>) {
    let plain = |c: &u16| matches!(*c, 0x20 | 0x09 | 0x0A | 0x0B | 0x22);
    if !arg.is_empty() && !arg.iter().any(plain) {
        out.extend_from_slice(arg);
        return;
    }
    let (quote, slash) = (0x22u16, 0x5Cu16);
    out.push(quote);
    let mut slashes = 0;
    for &c in arg {
        if c == slash {
            slashes += 1;
            continue;
        }
        // Backslashes only mean something before a quote: those are doubled, and the quote is escaped.
        let before = if c == quote { slashes * 2 + 1 } else { slashes };
        out.extend(std::iter::repeat_n(slash, before));
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n(slash, slashes * 2));
    out.push(quote);
}

/// The program and its arguments as the one string `CreateProcessW` takes (not NUL-terminated).
#[cfg(any(windows, test))]
fn command_line(program: &[u16], args: &[Vec<u16>]) -> Vec<u16> {
    // Always quoted: a path may hold spaces, and a program name holds no quote.
    let mut line = vec![0x22];
    line.extend_from_slice(program);
    line.push(0x22);
    for arg in args {
        line.push(0x20);
        quote(arg, &mut line);
    }
    line
}

/// The environment block `CreateProcessW` takes: `NAME=value`, each ended by a NUL, and a last NUL.
#[cfg(any(windows, test))]
fn environment_block(vars: &[(Vec<u16>, Vec<u16>)]) -> Vec<u16> {
    let mut block = Vec::new();
    for (name, value) in vars {
        block.extend_from_slice(name);
        block.push(0x3D);
        block.extend_from_slice(value);
        block.push(0);
    }
    // An empty environment is two NULs.
    block.push(0);
    if block.len() == 1 {
        block.push(0);
    }
    block
}

#[cfg(windows)]
pub use imp::{Outside, outside};

#[cfg(windows)]
mod imp {
    use super::{command_line, environment, environment_block, private_appdata_use};
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::process::Command;
    use windows_sys::Win32::Foundation::{
        DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::{
        GetLengthSid, GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
        TokenElevation, TokenUser,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
        GetExitCodeProcess, GetProcessId, INFINITE, InitializeProcThreadAttributeList, OpenProcess,
        OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
        PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_CREATE_PROCESS, PROCESS_DUP_HANDLE,
        PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTF_USESTDHANDLES,
        STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

    /// Claude Code, started by [`outside`].
    pub struct Outside(OwnedHandle);

    impl Outside {
        pub fn id(&self) -> u32 {
            // SAFETY: the handle is the process this value owns.
            unsafe { GetProcessId(self.0.as_raw_handle() as HANDLE) }
        }

        /// Waits for it to end and returns its exit code. Whatever it left running is left running: the
        /// job that ends everything in it when this process dies, however it dies, stops doing that once
        /// this process ends on purpose, as a tool started from a session and meant to outlive it would
        /// otherwise be ended with it.
        pub fn wait(&self) -> io::Result<u32> {
            let process = self.0.as_raw_handle() as HANDLE;
            let mut code = 0;
            // SAFETY: the handle is the process this value owns, and code is writable.
            unsafe {
                if WaitForSingleObject(process, INFINITE) != 0
                    || GetExitCodeProcess(process, &mut code) == 0
                {
                    return Err(io::Error::last_os_error());
                }
            }
            crate::process::release()?;
            Ok(code)
        }
    }

    /// Who a process runs as: its user and whether it is elevated.
    #[derive(PartialEq)]
    struct Identity {
        user: Vec<u8>,
        elevated: u32,
    }

    impl Identity {
        fn of(process: HANDLE) -> io::Result<Identity> {
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: token is writable; the handle it receives is owned at once.
            if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: OpenProcessToken just returned this handle, which nothing else owns.
            let token = unsafe { OwnedHandle::from_raw_handle(token) };
            let token = token.as_raw_handle() as HANDLE;
            // The answer of one query, in a buffer of `len` bytes (8-aligned): a fixed-size class wants
            // exactly its size.
            let query = |class, len: usize| -> io::Result<Vec<u64>> {
                let mut buffer = vec![0u64; len.div_ceil(8)];
                let mut needed = 0;
                // SAFETY: the buffer is writable for the length given.
                let ok = unsafe {
                    GetTokenInformation(
                        token,
                        class,
                        buffer.as_mut_ptr().cast(),
                        len as u32,
                        &mut needed,
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(buffer)
            };
            let user = query(TokenUser, 512)?;
            // SAFETY: the buffer holds a TOKEN_USER, whose SID points into the same buffer.
            let user = unsafe {
                let sid = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
                std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize).to_vec()
            };
            let elevation = query(TokenElevation, 4)?;
            // SAFETY: the buffer holds a TOKEN_ELEVATION.
            let elevated =
                unsafe { (*elevation.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated };
            Ok(Identity { user, elevated })
        }
    }

    /// The process of the Windows shell (`explorer.exe`, found by the window that is the desktop of this
    /// process) when it runs as this process does: the shell of the user who runs Desktop, which is in no
    /// job and in none of the package's context. Opened for the rights a parent needs. A folder window's own
    /// `explorer.exe` is not it. The window belongs to this process's desktop, so it is in this session.
    fn shell() -> io::Result<OwnedHandle> {
        let none =
            || io::Error::other("the Windows shell (explorer.exe) is not running for this session");
        let mut pid = 0;
        // SAFETY: both calls only read; pid is writable.
        unsafe {
            let window = GetShellWindow();
            if window.is_null() || GetWindowThreadProcessId(window, &mut pid) == 0 {
                return Err(none());
            }
        }
        // SAFETY: the handle, when there is one, is owned at once.
        let process = unsafe {
            OpenProcess(
                PROCESS_CREATE_PROCESS | PROCESS_DUP_HANDLE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if process.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: OpenProcess just returned this handle, which nothing else owns.
        let process = unsafe { OwnedHandle::from_raw_handle(process) };
        // The child takes the shell's token: the same user and elevation, or it stays where it is.
        // SAFETY: GetCurrentProcess is a pseudo handle that needs no closing.
        let mine = Identity::of(unsafe { GetCurrentProcess() })?;
        if Identity::of(process.as_raw_handle() as HANDLE)? != mine {
            return Err(io::Error::other(
                "the Windows shell runs as another user, or at another elevation, than this process",
            ));
        }
        Ok(process)
    }

    /// Copies of this process's standard handles inside another process, closed there when dropped.
    struct Copies {
        into: HANDLE,
        /// stdin, stdout, stderr: null where there is none.
        handles: [HANDLE; 3],
    }

    impl Copies {
        fn of_std(into: HANDLE) -> io::Result<Copies> {
            let mut copies = Copies {
                into,
                handles: [std::ptr::null_mut(); 3],
            };
            let source = unsafe { GetCurrentProcess() };
            for (slot, id) in copies.handles.iter_mut().zip([
                STD_INPUT_HANDLE,
                STD_OUTPUT_HANDLE,
                STD_ERROR_HANDLE,
            ]) {
                // SAFETY: GetStdHandle only reads this process's table; the copy, inheritable, lands in `into`.
                unsafe {
                    let handle = GetStdHandle(id);
                    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                        continue;
                    }
                    // A handle that cannot be copied is no reason to start without it: the caller falls back.
                    if DuplicateHandle(source, handle, into, slot, 0, 1, DUPLICATE_SAME_ACCESS) == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                }
            }
            Ok(copies)
        }

        fn present(&self) -> Vec<HANDLE> {
            self.handles
                .iter()
                .copied()
                .filter(|h| !h.is_null())
                .collect()
        }
    }

    impl Drop for Copies {
        fn drop(&mut self) {
            for copy in self.present() {
                // SAFETY: closes, in the process they were made in, a copy made there and nothing else.
                unsafe {
                    DuplicateHandle(
                        self.into,
                        copy,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        0,
                        0,
                        DUPLICATE_CLOSE_SOURCE,
                    )
                };
            }
        }
    }

    /// Starts `command` as a child of the Windows shell instead of this process, so that it is in neither
    /// the job nor the package context of the Claude Desktop that started this one, with this process's
    /// standard handles and the working folder and environment `command` has. It is in this process's
    /// kill-on-close job from its first instruction, so it and what it starts end when this process does,
    /// however that happens (ADR 0030).
    ///
    /// `command` is a program and its arguments, its environment changes and its working folder. Its
    /// standard handles (`Command::stdin`…), `creation_flags` and `env_clear` are not honored: the
    /// handles are this process's, the window is hidden, and the environment is this process's with the
    /// changes. `command.get_program()` is the path of a program. An error means nothing was started.
    ///
    /// A process started as a child of another takes that one's job, token and inheritable handles, not its
    /// creator's: the job comes from the list given here, the token is the shell's (so it is only used when
    /// it is this process's own user and elevation), and the standard handles are copied into the shell for
    /// the creation and closed there at once.
    pub fn outside(command: &Command) -> io::Result<Outside> {
        let wide = |s: &OsStr| s.encode_wide().collect::<Vec<u16>>();
        let program = wide(command.get_program());
        let args: Vec<_> = command.get_args().map(OsStr::to_os_string).collect();
        let changes = command
            .get_envs()
            .map(|(k, v)| (k.to_os_string(), v.map(OsStr::to_os_string)));
        let vars = environment(std::env::vars_os(), changes);
        let var = |name: &str| vars.iter().find(|(k, _)| k.eq_ignore_ascii_case(name));
        if let (Some((_, local)), Some((_, roaming))) = (var("LOCALAPPDATA"), var("APPDATA"))
            && let Some(found) =
                private_appdata_use(&vars, &args, Path::new(local), Path::new(roaming))
        {
            return Err(io::Error::other(format!(
                "{found}, which only the package's processes see"
            )));
        }
        let mut line = command_line(&program, &args.iter().map(|a| wide(a)).collect::<Vec<_>>());
        line.push(0);
        let env = environment_block(
            &vars
                .iter()
                .map(|(k, v)| (wide(k), wide(v)))
                .collect::<Vec<_>>(),
        );
        let cwd = command.get_current_dir().map(|dir| {
            let mut dir = wide(dir.as_os_str());
            dir.push(0);
            dir
        });

        let parent = shell()?;
        let parent_handle = parent.as_raw_handle() as HANDLE;
        let job = crate::process::job()?;
        let copies = Copies::of_std(parent_handle)?;
        let inherited = copies.present();

        // SAFETY: a zeroed STARTUPINFOEXW is the documented starting point; every pointer in it, and the
        // attribute list, outlive the CreateProcessW call, and the list is deleted after it.
        let created = unsafe {
            let mut startup: STARTUPINFOEXW = std::mem::zeroed();
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            if !inherited.is_empty() {
                startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                startup.StartupInfo.hStdInput = copies.handles[0];
                startup.StartupInfo.hStdOutput = copies.handles[1];
                startup.StartupInfo.hStdError = copies.handles[2];
            }
            let count = if inherited.is_empty() { 2 } else { 3 };
            let mut size = 0;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &mut size);
            let mut list = vec![0u64; size.div_ceil(8)];
            startup.lpAttributeList = list.as_mut_ptr().cast();
            let mut info: PROCESS_INFORMATION = std::mem::zeroed();
            let built =
                InitializeProcThreadAttributeList(startup.lpAttributeList, count, 0, &mut size)
                    != 0;
            let set = |attribute: u32, value: *const std::ffi::c_void, size: usize| {
                UpdateProcThreadAttribute(
                    startup.lpAttributeList,
                    0,
                    attribute as usize,
                    value,
                    size,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ) != 0
            };
            let handle = std::mem::size_of::<HANDLE>();
            let attributes = built
                && set(
                    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS,
                    (&raw const parent_handle).cast(),
                    handle,
                )
                && set(
                    PROC_THREAD_ATTRIBUTE_JOB_LIST,
                    (&raw const job).cast(),
                    handle,
                )
                && (inherited.is_empty()
                    || set(
                        PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                        inherited.as_ptr().cast(),
                        inherited.len() * handle,
                    ));
            let created = attributes
                && CreateProcessW(
                    // No application name: the quoted program leads the command line.
                    std::ptr::null(),
                    line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    i32::from(!inherited.is_empty()),
                    CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                    env.as_ptr().cast(),
                    cwd.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                    &startup.StartupInfo,
                    &mut info,
                ) != 0;
            let error = io::Error::last_os_error();
            if built {
                DeleteProcThreadAttributeList(startup.lpAttributeList);
            }
            if created { Ok(info) } else { Err(error) }
        };
        drop(copies);
        let info = created?;
        // SAFETY: CreateProcessW just returned these handles, which nothing else owns.
        let (process, _thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(info.hProcess),
                OwnedHandle::from_raw_handle(info.hThread),
            )
        };
        Ok(Outside(process))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    #[cfg(windows)]
    use std::process::Command;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    fn quoted(s: &str) -> String {
        let mut out = Vec::new();
        quote(&wide(s), &mut out);
        String::from_utf16(&out).unwrap()
    }

    #[test]
    fn an_argument_is_quoted_only_when_it_needs_it() {
        assert_eq!(quoted("plain"), "plain");
        assert_eq!(quoted(""), "\"\"");
        assert_eq!(quoted("two words"), "\"two words\"");
        // Backslashes count only before a quote, or before the closing one.
        assert_eq!(quoted(r"C:\no\spaces\"), r"C:\no\spaces\");
        assert_eq!(quoted(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quoted(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quoted(r#"a\"b"#), r#""a\\\"b""#);
    }

    #[test]
    fn a_command_line_quotes_the_program_and_each_argument() {
        let line = command_line(
            &wide(r"C:\Users\José & Ana\claude.exe"),
            &[wide("--model"), wide("big model"), wide("")],
        );
        assert_eq!(
            String::from_utf16(&line).unwrap(),
            r#""C:\Users\José & Ana\claude.exe" --model "big model" """#
        );
    }

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    fn names(vars: &[(OsString, OsString)]) -> Vec<String> {
        vars.iter()
            .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy()))
            .collect()
    }

    #[test]
    fn a_change_replaces_a_variable_whatever_the_case_of_its_name() {
        let base = [
            (os("Anthropic_Base_Url"), os("https://elsewhere")),
            (os("Path"), os("a")),
            (os("zed"), os("1")),
            (os("Gone"), os("x")),
        ];
        let changes = [
            (os("ANTHROPIC_BASE_URL"), Some(os("http://127.0.0.1:8789"))),
            (os("GONE"), None),
            (os("new"), Some(os("2"))),
        ];
        // One entry per name, mmate's value and spelling winning, removed ones gone, sorted without case.
        assert_eq!(
            names(&environment(base, changes)),
            [
                "ANTHROPIC_BASE_URL=http://127.0.0.1:8789",
                "new=2",
                "Path=a",
                "zed=1"
            ]
        );
    }

    #[test]
    fn an_environment_block_ends_each_entry_and_the_block() {
        let var = |n: &str, v: &str| (wide(n), wide(v));
        let block = environment_block(&[var("A", "2"), var("B", "")]);
        let text: Vec<String> = block
            .split(|&c| c == 0)
            .map(|s| String::from_utf16(s).unwrap())
            .collect();
        // Two entries, then the empty string that ends the last one, then the block's own NUL.
        assert_eq!(text, ["A=2", "B=", "", ""]);
        assert_eq!(environment_block(&[]), [0, 0]);
    }

    #[test]
    fn only_the_data_folders_of_the_store_package_count() {
        let local = Path::new("/u/AppData/Local");
        let at = |p: &str| in_store_data(Path::new(p), local);
        assert!(at(
            "/u/AppData/Local/Claude-Data/claude_x/claude-code/2/h/claude.exe"
        ));
        assert!(at("/u/AppData/Local/Claude-3p/claude-code/2/h/claude.exe"));
        // Windows paths differ in case, which `strip_prefix` does not forgive.
        assert!(at(
            "/U/appdata/local/claude-data/claude_x/claude-code/2/h/claude.exe"
        ));
        assert!(at("/u/AppData/Local/CLAUDE-3P/claude-code/2/h/claude.exe"));
        // The exe installer's folder, and a folder of the same name elsewhere.
        assert!(!at("/u/AppData/Local/Claude/claude-code/2/h/claude.exe"));
        assert!(!at("/elsewhere/Claude-Data/claude.exe"));
        assert!(!at("/u/AppData/Local/Claude-Data-old/claude.exe"));
        assert!(!at("/u/AppData/Local"));
    }

    #[test]
    fn what_only_the_package_sees_is_told_from_what_both_see() {
        let (local, roaming) = (
            Path::new("/u/AppData/Local"),
            Path::new("/u/AppData/Roaming"),
        );
        let private = |p: &str| private_path(Path::new(p), local, roaming);
        assert!(private("/u/AppData/Roaming/claude"));
        assert!(private("/U/APPDATA/ROAMING/claude"));
        assert!(private("/u/AppData/Local/claude-cli-nodejs"));
        assert!(private("/u/AppData/Local/Claude/cache"));
        // The folders both views share, and anything outside AppData.
        assert!(!private("/u/AppData/Local/Claude-Data/claude_x/session"));
        assert!(!private("/u/AppData/Local/Claude-3p/configLibrary"));
        assert!(!private("/u/AppData/Local/Temp/claude/s/1"));
        assert!(!private("/u/AppData/Local/Claude/logs/main.log"));
        assert!(!private("/u/.claude"));
        assert!(!private("/u/AppData/Local"));
    }

    #[test]
    fn a_config_folder_in_the_private_copy_stops_the_breakaway() {
        let (local, roaming) = (
            PathBuf::from("/u/AppData/Local"),
            PathBuf::from("/u/AppData/Roaming"),
        );
        let find = |env: &[(&str, &str)], args: &[&str]| {
            let env: Vec<_> = env.iter().map(|(k, v)| (os(k), os(v))).collect();
            let args: Vec<_> = args.iter().map(|a| os(a)).collect();
            private_appdata_use(&env, &args, &local, &roaming)
        };
        // Desktop's own variables and arguments are in folders both views share.
        assert_eq!(
            find(
                &[
                    (
                        "CLAUDE_CODE_EXECPATH",
                        "/u/AppData/Local/Claude-Data/p/claude.exe"
                    ),
                    (
                        "CLAUDE_CODE_CHILD_NOTES_DIR",
                        "/u/AppData/Local/Temp/claude/n"
                    ),
                    ("OTHER", "/u/AppData/Roaming/x"),
                ],
                &[
                    "--add-dir=/u/AppData/Local/Claude-Data/p/notes",
                    "--model=big"
                ]
            ),
            None
        );
        let by_variable = find(&[("Claude_Config_Dir", "/u/AppData/Roaming/claude")], &[]);
        assert!(by_variable.unwrap().starts_with("Claude_Config_Dir is "));
        assert!(find(&[], &["--settings=/u/AppData/Roaming/s.json"]).is_some());
        assert!(find(&[], &["/u/AppData/Local/claude-cli-nodejs/x"]).is_some());
    }

    /// Whether this session has a Windows shell to start a child of, which a desktop has and a service does not.
    #[cfg(windows)]
    fn has_shell() -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetShellWindow;
        // SAFETY: only reads.
        let has = !unsafe { GetShellWindow() }.is_null();
        if !has {
            eprintln!("SKIPPED: this session has no Windows shell window to be the parent");
        }
        has
    }

    /// The process id of the Windows shell, and the parent of a process.
    #[cfg(windows)]
    fn shell_pid() -> u32 {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetShellWindow, GetWindowThreadProcessId,
        };
        let mut pid = 0;
        // SAFETY: both calls only read; pid is writable.
        unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut pid) };
        pid
    }

    #[cfg(windows)]
    fn parent_of(pid: u32) -> Option<u32> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        };
        // SAFETY: the snapshot and the entry are used as the calls document, and the snapshot is closed.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut parent = None;
            let mut more = Process32FirstW(snapshot, &mut entry);
            while more != 0 {
                if entry.th32ProcessID == pid {
                    parent = Some(entry.th32ParentProcessID);
                }
                more = Process32NextW(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
            parent
        }
    }

    #[cfg(windows)]
    #[test]
    fn outside_starts_a_child_of_the_shell_with_its_environment_and_folder() {
        if !has_shell() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("mmate outside {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut command = Command::new("cmd.exe");
        command
            .args([
                "/d",
                "/c",
                "echo %MMATE_OUTSIDE%>seen.txt & cd >>seen.txt & ping -n 4 127.0.0.1 >nul & exit 7",
            ])
            .env("mmate_outside", "a value")
            .current_dir(&dir);
        let child = outside(&command).unwrap();
        // Its parent is the shell, not this test.
        assert_eq!(parent_of(child.id()), Some(shell_pid()));
        assert_eq!(child.wait().unwrap(), 7);
        let seen = std::fs::read_to_string(dir.join("seen.txt")).unwrap();
        let mut lines = seen.lines();
        // cmd keeps the space before its `>`.
        assert_eq!(lines.next().map(str::trim_end), Some("a value"));
        assert_eq!(
            PathBuf::from(lines.next().unwrap()).file_name(),
            dir.file_name()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn outside_refuses_a_command_that_would_read_the_private_copy() {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap();
        let mut command = Command::new("cmd.exe");
        command
            .args(["/c", "exit 0"])
            .env("CLAUDE_CONFIG_DIR", local.join("private-claude-config"));
        let refused = outside(&command).err().expect("nothing was started");
        assert!(
            refused.to_string().contains("CLAUDE_CONFIG_DIR"),
            "{refused}"
        );
    }
}
