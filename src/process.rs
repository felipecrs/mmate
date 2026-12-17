//! Starting processes where the platforms differ: the shared router must outlive the session that
//! started it, and a router replaced on disk hands its listening socket to its successor, so the
//! port is never closed while sessions use it.

use std::ffi::OsString;
use std::io;
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};

/// Starts a child that keeps running whatever happens to this process's terminal: in its own
/// session on Unix, without a console on Windows (Claude Desktop starts the shim hidden, and a
/// child with a console of its own would show one).
/// Stops the standard handles from being inherited by programs started after this. On Windows a child inherits every
/// inheritable handle, the pipes that carry this program's output included, so a router started by `mmate start` would hold
/// the output of whoever captures it open for as long as it runs, and that caller would never see the end of it.
pub fn keep_std_handles_private() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
        };
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: GetStdHandle only reads this process's handle table; SetHandleInformation changes a flag of a
            // handle it owns.
            unsafe {
                let handle = GetStdHandle(id);
                if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
                }
            }
        }
    }
}

pub fn detached(mut command: Command) -> Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS (winbase.h): the child gets no console, neither inherited nor new.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        command.creation_flags(DETACHED_PROCESS);
    }
    command
}

/// A helper child that shows no window: a console program started from a process without a console
/// (as the router often is) would open one of its own on Windows.
pub fn hidden(mut command: Command) -> Command {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW (winbase.h): the console program gets a console nobody sees.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// Ends a child and everything it started (a launcher that starts the real program, as a version
/// manager's shim does, would otherwise leave the program running).
pub fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(unix)]
    // SAFETY: signals the process group `hidden` gave the child; no memory is touched.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Ends the process `pid` (not its children: a router's helpers die with it, see `die_with_me`).
pub fn kill(pid: u32) -> io::Result<()> {
    #[cfg(windows)]
    {
        let mut command = Command::new("taskkill");
        command.args(["/F", "/PID", &pid.to_string()]);
        let status = hidden(command)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("taskkill exited with {status}")))
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: sends a signal; no memory is touched.
        match unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

/// Makes a child die with this process, whatever ends this one, so a helper never outlives the
/// router that needed it. Call before `spawn`, and `bind` after it.
///
/// Linux: the kernel sends the child SIGKILL when the parent thread that spawned it ends. Windows
/// does it in `bind`, with a job object. (Other Unixes have neither, so a helper there is left to
/// notice the router is gone.)
pub fn die_with_me(command: &mut Command) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: prctl is async-signal-safe and touches nothing but this process's own flag.
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = command;
}

/// The other half of `die_with_me`. Children of the child join
/// the same job, so they go with it.
pub fn bind(child: &Child) -> io::Result<()> {
    #[cfg(windows)]
    return windows::bind(child);
    #[cfg(not(windows))]
    {
        let _ = child;
        Ok(())
    }
}

/// The listener a retiring router passed to this one. `None` when this process was started
/// ordinarily; an error when one was meant to come and did not arrive intact.
pub fn take(args: &[OsString]) -> Option<io::Result<TcpListener>> {
    #[cfg(unix)]
    {
        let fd = args
            .iter()
            .position(|a| a == "--fd")
            .and_then(|i| args.get(i + 1))
            .and_then(|v| v.to_str())
            .and_then(|v| v.parse::<i32>().ok())?;
        use std::os::fd::FromRawFd;
        // SAFETY: the retiring router duplicated its listener for this process, which owns it.
        Some(Ok(unsafe { TcpListener::from_raw_fd(fd) }))
    }
    #[cfg(windows)]
    {
        args.iter().any(|a| a == "--fd").then(windows::take)
    }
}

/// Starts a fresh copy of this binary to serve in this router's place, on this router's
/// listener, so no connection is refused between the two. The successor only proves it starts
/// once it is running: the caller keeps serving until then.
/// Where this program's file was when it started. Linux reports a file renamed while it runs under its
/// new name, so a router replaced by `cargo install` would otherwise look at the old file.
pub fn exe_path() -> io::Result<std::path::PathBuf> {
    static START: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    START
        .get_or_init(|| std::env::current_exe().ok())
        .clone()
        .ok_or_else(|| io::Error::other("cannot find the program's own file"))
}

