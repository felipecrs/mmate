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
pub fn hand_over(listener: &TcpListener) -> io::Result<Child> {
    let me = std::env::current_exe()?;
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
mod windows {
    //! A socket cannot be inherited the way a descriptor is: the successor recreates it from a
    //! `WSAPROTOCOL_INFOW` describing this socket *as seen by that process*, so it can only be
    //! written once the successor exists. It goes through the successor's stdin.

    use super::TcpListener;
    use std::io::{self, Read, Write};
    use std::os::windows::io::{AsRawSocket, FromRawSocket, RawSocket};
    use std::process::{Child, Command, Stdio};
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
