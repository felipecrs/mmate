//! Starting Claude Code outside Claude Desktop's Microsoft Store package (ADR 0030): the Windows
//! start itself, and what is decided about it without Windows.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Components, Path, PathBuf};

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

/// Where the package's private copy of `path` would be: below `%LOCALAPPDATA%`, a path is also
/// `Packages\<family>\LocalCache\Local\…` for the package's own processes, and below `%APPDATA%` it is
/// `…\LocalCache\Roaming\…`. Only when that copy exists: a path both views see is read through to the real
/// file, which is why a Git for Windows under `%LOCALAPPDATA%\Programs` does not count.
// shortcut: a path spelled with 8.3 names (`FELIPE~1`) or as `\\?\C:\…` is not recognized, nor one inside a
// JSON argument (`--settings '{"x": "…"}'`); Desktop passes long, plain ones.
fn private_copy(path: &Path, local: &Path, roaming: &Path, family: &str) -> Option<PathBuf> {
    let cache = local.join("Packages").join(family).join("LocalCache");
    [(local, "Local"), (roaming, "Roaming")]
        .into_iter()
        .find_map(|(root, side)| {
            let rest: PathBuf = below(path, root)?.collect();
            let copy = cache.join(side).join(&rest);
            (!rest.as_os_str().is_empty() && copy.symlink_metadata().is_ok()).then_some(copy)
        })
}