pub fn hand_over(listener: &TcpListener) -> io::Result<Child> {
    let me = exe_path()?;
    let mut command = detached(Command::new(me));
    command
        .args(["serve", "--on-demand"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // A descriptor is inherited by number, and dup clears close-on-exec on its copy, so the
        // successor keeps the socket, and with it the port. The number goes on the command line.
        // SAFETY: dup only duplicates a descriptor this process holds.
        let kept = unsafe { libc::dup(listener.as_raw_fd()) };
        if kept < 0 {
            return Err(io::Error::last_os_error());
        }
        command.args(["--fd", &kept.to_string()]);
        let child = command.spawn();
        // SAFETY: kept is a descriptor this function created, which the spawn has copied or not.
        unsafe { libc::close(kept) };
        child
    }
    #[cfg(windows)]
    {
        windows::hand_over(command, listener)
    }
}

/// Whether `binary` sits in the data folder of Claude Desktop's Microsoft Store package: `Claude-Data` right
/// under `local` (`%LOCALAPPDATA%`). A Claude Code run from there is started by a Desktop whose processes
/// the package gives a private copy of AppData (ADR 0030); the exe installer's `Claude` folder has none.
pub fn in_store_data(binary: &std::path::Path, local: &std::path::Path) -> bool {
    binary.strip_prefix(local).is_ok_and(|rest| {
        rest.components().next().is_some_and(|first| {
            first
                .as_os_str()
                .to_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("Claude-Data"))
        })
    })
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
    let mut line = Vec::new();
    // Always quoted: a path may hold spaces, and a program name holds no quote.
    line.push(0x22);
    line.extend_from_slice(program);
    line.push(0x22);
    for arg in args {
        line.push(0x20);
        quote(arg, &mut line);
    }
    line
}

