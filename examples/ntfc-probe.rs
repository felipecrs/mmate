//! The measuring tool behind ADR 0030: how much kernel memory of the `NtFC` pool tag (the blocks
//! `bindflt.sys` leaks, anthropics/claude-code#96870) a process leaves by opening a path through a
//! link under AppData, and how a child started each way fares. Windows only, unelevated.
//!
//! ```text
//! cargo build --example ntfc-probe
//! ntfc-probe count                        the tag's allocations, frees and bytes in use
//! ntfc-probe id                           this process's package identity and job limits
//! ntfc-probe package [PID]                the package of a process (this one): what a Store app has
//! ntfc-probe parent                       the package of this process's parent, which decides the shim
//! ntfc-probe open TAG PATH N              N opens of PATH (a junction under %LOCALAPPDATA%), and the blocks left
//! ntfc-probe launch METHOD TAG PATH N     the same in a child started by METHOD, then in its grandchild
//!                                         METHOD: plain, jobbreak, policy:<1|2|4|5>, outside
//! ```
//!
//! `outside` is mmate's own start of Claude Code outside the package. Each leaked open costs a block
//! (288 B for the `Temporary Internet Files` junction) until the next restart: keep N small.

#[cfg(not(windows))]
fn main() {
    eprintln!("ntfc-probe reads a Windows kernel pool tag and runs on Windows only");
}

#[cfg(windows)]
fn main() {
    probe::main();
}