/// The first thing in what the Claude Code about to start is given that the package keeps a private copy
/// of (`CLAUDE_CONFIG_DIR` there, say): started outside, it would read the real folder instead, which has
/// something else, or nothing. A variable of Claude Code's (`CLAUDE…`, `ANTHROPIC…`), or an argument, or
/// the value of `--name=value`. `family` is the package's (`Claude_…`).
pub fn private_appdata_use(
    env: &[(OsString, OsString)],
    args: &[OsString],
    local: &Path,
    roaming: &Path,
    family: &str,
) -> Option<String> {
    let copy = |v: &OsStr| private_copy(Path::new(v), local, roaming, family);
    for (name, value) in env {
        let upper = name.to_ascii_uppercase();
        let upper = upper.to_string_lossy();
        if (upper.starts_with("CLAUDE") || upper.starts_with("ANTHROPIC"))
            && let Some(copy) = copy(value)
        {
            return Some(format!(
                "{} is {}, and the package's processes see their own copy of it ({})",
                name.to_string_lossy(),
                value.to_string_lossy(),
                copy.display()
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
        if let Some(copy) = copy(OsStr::new(value)) {
            return Some(format!(
                "the argument {text} names a place the package's processes see their own copy of ({})",
                copy.display()
            ));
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
pub use imp::{Outside, outside, package_of, parent_package};

/// Claude Code starts outside a package only on Windows.
#[cfg(not(windows))]
pub fn parent_package() -> Option<String> {
    None
}

#[cfg(windows)]
mod imp {
    use super::{command_line, environment, environment_block, private_appdata_use};
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::process::Command;
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessBasicInformation};
    use windows_sys::Win32::Foundation::{
        DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::{
        GetLengthSid, GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
        TokenElevation, TokenUser,
    };
    use windows_sys::Win32::Storage::Packaging::Appx::GetPackageFamilyName;
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
        DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
        GetExitCodeProcess, GetProcessId, INFINITE, InitializeProcThreadAttributeList, OpenProcess,
        OpenProcessToken, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
        PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_BASIC_INFORMATION, PROCESS_CREATE_PROCESS,
        PROCESS_DUP_HANDLE, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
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
        /// Claude Code has ended by itself, as a tool started from a session and meant to outlive it would
        /// otherwise be ended with it. A shim killed between the two still ends those tools, which is
        /// what a kill is for. If the job cannot be released the tools are ended with the shim: the
        /// exit code of Claude Code is returned all the same.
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
            let _ = crate::process::release();
            Ok(code)
        }
    }

    /// The family of the package (`Claude_pzs8sxrjxfjjc`) the process `pid` has the identity of, when it
    /// has one: a Microsoft Store app, as Claude Desktop is, and not what it starts.
    pub fn package_of(pid: u32) -> Option<String> {
        // SAFETY: the handle is owned at once; the buffer is as long as the length given (a family name
        // is at most 64 characters, with the NUL that the length counts).
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return None;
            }
            let process = OwnedHandle::from_raw_handle(process);
            let mut name = [0u16; 128];
            let mut len = name.len() as u32;
            let found = GetPackageFamilyName(
                process.as_raw_handle() as HANDLE,
                &mut len,
                name.as_mut_ptr(),
            );
            (found == 0)
                .then(|| String::from_utf16_lossy(&name[..(len as usize).saturating_sub(1)]))
        }
    }

    /// The package of the process that started this one, when it is a Store app: Claude Desktop starts the
    /// shim from a process of its package, and what that starts leaks kernel memory (ADR 0030). Claude Code
    /// itself has no identity, which is why its parent is asked and not itself. In a debug build,
    /// `MMATE_TEST_PACKAGE` names the answer, as no test can be started from a Store app.
    pub fn parent_package() -> Option<String> {
        if cfg!(debug_assertions)
            && let Ok(family) = std::env::var("MMATE_TEST_PACKAGE")
        {
            return Some(family);
        }
        package_of(parent_id()?)
    }

    /// The id of the process that started this one.
    // shortcut: the id is not checked against reuse; a shim whose parent has already gone is about to be
    // ended by Desktop anyway.
    pub(super) fn parent_id() -> Option<u32> {
        // SAFETY: a zeroed PROCESS_BASIC_INFORMATION is a valid buffer for the call to fill in.
        unsafe {
            let mut info: PROCESS_BASIC_INFORMATION = std::mem::zeroed();
            let status = NtQueryInformationProcess(
                GetCurrentProcess(),
                ProcessBasicInformation,
                (&raw mut info).cast(),
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            );
            (status >= 0).then_some(info.InheritedFromUniqueProcessId as u32)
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
        if let (Some((_, local)), Some((_, roaming)), Some(family)) =
            (var("LOCALAPPDATA"), var("APPDATA"), parent_package())
            && let Some(found) =
                private_appdata_use(&vars, &args, Path::new(local), Path::new(roaming), &family)
        {
            return Err(io::Error::other(found));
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

    /// A folder of its own for one test, removed when the test is over.
    struct Tree(PathBuf);

    impl Tree {
        fn new(name: &str) -> Tree {
            let dir =
                std::env::temp_dir().join(format!("mmate outside {name} {}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Tree(dir)
        }

        fn file(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            path
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// An AppData with the private copy of a package `Claude_x`, which holds a Claude Code config and a cache.
    fn app_data(tree: &Tree) -> (PathBuf, PathBuf) {
        tree.file("Local/Packages/Claude_x/LocalCache/Roaming/claude/settings.json");
        tree.file("Local/Packages/Claude_x/LocalCache/Local/claude-cli-nodejs/cache");
        // Both views have these: a per-user Git for Windows, and the folders the manifest leaves out.
        tree.file("Local/Programs/Git/bin/bash.exe");
        tree.file("Local/Claude-Data/p/claude.exe");
        (tree.0.join("Local"), tree.0.join("Roaming"))
    }

    #[test]
    fn a_path_the_package_keeps_a_copy_of_is_told_from_one_both_views_see() {
        let tree = Tree::new("copy");
        let (local, roaming) = app_data(&tree);
        let copy = |p: &Path| private_copy(p, &local, &roaming, "Claude_x");
        assert_eq!(
            copy(&roaming.join("claude")),
            Some(local.join("Packages/Claude_x/LocalCache/Roaming/claude"))
        );
        assert!(copy(&roaming.join("claude/settings.json")).is_some());
        assert!(copy(&local.join("claude-cli-nodejs")).is_some());
        // Windows does not tell `Local` from `local`, whatever the rest of the path is.
        let loud = tree.0.join("LOCAL/claude-cli-nodejs");
        assert!(copy(&loud).is_some());
        // Read through to the real file: a Git for Windows under `Programs`, and what the manifest leaves out.
        assert!(copy(&local.join("Programs/Git/bin/bash.exe")).is_none());
        assert!(copy(&local.join("Claude-Data/p/claude.exe")).is_none());
        // Nothing below AppData, nothing of another package, and AppData itself.
        assert!(copy(&tree.0.join("home/.claude")).is_none());
        assert!(private_copy(&roaming.join("claude"), &local, &roaming, "Claude_y").is_none());
        assert!(copy(&local).is_none());
        assert!(copy(&roaming).is_none());
    }

    #[test]
    fn a_config_folder_the_package_keeps_a_copy_of_stops_the_breakaway() {
        let tree = Tree::new("guard");
        let (local, roaming) = app_data(&tree);
        let find = |env: &[(&str, PathBuf)], args: &[PathBuf]| {
            let env: Vec<_> = env
                .iter()
                .map(|(k, v)| (os(k), v.as_os_str().into()))
                .collect();
            let args: Vec<_> = args.iter().map(|a| a.as_os_str().into()).collect();
            private_appdata_use(&env, &args, &local, &roaming, "Claude_x")
        };
        let arg = |flag: &str, path: PathBuf| PathBuf::from(format!("{flag}{}", path.display()));
        // What Desktop gives it, and a per-user Git for Windows, are in places both views see.
        assert_eq!(
            find(
                &[
                    (
                        "CLAUDE_CODE_EXECPATH",
                        local.join("Claude-Data/p/claude.exe")
                    ),
                    (
                        "CLAUDE_CODE_GIT_BASH_PATH",
                        local.join("Programs/Git/bin/bash.exe")
                    ),
                    ("OTHER", roaming.join("claude")),
                ],
                &[
                    arg("--add-dir=", local.join("Claude-Data/p/notes")),
                    arg("--model=", "big".into())
                ]
            ),
            None
        );
        let by_variable = find(&[("Claude_Config_Dir", roaming.join("claude"))], &[]).unwrap();
        assert!(
            by_variable.starts_with("Claude_Config_Dir is "),
            "{by_variable}"
        );
        assert!(by_variable.contains("LocalCache"), "{by_variable}");
        assert!(
            find(
                &[],
                &[arg("--settings=", roaming.join("claude/settings.json"))]
            )
            .is_some()
        );
        assert!(find(&[], &[local.join("claude-cli-nodejs/cache")]).is_some());
    }

    /// Whether this session has a Windows shell to start a child of, which a desktop has and a service does not.
    /// A CI runner without one fails the test, so that a green run is never a run that checked nothing.
    #[cfg(windows)]
    fn has_shell() -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetShellWindow;
        // SAFETY: only reads.
        let has = !unsafe { GetShellWindow() }.is_null();
        if !has {
            assert!(
                std::env::var_os("CI").is_none(),
                "this CI runner has no Windows shell window to be the parent: mark the tests that need one #[ignore]"
            );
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
    fn a_process_that_is_no_store_app_has_no_package() {
        // `MMATE_TEST_PACKAGE` is the way a test says otherwise.
        if std::env::var_os("MMATE_TEST_PACKAGE").is_some() {
            return;
        }
        assert_eq!(package_of(std::process::id()), None);
        assert_eq!(parent_package(), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_parent_is_the_one_toolhelp_names() {
        assert_eq!(imp::parent_id(), parent_of(std::process::id()));
    }
}
