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

/// Ends a child and what it started (a launcher that starts the real program, as a version
/// manager's shim does, would otherwise leave the program running).
///
/// shortcut: on Unix that is the child's process group. What starts a group of its own stays, as each stdio MCP
/// server of Codex does, with only its closed input to end it; walk the process tree if one is seen to stay.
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

/// Runs a [`hidden`] child whose output nobody reads, and ends it ([`kill_tree`]) after `limit`.
///
/// shortcut: the limit is this process's clock, so a router that is stopped leaves the child, hung or not. Not bound
/// with [`die_with_me`]: ending a login's renewal while its token rotates is worse.
pub fn run_within(command: Command, limit: std::time::Duration) {
    use std::process::Stdio;
    // No pipes: what the child starts could hold them open after it.
    let Ok(mut child) = hidden(command)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let started = std::time::Instant::now();
    while matches!(child.try_wait(), Ok(None)) {
        if started.elapsed() >= limit {
            return kill_tree(&mut child);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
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

/// A child and what it starts, for `end`: a job object of its own on Windows. Unix needs none, `hidden` gave the
/// child a process group.
#[cfg(windows)]
pub type Group = std::os::windows::io::OwnedHandle;
#[cfg(not(windows))]
pub type Group = ();

/// Call right after `spawn`: what the child started before this stays outside.
pub fn group(child: &Child) -> io::Result<Group> {
    #[cfg(windows)]
    return windows::own_job(child);
    #[cfg(not(windows))]
    {
        let _ = child;
        Ok(())
    }
}

/// `kill_tree` at one stroke, for a child that must take everything with it. On Windows `taskkill /T` ends the deepest
/// process first, so a script whose command it ended can run its next line before its own turn comes. On Unix a
/// process the child started in a group of its own, as `agy` does with its commands, is out of the group's reach.
pub fn end(child: &mut Child, group: Option<&Group>) {
    #[cfg(windows)]
    if let Some(group) = group
        && windows::terminate(group)
    {
        let _ = child.wait();
        return;
    }
    #[cfg(unix)]
    {
        let _ = group;
        for pid in freeze_tree(child.id()) {
            // SAFETY: sends a signal; no memory is touched.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
    kill_tree(child);
}

/// Stops `root` and everything it started, so that none of them starts more while the rest are listed, and returns
/// them.
/// shortcut: one that has already lost its parent, as a daemon does, is not found; a cgroup would hold it on Linux.
// TODO: replace with an interrupt and a wait once agy ends its own commands then, and that version is released:
// https://github.com/google-antigravity/antigravity-cli/issues/1458
#[cfg(unix)]
fn freeze_tree(root: u32) -> Vec<libc::pid_t> {
    let mut tree = vec![root as libc::pid_t];
    let mut stopped = 0;
    while stopped < tree.len() {
        for &pid in &tree[stopped..] {
            // SAFETY: sends a signal; no memory is touched.
            unsafe { libc::kill(pid, libc::SIGSTOP) };
        }
        stopped = tree.len();
        let listed = match parents() {
            Ok(listed) => listed,
            Err(e) => {
                eprintln!("mmate: cannot list processes, so agy's commands may live on: {e}");
                break;
            }
        };
        for (pid, parent) in listed {
            if tree.contains(&parent) && !tree.contains(&pid) {
                tree.push(pid);
            }
        }
    }
    tree
}

/// Every process with its parent, from `/proc`: `ps` is not on every Linux, as in a slim container.
#[cfg(target_os = "linux")]
fn parents() -> io::Result<Vec<(libc::pid_t, libc::pid_t)>> {
    let entries = std::fs::read_dir("/proc")?.flatten();
    Ok(entries
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            // "pid (name) state parent …", where the name may hold anything.
            let stat = std::fs::read(entry.path().join("stat")).ok()?;
            let stat = String::from_utf8_lossy(&stat);
            let after = stat.rsplit_once(')')?.1;
            Some((pid, after.split_whitespace().nth(1)?.parse().ok()?))
        })
        .collect())
}

/// Every process with its parent.
#[cfg(all(unix, not(target_os = "linux")))]
fn parents() -> io::Result<Vec<(libc::pid_t, libc::pid_t)>> {
    let listed = Command::new("ps")
        .args(["-A", "-o", "pid=", "-o", "ppid="])
        .output()?;
    let listed = String::from_utf8_lossy(&listed.stdout);
    Ok(listed
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map_while(|f| f.parse().ok());
            Some((fields.next()?, fields.next()?))
        })
        .collect())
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
/// Behind a version manager this is the link that follows upgrades (`stable`), so a new version is seen there.
pub fn exe_path() -> io::Result<std::path::PathBuf> {
    static START: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    START
        .get_or_init(|| std::env::current_exe().ok().map(stable))
        .clone()
        .ok_or_else(|| io::Error::other("cannot find the program's own file"))
}

/// The path to keep for later. mise and Homebrew install each version in a folder of its own, which an upgrade leaves
/// behind and later removes; their `latest` and `opt` links follow the upgrade. The link is used only when it is
/// this very file today, so a version pinned below the latest keeps its own path (a pin on the newest is followed).
pub fn stable(path: std::path::PathBuf) -> std::path::PathBuf {
    let parts: Vec<&std::ffi::OsStr> = path.iter().collect();
    let real = path.canonicalize().ok();
    for i in 0..parts.len().saturating_sub(3) {
        let mut link: std::path::PathBuf = match parts[i].to_str() {
            // mise: installs/<tool>/<version>/…
            Some("installs") => parts[..i + 2]
                .iter()
                .copied()
                .chain(["latest".as_ref()])
                .collect(),
            // Homebrew: Cellar/<formula>/<version>/…
            Some("Cellar") => parts[..i]
                .iter()
                .copied()
                .chain(["opt".as_ref(), parts[i + 1]])
                .collect(),
            _ => continue,
        };
        link.extend(&parts[i + 3..]);
        if real.is_some() && link.canonicalize().ok() == real {
            return link;
        }
    }
    path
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

#[cfg(windows)]
pub(crate) use windows::{job, release};

#[cfg(windows)]
mod windows {
    //! A socket cannot be inherited the way a descriptor is: the successor recreates it from a
    //! `WSAPROTOCOL_INFOW` describing this socket *as seen by that process*, so it can only be
    //! written once the successor exists. It goes through the successor's stdin.

    use super::TcpListener;
    use std::io::{self, Read, Write};
    use std::os::windows::io::{AsRawSocket, FromRawSocket, RawSocket};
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

    pub(super) fn bind(child: &Child) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        // SAFETY: both handles are valid: the job lives for the process, the child is borrowed.
        if unsafe { AssignProcessToJobObject(job()?, child.as_raw_handle() as HANDLE) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// A job for one child, nested in this process's.
    pub(super) fn own_job(child: &Child) -> io::Result<std::os::windows::io::OwnedHandle> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        // SAFETY: a fresh unnamed job, owned from the start; the child is borrowed.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(job as _);
            let ok = AssignProcessToJobObject(
                job.as_raw_handle() as HANDLE,
                child.as_raw_handle() as HANDLE,
            );
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }
    }

    /// Ends everything in the job; `false` when Windows will not.
    pub(super) fn terminate(job: &std::os::windows::io::OwnedHandle) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        // SAFETY: the job stays open while it is borrowed.
        unsafe { TerminateJobObject(job.as_raw_handle() as HANDLE, 1) != 0 }
    }

    /// The one job of this process, made on first use and kept open until it exits: when the last handle
    /// closes, Windows ends everything in it.
    pub(crate) fn job() -> io::Result<HANDLE> {
        use std::sync::OnceLock;
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        };
        static JOB: OnceLock<usize> = OnceLock::new();
        if let Some(job) = JOB.get() {
            return Ok(*job as HANDLE);
        }
        // SAFETY: a fresh unnamed job, configured through a zeroed plain C struct, whose handle is stored
        // for the life of the process and never closed.
        let handle = unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            set_limits(job, &limits)?;
            job as usize
        };
        Ok(*JOB.get_or_init(|| handle) as HANDLE)
    }

    /// Stops the job from ending what is in it when this process does, for a process that ends on purpose.
    pub(crate) fn release() -> io::Result<()> {
        use windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION;
        // SAFETY: a zeroed limits struct means no limit at all, applied to this process's own job.
        unsafe {
            let limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            set_limits(job()?, &limits)
        }
    }

    /// # Safety
    /// `job` is a valid job handle.
    unsafe fn set_limits(
        job: HANDLE,
        limits: &windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    ) -> io::Result<()> {
        use windows_sys::Win32::System::JobObjects::{
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        // SAFETY: the caller's job, and limits is a plain C struct of the size given.
        let ok = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (limits as *const windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(limits) as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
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
    use super::stable;
    use std::path::Path;

    fn link_dir(to: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, link).unwrap();
        // A junction, as mise makes: a symlink needs Developer Mode.
        #[cfg(windows)]
        {
            let mut mklink = std::process::Command::new("cmd");
            mklink.args(["/c", "mklink", "/J"]).arg(link).arg(to);
            assert!(super::hidden(mklink).output().unwrap().status.success());
        }
    }

    #[test]
    fn the_path_kept_is_the_link_that_follows_upgrades() {
        let root = std::env::temp_dir().join(format!("mmate-stable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let file = |parts: &[&str]| {
            let path: std::path::PathBuf = std::iter::once(root.as_os_str())
                .chain(parts.iter().map(|p| p.as_ref()))
                .collect();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path
        };
        let old = file(&["installs", "mmate", "1.0.0", "mmate"]);
        let new = file(&["installs", "mmate", "2.0.0", "mmate"]);
        link_dir(
            new.parent().unwrap(),
            &root.join("installs").join("mmate").join("latest"),
        );
        let brew = file(&["Cellar", "mmate", "2.0.0", "bin", "mmate"]);
        std::fs::create_dir_all(root.join("opt")).unwrap();
        link_dir(
            brew.parent().unwrap().parent().unwrap(),
            &root.join("opt").join("mmate"),
        );

        assert_eq!(
            stable(new),
            root.join("installs")
                .join("mmate")
                .join("latest")
                .join("mmate")
        );
        assert_eq!(
            stable(brew),
            root.join("opt").join("mmate").join("bin").join("mmate")
        );
        // `latest` is another version: the path stays.
        assert_eq!(stable(old.clone()), old);
        let elsewhere = file(&["bin", "mmate"]);
        assert_eq!(stable(elsewhere.clone()), elsewhere);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_child_past_its_limit_is_ended_with_what_it_started() {
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("mmate-run-within-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let beat = dir.join("beat");
        let _ = std::fs::remove_file(&beat);
        // A launcher whose own child adds to `beat` every second, for 20 seconds.
        #[cfg(unix)]
        let command = {
            let mut command = std::process::Command::new("sh");
            let script = "for i in $(seq 20); do sleep 1 && echo >> \"$0\"; done & wait";
            command.args(["-c", script]).arg(&beat);
            command
        };
        #[cfg(windows)]
        let command = {
            let inner = "@for /l %%i in (1,1,20) do @(%SystemRoot%\\System32\\ping.exe -n 2 127.0.0.1 >nul && echo x>>\"%~dp0beat\")\r\n";
            std::fs::write(dir.join("inner.cmd"), inner).unwrap();
            std::fs::write(dir.join("outer.cmd"), "@cmd /c \"%~dp0inner.cmd\"\r\n").unwrap();
            std::process::Command::new(dir.join("outer.cmd"))
        };
        let started = Instant::now();
        super::run_within(command, Duration::from_secs(2));
        assert!(started.elapsed() < Duration::from_secs(12));
        std::thread::sleep(Duration::from_millis(500));
        let beats = || std::fs::metadata(&beat).map_or(0, |m| m.len());
        let then = beats();
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!(beats(), then, "what the child started outlived it");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