#[cfg(windows)]
mod probe {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, QueryInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetCurrentProcessId, GetExitCodeProcess,
        INFINITE, InitializeProcThreadAttributeList, PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY,
        PROCESS_INFORMATION, STARTUPINFOEXW, UpdateProcThreadAttribute, WaitForSingleObject,
    };

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(
            class: u32,
            buffer: *mut c_void,
            len: u32,
            ret: *mut u32,
        ) -> i32;
    }

    /// The allocations, frees and bytes in use of the nonpaged `NtFC` pool tag.
    fn pool() -> Result<(u32, u32, usize), String> {
        // SystemPoolTagInformation: a count, then one 40-byte record per tag.
        const SYSTEM_POOL_TAG_INFORMATION: u32 = 22;
        let mut size = 1 << 20;
        loop {
            let mut buffer = vec![0u8; size];
            let mut needed = 0;
            // SAFETY: the buffer is writable for the length given.
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_POOL_TAG_INFORMATION,
                    buffer.as_mut_ptr().cast(),
                    size as u32,
                    &mut needed,
                )
            };
            // STATUS_INFO_LENGTH_MISMATCH: the list grew since the length was asked.
            if status as u32 == 0xC000_0004 {
                size = needed as usize + (64 << 10);
                continue;
            }
            if status != 0 {
                return Err(format!("NtQuerySystemInformation: {status:#x}"));
            }
            let word = |at: usize| u32::from_le_bytes(buffer[at..at + 4].try_into().unwrap());
            for record in 0..word(0) as usize {
                let at = 8 + record * 40;
                if &buffer[at..at + 4] == b"NtFC" {
                    let used = u64::from_le_bytes(buffer[at + 32..at + 40].try_into().unwrap());
                    return Ok((word(at + 24), word(at + 28), used as usize));
                }
            }
            return Err("no NtFC tag".into());
        }
    }

    fn package() -> String {
        let mut len = 0;
        // SAFETY: with no buffer, the call only says how long a name is.
        let none = unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) } == 15700;
        if none {
            "none".into()
        } else {
            "a package".into()
        }
    }

    fn job() -> String {
        let mut inside = 0;
        // SAFETY: a null job asks about the job of the process, which is the one given.
        unsafe { IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut inside) };
        if inside == 0 {
            return "no job".into();
        }
        // SAFETY: a zeroed plain C struct for the call to fill in.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: as above, and the struct is as long as the length given.
        let known = unsafe {
            QueryInformationJobObject(
                std::ptr::null_mut(),
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                std::mem::size_of_val(&limits) as u32,
                std::ptr::null_mut(),
            )
        };
        if known == 0 {
            return "a job".into();
        }
        let flags = limits.BasicLimitInformation.LimitFlags;
        let has = |flag| if flags & flag != 0 { "yes" } else { "no" };
        format!(
            "a job: kill on close {}, breakaway ok {}, silent breakaway ok {}",
            has(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE),
            has(JOB_OBJECT_LIMIT_BREAKAWAY_OK),
            has(JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK),
        )
    }

    /// Opens `path` `n` times and says what that left in the pool.
    fn open(tag: &str, role: &str, path: &str, n: u32) -> Result<(), String> {
        let wide: Vec<u16> = std::ffi::OsStr::new(path)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let before = pool()?;
        let mut opened = 0;
        for _ in 0..n {
            // SAFETY: the path is NUL-terminated; a handle that opened is closed.
            unsafe {
                let handle = CreateFileW(
                    wide.as_ptr(),
                    FILE_READ_ATTRIBUTES,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                    std::ptr::null_mut(),
                );
                if handle != INVALID_HANDLE_VALUE {
                    opened += 1;
                    CloseHandle(handle);
                }
            }
        }
        let after = pool()?;
        let blocks =
            i64::from(after.0) - i64::from(before.0) - (i64::from(after.1) - i64::from(before.1));
        let per_open = if n == 0 {
            0.0
        } else {
            blocks as f64 / f64::from(n)
        };
        println!(
            "{tag} {role} pid={} package={} {} opens={n} opened={opened} blocks={blocks} bytes={} per_open={per_open:.2}",
            // SAFETY: only reads.
            unsafe { GetCurrentProcessId() },
            package(),
            job(),
            after.2 as i64 - before.2 as i64,
        );
        Ok(())
    }

    /// Runs `command` with `CreateProcessW` and the desktop app policy `policy`, and waits.
    fn with_policy(command: &str, policy: u32) -> Result<u32, String> {
        let mut line: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
        let (mut size, mut info) = (
            0,
            PROCESS_INFORMATION {
                hProcess: std::ptr::null_mut(),
                hThread: std::ptr::null_mut(),
                dwProcessId: 0,
                dwThreadId: 0,
            },
        );
        // SAFETY: a zeroed STARTUPINFOEXW is the documented starting point; the attribute list and the
        // policy outlive the CreateProcessW call, and the list is deleted after it.
        unsafe {
            let mut startup: STARTUPINFOEXW = std::mem::zeroed();
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
            let mut list = vec![0u64; size.div_ceil(8)];
            startup.lpAttributeList = list.as_mut_ptr().cast();
            if InitializeProcThreadAttributeList(startup.lpAttributeList, 1, 0, &mut size) == 0 {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let set = UpdateProcThreadAttribute(
                startup.lpAttributeList,
                0,
                PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY as usize,
                (&raw const policy).cast(),
                size_of::<u32>(),
                std::ptr::null_mut(),
                std::ptr::null(),
            ) != 0;
            let created = set
                && CreateProcessW(
                    std::ptr::null(),
                    line.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT,
                    std::ptr::null(),
                    std::ptr::null(),
                    &startup.StartupInfo,
                    &mut info,
                ) != 0;
            let error = std::io::Error::last_os_error().to_string();
            DeleteProcThreadAttributeList(startup.lpAttributeList);
            if !created {
                return Err(error);
            }
            let mut code = 0;
            WaitForSingleObject(info.hProcess, INFINITE);
            GetExitCodeProcess(info.hProcess, &mut code);
            CloseHandle(info.hProcess);
            CloseHandle(info.hThread);
            Ok(code)
        }
    }

    /// Starts `me run TAG PATH N` the way `method` says and waits for it.
    fn launch(method: &str, args: &[String]) -> Result<(), String> {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut command = Command::new(&me);
        command.arg("run").args(args);
        let code = match method {
            "plain" => command
                .status()
                .map(|s| s.code().unwrap_or(1) as u32)
                .map_err(|e| e.to_string())?,
            "jobbreak" => command
                .creation_flags(CREATE_BREAKAWAY_FROM_JOB)
                .status()
                .map(|s| s.code().unwrap_or(1) as u32)
                .map_err(|e| format!("CREATE_BREAKAWAY_FROM_JOB: {e}"))?,
            "outside" => mmate::outside::outside(&command)
                .and_then(|child| child.wait())
                .map_err(|e| e.to_string())?,
            policy => {
                let value = policy.strip_prefix("policy:").and_then(|v| v.parse().ok());
                let value = value.ok_or("METHOD: plain, jobbreak, policy:N or outside")?;
                let line = format!("\"{}\" run {}", me.display(), args.join(" "));
                with_policy(&line, value)?
            }
        };
        println!("{} launch method={method} exit={code}", args[0]);
        Ok(())
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let n = |at: usize| args.get(at).and_then(|v| v.parse::<u32>().ok());
        let result = match args.first().map(String::as_str) {
            Some("count") => pool().map(|(a, f, used)| {
                println!(
                    "NtFC allocs={a} frees={f} outstanding={} bytes={used}",
                    i64::from(a) - i64::from(f)
                );
            }),
            Some("id") => {
                println!(
                    "pid={} package={} {}",
                    unsafe { GetCurrentProcessId() },
                    package(),
                    job()
                );
                Ok(())
            }
            // What the shim asks to decide whether to start Claude Code outside the package: the package of
            // a process (this one by default), and of this process's parent.
            Some("package") => {
                let pid = n(1).unwrap_or_else(|| unsafe { GetCurrentProcessId() });
                let family = mmate::outside::package_of(pid);
                println!("pid={pid} package={}", family.as_deref().unwrap_or("none"));
                Ok(())
            }
            Some("parent") => {
                let family = mmate::outside::parent_package();
                println!("parent package={}", family.as_deref().unwrap_or("none"));
                Ok(())
            }
            Some("open") if args.len() == 4 && n(3).is_some() => {
                let role = std::env::var("NTFC_ROLE").unwrap_or_else(|_| "self".into());
                open(&args[1], &role, &args[2], n(3).unwrap())
            }
            Some("run") if args.len() == 4 && n(3).is_some() => {
                // The child opens, then starts a grandchild that does the same: what bash, python and git
                // are to Claude Code.
                let me = std::env::current_exe().unwrap();
                open(&args[1], "child", &args[2], n(3).unwrap()).and_then(|()| {
                    let status = Command::new(me)
                        .arg("open")
                        .args(&args[1..])
                        .env("NTFC_ROLE", "grandchild")
                        .status();
                    status.map(|_| ()).map_err(|e| e.to_string())
                })
            }
            Some("launch") if args.len() == 5 && n(4).is_some() => launch(&args[1], &args[2..]),
            _ => Err(
                "usage: count | id | package [PID] | parent | open TAG PATH N | launch METHOD TAG PATH N"
                    .into(),
            ),
        };
        if let Err(error) = result {
            eprintln!("ntfc-probe: {error}");
            std::process::exit(1);
        }
    }
}