/// The environment `CreateProcessW` takes: `NAME=value` strings, each ended by a NUL, sorted by name
/// without regard to case, and a last NUL. Later entries replace earlier ones of the same name.
#[cfg(any(windows, test))]
fn environment_block(vars: impl IntoIterator<Item = (Vec<u16>, Vec<u16>)>) -> Vec<u16> {
    let fold = |name: &[u16]| -> Vec<u16> {
        name.iter()
            .map(|&c| {
                if (0x61..=0x7A).contains(&c) {
                    c - 0x20
                } else {
                    c
                }
            })
            .collect()
    };
    let mut sorted = std::collections::BTreeMap::new();
    for (name, value) in vars {
        sorted.insert(fold(&name), (name, value));
    }
    let mut block = Vec::new();
    for (name, value) in sorted.into_values() {
        block.extend(name);
        block.push(0x3D);
        block.extend(value);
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
pub use windows::{Outside, outside};

#[cfg(windows)]
mod windows {
    //! A socket cannot be inherited the way a descriptor is: the successor recreates it from a
    //! `WSAPROTOCOL_INFOW` describing this socket *as seen by that process*, so it can only be
    //! written once the successor exists. It goes through the successor's stdin.

    use super::{TcpListener, command_line, environment_block};
    use std::io::{self, Read, Write};
    use std::os::windows::io::{
        AsRawHandle, AsRawSocket, FromRawHandle, FromRawSocket, OwnedHandle, RawSocket,
    };
    use std::process::{Child, Command, Stdio};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, INVALID_SOCKET, IPPROTO_TCP, SOCK_STREAM, SOCKET, SOCKET_ERROR,
        WSA_FLAG_NO_HANDLE_INHERIT, WSADATA, WSADuplicateSocketW, WSAGetLastError,
        WSAPROTOCOL_INFOW, WSASocketW, WSAStartup,
    };

    fn last_error() -> io::Error {
        // SAFETY: WSAGetLastError only reads a value of this thread.
        io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
    }

    /// Winsock has to be started in a process before its first socket call, which the standard
    /// library would otherwise do lazily.
    fn startup() -> io::Result<()> {
        // SAFETY: WSADATA is plain memory for the call to fill in, and 2.2 is the version every
        // supported Windows provides.
        let mut data: WSADATA = unsafe { std::mem::zeroed() };
        if unsafe { WSAStartup(0x0202, &mut data) } == SOCKET_ERROR {
            return Err(last_error());
        }
        Ok(())
    }

    /// The bytes of a `WSAPROTOCOL_INFOW`, to send or receive it whole.
    fn bytes(info: &mut WSAPROTOCOL_INFOW) -> &mut [u8] {
        // SAFETY: WSAPROTOCOL_INFOW is a plain C struct, so its bytes are its value.
        unsafe {
            std::slice::from_raw_parts_mut(
                (info as *mut WSAPROTOCOL_INFOW).cast::<u8>(),
                std::mem::size_of::<WSAPROTOCOL_INFOW>(),
            )
        }
    }

    /// One job for the whole process, kept open until it exits: when the last handle closes, Windows
    /// ends everything in it.
    pub(super) fn bind(child: &Child) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        bind_handle(child.as_raw_handle() as HANDLE)
    }

    fn bind_handle(process: HANDLE) -> io::Result<()> {
        use std::sync::OnceLock;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        static JOB: OnceLock<usize> = OnceLock::new();
        let job = match JOB.get() {
            Some(job) => *job,
            None => {
                // SAFETY: a fresh unnamed job, configured through a zeroed plain C struct, whose
                // handle is stored for the life of the process and never closed.
                let handle = unsafe {
                    let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                    if job.is_null() {
                        return Err(io::Error::last_os_error());
                    }
                    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                    if SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&raw const limits).cast(),
                        std::mem::size_of_val(&limits) as u32,
                    ) == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
                    job as usize
                };
                *JOB.get_or_init(|| handle)
            }
        };
        // SAFETY: both handles are valid: the job lives for the process, the process is borrowed.
        if unsafe { AssignProcessToJobObject(job as HANDLE, process) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Claude Code, started outside the package's AppData virtualization: see [`outside`].
    pub struct Outside(OwnedHandle);

    impl Outside {
        pub fn id(&self) -> u32 {
            // SAFETY: the handle is the process this value owns.
            unsafe {
                windows_sys::Win32::System::Threading::GetProcessId(self.0.as_raw_handle() as HANDLE)
            }
        }

        /// Waits for it to end and returns its exit code.
        pub fn wait(&self) -> io::Result<u32> {
            use windows_sys::Win32::System::Threading::{
                GetExitCodeProcess, INFINITE, WaitForSingleObject,
            };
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
            Ok(code)
        }
    }

    /// Who a process runs as: its user, its session and whether it is elevated.
    #[derive(PartialEq)]
    struct Identity {
        user: Vec<u8>,
        session: u32,
        elevated: u32,
    }

    impl Identity {
        fn of(process: HANDLE) -> io::Result<Identity> {
            use windows_sys::Win32::Security::{
                GetLengthSid, GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
                TokenElevation, TokenSessionId, TokenUser,
            };
            use windows_sys::Win32::System::Threading::OpenProcessToken;
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: token is writable; the handle it receives is owned at once.
            if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: OpenProcessToken just returned this handle, which nothing else owns.
            let token = unsafe { OwnedHandle::from_raw_handle(token) };
            let token = token.as_raw_handle() as HANDLE;
            // The answer of one query, in a buffer of `len` bytes (8-aligned): a fixed-size class wants exactly its size.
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
            let session = query(TokenSessionId, 4)?[0] as u32;
            let elevation = query(TokenElevation, 4)?;
            // SAFETY: the buffer holds a TOKEN_ELEVATION.
            let elevated =
                unsafe { (*elevation.as_ptr().cast::<TOKEN_ELEVATION>()).TokenIsElevated };
            Ok(Identity {
                user,
                session,
                elevated,
            })
        }
    }

    /// The process of the Windows shell (`explorer.exe`, found by the window that is the desktop) when it runs
    /// as this process does: the shell of the user who runs Desktop, which is in no job and in none of the
    /// package's context. Opened for the rights a parent needs. A folder window's own `explorer.exe` is not it.
    fn shell() -> io::Result<OwnedHandle> {
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_CREATE_PROCESS, PROCESS_DUP_HANDLE,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetShellWindow, GetWindowThreadProcessId,
        };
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

    /// Starts `command` as a child of the Windows shell instead of this process, so that it is in neither the
    /// job nor the package context of the Claude Desktop that started this one, with this process's
    /// standard handles, working folder and environment. It is in this process's kill-on-close job, so it
    /// and what it starts end when this process does, however that happens (ADR 0030).
    ///
    /// A process started with `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` takes the job, the token and the
    /// inheritable handles of that parent, not of its creator: the standard handles are copied into
    /// the shell for the creation and closed there at once.
    pub fn outside(command: &Command) -> io::Result<Outside> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{
            DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS, DuplicateHandle, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::System::Console::{
            GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        use windows_sys::Win32::System::Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
            InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_INFORMATION, ResumeThread,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
        };
        let wide = |s: &std::ffi::OsStr| s.encode_wide().collect::<Vec<u16>>();
        let nul = |mut v: Vec<u16>| {
            v.push(0);
            v
        };
        let program = wide(command.get_program());
        let args: Vec<Vec<u16>> = command.get_args().map(wide).collect();
        let mut line = nul(command_line(&program, &args));
        let mut vars: std::collections::BTreeMap<_, _> = std::env::vars_os()
            .map(|(k, v)| (wide(&k), wide(&v)))
            .collect();
        for (name, value) in command.get_envs() {
            match value {
                Some(value) => vars.insert(wide(name), wide(value)),
                None => vars.remove(&wide(name)),
            };
        }
        let env = environment_block(vars);
        let cwd = command.get_current_dir().map(|d| nul(wide(d.as_os_str())));

        let parent = shell()?;
        let parent_handle = parent.as_raw_handle() as HANDLE;
        // SAFETY: GetCurrentProcess is a pseudo handle that needs no closing.
        let me = unsafe { GetCurrentProcess() };
        let mut std_handles: [HANDLE; 3] = [std::ptr::null_mut(); 3];
        for (slot, id) in
            std_handles
                .iter_mut()
                .zip([STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE])
        {
            // SAFETY: GetStdHandle only reads this process's table; the copy lands in explorer, inheritable.
            unsafe {
                let handle = GetStdHandle(id);
                if !handle.is_null()
                    && handle != INVALID_HANDLE_VALUE
                    && DuplicateHandle(me, handle, parent_handle, slot, 0, 1, DUPLICATE_SAME_ACCESS)
                        == 0
                {
                    *slot = std::ptr::null_mut();
                }
            }
        }
        let copies: Vec<HANDLE> = std_handles
            .iter()
            .copied()
            .filter(|h| !h.is_null())
            .collect();
        let close_copies = || {
            for copy in &copies {
                // SAFETY: closes, in explorer, the copy made above and nothing else.
                unsafe {
                    DuplicateHandle(
                        parent_handle,
                        *copy,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        0,
                        0,
                        DUPLICATE_CLOSE_SOURCE,
                    )
                };
            }
        };

        // SAFETY: a zeroed STARTUPINFOEXW is the documented starting point; every pointer in it, and the
        // attribute list, outlive the CreateProcessW call, and the list is deleted after it.
        let created = unsafe {
            let mut startup: STARTUPINFOEXW = std::mem::zeroed();
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            if !copies.is_empty() {
                startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
                startup.StartupInfo.hStdInput = std_handles[0];
                startup.StartupInfo.hStdOutput = std_handles[1];
                startup.StartupInfo.hStdError = std_handles[2];
            }
            let count = if copies.is_empty() { 1 } else { 2 };
            let mut size = 0;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), count, 0, &mut size);
            let mut list = vec![0u64; size.div_ceil(8)];
            startup.lpAttributeList = list.as_mut_ptr().cast();
            let mut info: PROCESS_INFORMATION = std::mem::zeroed();
            let parent_value = parent_handle;
            let built =
                InitializeProcThreadAttributeList(startup.lpAttributeList, count, 0, &mut size)
                    != 0
                    && UpdateProcThreadAttribute(
                        startup.lpAttributeList,
                        0,
                        PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                        (&raw const parent_value).cast(),
                        std::mem::size_of::<HANDLE>(),
                        std::ptr::null_mut(),
                        std::ptr::null(),
                    ) != 0
                    && (copies.is_empty()
                        || UpdateProcThreadAttribute(
                            startup.lpAttributeList,
                            0,
                            PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                            copies.as_ptr().cast(),
                            copies.len() * std::mem::size_of::<HANDLE>(),
                            std::ptr::null_mut(),
                            std::ptr::null(),
                        ) != 0);
            let created = built
                && CreateProcessW(
                    // No application name: the quoted program leads the command line, and a bare name is
                    // looked up as `Command` looks it up.
                    std::ptr::null(),
                    line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    i32::from(!copies.is_empty()),
                    CREATE_NO_WINDOW
                        | EXTENDED_STARTUPINFO_PRESENT
                        | CREATE_SUSPENDED
                        | CREATE_UNICODE_ENVIRONMENT,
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
        close_copies();
        let info = created?;
        // SAFETY: CreateProcessW just returned these handles, which nothing else owns.
        let (process, thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(info.hProcess),
                OwnedHandle::from_raw_handle(info.hThread),
            )
        };
        let process_handle = process.as_raw_handle() as HANDLE;
        // Still suspended: a process that cannot be tied to this one's lifetime is not left running.
        if let Err(e) = bind_handle(process_handle) {
            // SAFETY: ends the process this function just created.
            unsafe { TerminateProcess(process_handle, 1) };
            return Err(e);
        }
        // SAFETY: the thread is the suspended main thread of the process created above.
        unsafe { ResumeThread(thread.as_raw_handle() as HANDLE) };
        Ok(Outside(process))
    }

    pub(super) fn take() -> io::Result<TcpListener> {
        startup()?;
        // SAFETY: an all-zero WSAPROTOCOL_INFOW is a valid buffer for stdin to overwrite.
        let mut info: WSAPROTOCOL_INFOW = unsafe { std::mem::zeroed() };
        io::stdin().lock().read_exact(bytes(&mut info))?;
        // SAFETY: info now describes a socket as seen by this process, and the flag asks for one
        // no child of this router inherits by accident.
        let socket = unsafe {
            WSASocketW(
                AF_INET as i32,
                SOCK_STREAM,
                IPPROTO_TCP,
                &info,
                0,
                WSA_FLAG_NO_HANDLE_INHERIT,
            )
        };
        if socket == INVALID_SOCKET {
            return Err(last_error());
        }
        // SAFETY: WSASocketW just returned this socket, which nothing else owns.
        let listener = unsafe { TcpListener::from_raw_socket(socket as RawSocket) };
        // tokio needs a listener that is non-blocking, and on Windows that mode belongs to one
        // socket: it does not carry over from the one this was duplicated from.
        listener.set_nonblocking(true)?;
        Ok(listener)
    }

    pub(super) fn hand_over(mut command: Command, listener: &TcpListener) -> io::Result<Child> {
        // SAFETY: an all-zero WSAPROTOCOL_INFOW is a valid buffer for the call to fill in.
        let mut info: WSAPROTOCOL_INFOW = unsafe { std::mem::zeroed() };
        let mut successor = command.arg("--fd").stdin(Stdio::piped()).spawn()?;
        // SAFETY: the listener's socket is open, and info is writable for its whole size.
        let described = unsafe {
            WSADuplicateSocketW(
                listener.as_raw_socket() as SOCKET,
                successor.id(),
                &mut info,
            )
        };
        let mut stdin = successor.stdin.take();
        if described == SOCKET_ERROR {
            let _ = successor.kill();
            return Err(last_error());
        }
        // Dropping the pipe's end after the write tells the successor it has everything.
        let Some(stdin) = stdin.as_mut() else {
            let _ = successor.kill();
            return Err(io::Error::other("the successor has no stdin"));
        };
        if let Err(e) = stdin.write_all(bytes(&mut info)) {
            let _ = successor.kill();
            return Err(e);
        }
        Ok(successor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn an_environment_is_sorted_without_case_and_a_later_value_wins() {
        let var = |n: &str, v: &str| (wide(n), wide(v));
        let block = environment_block([var("b", "1"), var("A", "2"), var("B", "3")]);
        let text: Vec<String> = block
            .split(|&c| c == 0)
            .map(|s| String::from_utf16(s).unwrap())
            .collect();
        // Two names, then the empty string that ends the last one, then the block's own NUL.
        assert_eq!(text, ["A=2", "B=3", "", ""]);
        assert_eq!(environment_block([]), [0, 0]);
    }

    #[test]
    fn only_the_data_folder_of_the_store_package_counts() {
        let local = std::path::Path::new("/u/AppData/Local");
        let at = |p: &str| in_store_data(std::path::Path::new(p), local);
        assert!(at(
            "/u/AppData/Local/Claude-Data/claude_x/claude-code/2/h/claude.exe"
        ));
        assert!(at(
            "/u/AppData/Local/claude-data/claude_x/claude-code/2/h/claude.exe"
        ));
        // The exe installer's folders, and a folder of the same name elsewhere.
        assert!(!at("/u/AppData/Local/Claude/claude-code/2/h/claude.exe"));
        assert!(!at("/u/AppData/Local/Claude-3p/claude-code/2/h/claude.exe"));
        assert!(!at("/elsewhere/Claude-Data/claude.exe"));
        assert!(!at("/u/AppData/Local/Claude-Data-old/claude.exe"));
    }

    /// Needs the Windows shell of this user and session, which a desktop has and a service does not.
    #[cfg(windows)]
    #[test]
    fn outside_starts_a_child_of_explorer_with_its_environment_and_folder() {
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        };
        let dir = std::env::temp_dir().join(format!("mmate outside {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut command = Command::new("cmd.exe");
        command
            .args([
                "/d",
                "/c",
                "echo %MMATE_OUTSIDE%>seen.txt & cd >>seen.txt & ping -n 4 127.0.0.1 >nul & exit 7",
            ])
            .env("MMATE_OUTSIDE", "a value")
            .current_dir(&dir);
        let child = match outside(&command) {
            Ok(child) => child,
            Err(e) if e.to_string().contains("shell") => return,
            Err(e) => panic!("{e}"),
        };
        // Its parent is the shell, not this test.
        let parent_of = |pid: u32| {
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
                windows_sys::Win32::Foundation::CloseHandle(snapshot);
                parent
            }
        };
        let shell_pid = {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetShellWindow, GetWindowThreadProcessId,
            };
            let mut pid = 0;
            // SAFETY: both calls only read; pid is writable.
            unsafe { GetWindowThreadProcessId(GetShellWindow(), &mut pid) };
            pid
        };
        assert_eq!(parent_of(child.id()), Some(shell_pid));
        assert_eq!(child.wait().unwrap(), 7);
        let seen = std::fs::read_to_string(dir.join("seen.txt")).unwrap();
        let mut lines = seen.lines();
        // cmd keeps the space before its `>`.
        assert_eq!(lines.next().map(str::trim_end), Some("a value"));
        assert_eq!(
            std::path::PathBuf::from(lines.next().unwrap()).file_name(),
            dir.file_name()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
