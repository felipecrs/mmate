// The measuring tool behind ADR 0030: reads the NtFC pool tag (the kernel memory that bindflt.sys leaks, anthropics/claude-code#96870),
// opens a path N times, and starts children the ways the ADR compares. Unelevated, no dependencies, Windows only:
//
//   rustc -O scripts/ntfc-probe.rs -o ntfc.exe
//   ntfc count                              the tag's allocations, frees and bytes in use
//   ntfc id                                 package identity and job of this process
//   ntfc open TAG PATH N                    N opens of PATH, and the blocks they left (PATH: a junction under %LOCALAPPDATA%)
//   ntfc run TAG PATH N                     the same as a child, then as a grandchild started with a plain CreateProcess
//   ntfc launch METHOD TAG PATH N           `run`, started by METHOD: plain, jobbreak, policy:<n>, parent:<pid of explorer.exe>
//   ntfc spawnio CMDLINE                    CMDLINE as a child of the shell with this process's standard handles, in a kill-on-close job
//   ntfc echo PATH N / hold FILE / pipe NAME   stand-ins for an engine: echoes stdin, waits, tests that a named pipe is reachable
//
// NTFC_OUT=file also appends each result line to the file. Each leaked open costs one block until the next restart: keep N small.
#![allow(non_snake_case, non_camel_case_types, clippy::all)]
use std::ffi::c_void;
use std::io::Write;
use std::ptr::{null, null_mut};

type HANDLE = *mut c_void;
type BOOL = i32;

#[repr(C)]
struct STARTUPINFOW {
    cb: u32,
    lpReserved: *mut u16,
    lpDesktop: *mut u16,
    lpTitle: *mut u16,
    dwX: u32,
    dwY: u32,
    dwXSize: u32,
    dwYSize: u32,
    dwXCountChars: u32,
    dwYCountChars: u32,
    dwFillAttribute: u32,
    dwFlags: u32,
    wShowWindow: u16,
    cbReserved2: u16,
    lpReserved2: *mut u8,
    hStdInput: HANDLE,
    hStdOutput: HANDLE,
    hStdError: HANDLE,
}
#[repr(C)]
struct STARTUPINFOEXW {
    StartupInfo: STARTUPINFOW,
    lpAttributeList: *mut c_void,
}
#[repr(C)]
struct PROCESS_INFORMATION {
    hProcess: HANDLE,
    hThread: HANDLE,
    dwProcessId: u32,
    dwThreadId: u32,
}
#[repr(C)]
struct JOBOBJECT_BASIC_LIMIT_INFORMATION {
    PerProcessUserTimeLimit: i64,
    PerJobUserTimeLimit: i64,
    LimitFlags: u32,
    MinimumWorkingSetSize: usize,
    MaximumWorkingSetSize: usize,
    ActiveProcessLimit: u32,
    Affinity: usize,
    PriorityClass: u32,
    SchedulingClass: u32,
}
#[repr(C)]
struct IO_COUNTERS {
    a: [u64; 6],
}
#[repr(C)]
struct JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
    Basic: JOBOBJECT_BASIC_LIMIT_INFORMATION,
    Io: IO_COUNTERS,
    ProcessMemoryLimit: usize,
    JobMemoryLimit: usize,
    PeakProcessMemoryUsed: usize,
    PeakJobMemoryUsed: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const c_void, disp: u32, flags: u32, tpl: HANDLE) -> HANDLE;
    fn CloseHandle(h: HANDLE) -> BOOL;
    fn GetCurrentProcessId() -> u32;
    fn GetCurrentPackageFullName(len: *mut u32, name: *mut u16) -> i32;
    fn CreateProcessW(app: *const u16, cmd: *mut u16, pa: *const c_void, ta: *const c_void, inherit: BOOL, flags: u32, env: *const c_void, cwd: *const u16, si: *const STARTUPINFOEXW, pi: *mut PROCESS_INFORMATION) -> BOOL;
    fn InitializeProcThreadAttributeList(list: *mut c_void, count: u32, flags: u32, size: *mut usize) -> BOOL;
    fn UpdateProcThreadAttribute(list: *mut c_void, flags: u32, attr: usize, value: *const c_void, size: usize, prev: *mut c_void, ret: *mut usize) -> BOOL;
    fn DeleteProcThreadAttributeList(list: *mut c_void);
    fn WaitForSingleObject(h: HANDLE, ms: u32) -> u32;
    fn GetExitCodeProcess(h: HANDLE, code: *mut u32) -> BOOL;
    fn IsProcessInJob(p: HANDLE, job: HANDLE, result: *mut BOOL) -> BOOL;
    fn QueryInformationJobObject(job: HANDLE, class: i32, info: *mut c_void, len: u32, ret: *mut u32) -> BOOL;
    fn OpenProcess(access: u32, inherit: BOOL, pid: u32) -> HANDLE;
    fn GetLastError() -> u32;
}
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, buf: *mut c_void, len: u32, ret: *mut u32) -> i32;
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// (allocs, frees, used bytes) of nonpaged NtFC.
fn ntfc() -> Option<(u32, u32, usize)> {
    let mut size = 1usize << 20;
    loop {
        let mut buf = vec![0u8; size];
        let mut ret = 0u32;
        let st = unsafe { NtQuerySystemInformation(22, buf.as_mut_ptr().cast(), size as u32, &mut ret) };
        if st as u32 == 0xC000_0004 {
            size = ret as usize + (64 << 10);
            continue;
        }
        if st != 0 {
            eprintln!("NtQuerySystemInformation status {st:#x}");
            return None;
        }
        let count = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
        for i in 0..count {
            let o = 8 + i * 40;
            if &buf[o..o + 4] == b"NtFC" {
                let a = u32::from_le_bytes(buf[o + 24..o + 28].try_into().unwrap());
                let f = u32::from_le_bytes(buf[o + 28..o + 32].try_into().unwrap());
                let u = usize::from_le_bytes(buf[o + 32..o + 40].try_into().unwrap());
                return Some((a, f, u));
            }
        }
        return None;
    }
}

fn package() -> String {
    let mut len = 0u32;
    let r = unsafe { GetCurrentPackageFullName(&mut len, null_mut()) };
    if r == 15700 {
        return "none".into();
    }
    let mut buf = vec![0u16; len as usize];
    let r = unsafe { GetCurrentPackageFullName(&mut len, buf.as_mut_ptr()) };
    if r != 0 {
        return format!("err{r}");
    }
    String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)])
}

fn job() -> String {
    let mut inj: BOOL = 0;
    unsafe { IsProcessInJob(unsafe_cur(), null_mut(), &mut inj) };
    if inj == 0 {
        return "nojob".into();
    }
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { QueryInformationJobObject(null_mut(), 9, (&mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), std::mem::size_of_val(&info) as u32, null_mut()) };
    if ok == 0 {
        return format!("job(query err {})", unsafe { GetLastError() });
    }
    let f = info.Basic.LimitFlags;
    let mut s = format!("job(flags={f:#x}");
    if f & 0x2000 != 0 { s += " KILL_ON_CLOSE"; } else { s += " nokill"; }
    if f & 0x800 != 0 { s += " BREAKAWAY_OK"; }
    if f & 0x1000 != 0 { s += " SILENT_BREAKAWAY_OK"; }
    s + ")"
}

fn unsafe_cur() -> HANDLE {
    (-1isize) as HANDLE
}

fn open_n(path: &str, n: u32) -> (u32, u32) {
    let p = w(path);
    let (mut ok, mut fail) = (0, 0);
    for _ in 0..n {
        let h = unsafe { CreateFileW(p.as_ptr(), 0x80, 7, null(), 3, 0x0200_0000, null_mut()) };
        if h as isize == -1 {
            fail += 1;
        } else {
            ok += 1;
            unsafe { CloseHandle(h) };
        }
    }
    (ok, fail)
}

fn report(line: String) {
    println!("{line}");
    if let Ok(out) = std::env::var("NTFC_OUT") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(out) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// The opens, measured: counters before and after, in this process.
fn do_open(tag: &str, role: &str, path: &str, n: u32) {
    let before = ntfc().unwrap();
    let (ok, fail) = open_n(path, n);
    let after = ntfc().unwrap();
    let blocks = (after.0 as i64 - before.0 as i64) - (after.1 as i64 - before.1 as i64);
    let bytes = after.2 as i64 - before.2 as i64;
    report(format!(
        "{tag} {role} pid={} pkg={} {} opens={n} ok={ok} fail={fail} blocks={blocks} bytes={bytes} per_open={:.2}",
        unsafe { GetCurrentProcessId() }, package(), job(), blocks as f64 / n as f64
    ));
}

/// Starts `cmd` the way `method` says and waits. Returns the exit code.
fn start(method: &str, cmd: &str) -> u32 {
    let mut flags = 0x0800_0000u32; // CREATE_NO_WINDOW
    let mut attrs: Vec<(usize, Vec<u8>)> = vec![];
    let mut parent_handle: HANDLE = null_mut();
    match method {
        "plain" => {}
        "jobbreak" => flags |= 0x0100_0000,
        m if m.starts_with("policy:") => {
            let v: u32 = m[7..].parse().unwrap();
            attrs.push((0x0002_0012, v.to_le_bytes().to_vec()));
        }
        m if m.starts_with("parent:") => {
            let pid: u32 = m[7..].parse().unwrap();
            parent_handle = unsafe { OpenProcess(0x80, 0, pid) }; // PROCESS_CREATE_PROCESS
            if parent_handle.is_null() {
                eprintln!("OpenProcess({pid}) failed {}", unsafe { GetLastError() });
                return 9001;
            }
            attrs.push((0x0002_0000, (parent_handle as usize).to_le_bytes().to_vec()));
        }
        _ => panic!("unknown method {method}"),
    }
    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    let mut list = vec![0u8; 0];
    if !attrs.is_empty() {
        let mut size = 0usize;
        unsafe { InitializeProcThreadAttributeList(null_mut(), attrs.len() as u32, 0, &mut size) };
        list = vec![0u8; size];
        if unsafe { InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), attrs.len() as u32, 0, &mut size) } == 0 {
            eprintln!("Initialize failed {}", unsafe { GetLastError() });
            return 9002;
        }
        for (a, v) in &attrs {
            if unsafe { UpdateProcThreadAttribute(list.as_mut_ptr().cast(), 0, *a, v.as_ptr().cast(), v.len(), null_mut(), null_mut()) } == 0 {
                eprintln!("Update failed {}", unsafe { GetLastError() });
                return 9003;
            }
        }
        si.lpAttributeList = list.as_mut_ptr().cast();
        flags |= 0x0008_0000; // EXTENDED_STARTUPINFO_PRESENT
    }
    let mut cmdw = w(cmd);
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { CreateProcessW(null(), cmdw.as_mut_ptr(), null(), null(), 0, flags, null(), null(), &si, &mut pi) };
    if ok == 0 {
        let e = unsafe { GetLastError() };
        eprintln!("CreateProcessW failed {e}");
        report(format!("start method={method} FAILED CreateProcessW error={e}"));
        return 9000 + e;
    }
    unsafe { WaitForSingleObject(pi.hProcess, 120_000) };
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(pi.hProcess, &mut code) };
    unsafe { CloseHandle(pi.hProcess); CloseHandle(pi.hThread) };
    if !attrs.is_empty() {
        unsafe { DeleteProcThreadAttributeList(list.as_mut_ptr().cast()) };
    }
    if !parent_handle.is_null() {
        unsafe { CloseHandle(parent_handle) };
    }
    code
}

#[repr(C)]
struct PROCESSENTRY32W {
    dwSize: u32, cntUsage: u32, th32ProcessID: u32, th32DefaultHeapID: usize, th32ModuleID: u32,
    cntThreads: u32, th32ParentProcessID: u32, pcPriClassBase: i32, dwFlags: u32, szExeFile: [u16; 260],
}
#[link(name = "kernel32")]
unsafe extern "system" {
    fn DuplicateHandle(sp: HANDLE, sh: HANDLE, tp: HANDLE, th: *mut HANDLE, access: u32, inherit: BOOL, opts: u32) -> BOOL;
    fn GetCurrentProcess() -> HANDLE;
    fn GetStdHandle(id: u32) -> HANDLE;
    fn CreateJobObjectW(sa: *const c_void, name: *const u16) -> HANDLE;
    fn SetInformationJobObject(job: HANDLE, class: i32, info: *const c_void, len: u32) -> BOOL;
    fn AssignProcessToJobObject(job: HANDLE, p: HANDLE) -> BOOL;
    fn ResumeThread(h: HANDLE) -> u32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
    fn Process32FirstW(s: HANDLE, e: *mut PROCESSENTRY32W) -> BOOL;
    fn Process32NextW(s: HANDLE, e: *mut PROCESSENTRY32W) -> BOOL;
    fn ProcessIdToSessionId(pid: u32, sid: *mut u32) -> BOOL;
    fn WaitNamedPipeW(name: *const u16, ms: u32) -> BOOL;
}

fn explorer_pid() -> Option<u32> {
    let mut mine = 0u32;
    unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut mine) };
    let snap = unsafe { CreateToolhelp32Snapshot(2, 0) };
    let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = unsafe { Process32FirstW(snap, &mut e) };
    let mut found = None;
    while ok != 0 {
        let n = String::from_utf16_lossy(&e.szExeFile[..e.szExeFile.iter().position(|c| *c == 0).unwrap_or(260)]);
        if n.eq_ignore_ascii_case("explorer.exe") {
            let mut s = 0u32;
            unsafe { ProcessIdToSessionId(e.th32ProcessID, &mut s) };
            if s == mine { found = Some(e.th32ProcessID); break; }
        }
        ok = unsafe { Process32NextW(snap, &mut e) };
    }
    unsafe { CloseHandle(snap) };
    found
}

/// Prototype of the breakaway: the child is created as a child of explorer.exe, with this process's
/// standard handles copied into explorer for the creation and closed there right after, inside a
/// kill-on-close job of this process. Waits and returns the exit code.
fn spawnio(cmdline: &str) -> u32 {
    let pid = explorer_pid().expect("no explorer.exe in this session");
    let parent = unsafe { OpenProcess(0x80 | 0x40, 0, pid) }; // PROCESS_CREATE_PROCESS | PROCESS_DUP_HANDLE
    assert!(!parent.is_null(), "OpenProcess(explorer) failed {}", unsafe { GetLastError() });
    let me = unsafe { GetCurrentProcess() };
    let mut dups: [HANDLE; 3] = [null_mut(); 3];
    for (i, id) in [-10i32, -11, -12].iter().enumerate() {
        let h = unsafe { GetStdHandle(*id as u32) };
        if !h.is_null() && h as isize != -1 {
            let ok = unsafe { DuplicateHandle(me, h, parent, &mut dups[i], 0, 1, 2) };
            assert!(ok != 0, "DuplicateHandle failed {}", unsafe { GetLastError() });
        }
    }
    let list: Vec<HANDLE> = dups.iter().copied().filter(|h| !h.is_null()).collect();
    let parent_v = (parent as usize).to_le_bytes();
    let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    si.StartupInfo.dwFlags = 0x100; // STARTF_USESTDHANDLES
    si.StartupInfo.hStdInput = dups[0];
    si.StartupInfo.hStdOutput = dups[1];
    si.StartupInfo.hStdError = dups[2];
    let mut size = 0usize;
    unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size) };
    let mut attrs = vec![0u8; size];
    unsafe {
        assert!(InitializeProcThreadAttributeList(attrs.as_mut_ptr().cast(), 2, 0, &mut size) != 0);
        assert!(UpdateProcThreadAttribute(attrs.as_mut_ptr().cast(), 0, 0x0002_0000, parent_v.as_ptr().cast(), 8, null_mut(), null_mut()) != 0);
        assert!(UpdateProcThreadAttribute(attrs.as_mut_ptr().cast(), 0, 0x0002_0002, list.as_ptr().cast(), list.len() * 8, null_mut(), null_mut()) != 0, "handle list {}", GetLastError());
    }
    si.lpAttributeList = attrs.as_mut_ptr().cast();
    let mut cmdw = w(cmdline);
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED
    let ok = unsafe { CreateProcessW(null(), cmdw.as_mut_ptr(), null(), null(), 1, 0x0800_0000 | 0x0008_0000 | 0x4, null(), null(), &si, &mut pi) };
    let err = unsafe { GetLastError() };
    // close the copies inside explorer at once, whatever happened
    for d in dups.iter().filter(|d| !d.is_null()) {
        unsafe { DuplicateHandle(parent, *d, null_mut(), null_mut(), 0, 0, 1) };
    }
    unsafe { CloseHandle(parent) };
    if ok == 0 { report(format!("spawnio CreateProcessW failed {err}")); return 9000 + err; }
    // a job that kills the child (and everything it started) when this process ends, however it ends
    let jobh = unsafe { CreateJobObjectW(null(), null()) };
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.Basic.LimitFlags = 0x2000;
    unsafe {
        assert!(SetInformationJobObject(jobh, 9, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), std::mem::size_of_val(&limits) as u32) != 0);
        if AssignProcessToJobObject(jobh, pi.hProcess) == 0 {
            report(format!("spawnio AssignProcessToJobObject failed {}", GetLastError()));
        }
        ResumeThread(pi.hThread);
    }
    unsafe { WaitForSingleObject(pi.hProcess, 0xFFFF_FFFF) };
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(pi.hProcess, &mut code) };
    code
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let exe = std::env::current_exe().unwrap().display().to_string();
    match a.get(1).map(String::as_str) {
        Some("count") => {
            let c = ntfc().unwrap();
            report(format!("NtFC allocs={} frees={} outstanding={} used_bytes={}", c.0, c.1, c.0 as i64 - c.1 as i64, c.2));
        }
        Some("id") => report(format!("pid={} pkg={} {}", unsafe { GetCurrentProcessId() }, package(), job())),
        // open <tag> <path> <n>: one process, opens measured.
        Some("open") => { let role = std::env::var("NTFC_ROLE").unwrap_or("self".into()); do_open(&a[2], &role, &a[3], a[4].parse().unwrap()) }
        // run <tag> <path> <n>: opens here as the child, then a grandchild (plain CreateProcess) does the same.
        Some("run") => {
            do_open(&a[2], "child", &a[3], a[4].parse().unwrap());
            let cmd = format!("\"{exe}\" open {} \"{}\" {}", a[2], a[3], a[4]);
            // the grandchild's tag keeps the child's name; its role says grandchild via a rewrite below
            std::env::set_var("NTFC_ROLE", "grandchild");
            let code = start("plain", &cmd);
            let _ = code;
        }
        // launch <method> <tag> <path> <n>: starts `run` with the method.
        Some("launch") => {
            let cmd = format!("\"{exe}\" run {} \"{}\" {}", a[3], a[4], a[5]);
            let code = start(&a[2], &cmd);
            report(format!("{} launch method={} exit={code}", a[3], a[2]));
        }

        // spawnio <cmdline>: the breakaway prototype.
        Some("spawnio") => { let code = spawnio(&a[2]); std::process::exit(code as i32) }
        // echo <path> <n>: stand-in engine: copies stdin to stdout and stderr, then does opens and a grandchild's.
        Some("echo") => {
            use std::io::BufRead;
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let line = line.unwrap();
                println!("out:{line}");
                eprintln!("err:{line}");
            }
            std::io::stdout().flush().unwrap();
            let me_line = format!("echo pid={} pkg={} {}", unsafe { GetCurrentProcessId() }, package(), job());
            report(me_line);
            if a.len() > 3 {
                do_open("echo", "engine", &a[2], a[3].parse().unwrap());
                let cmd = format!("\"{exe}\" open echo \"{}\" {}", a[2], a[3]);
                std::env::set_var("NTFC_ROLE", "engine-child");
                start("plain", &cmd);
            }
            std::process::exit(42)
        }
        // hold <file>: writes its pid to the file and waits.
        Some("hold") => {
            std::fs::write(&a[2], unsafe { GetCurrentProcessId() }.to_string()).unwrap();
            std::thread::sleep(std::time::Duration::from_secs(600));
        }
        // pipe <name>: does the named pipe exist from here (without connecting)?
        Some("pipe") => {
            let n = w(&a[2]);
            let ok = unsafe { WaitNamedPipeW(n.as_ptr(), 1) };
            report(format!("pipe {} -> {} lasterror={} pid={} {}", a[2], if ok != 0 { "AVAILABLE" } else { "not available" }, unsafe { GetLastError() }, unsafe { GetCurrentProcessId() }, job()));
        }
        _ => eprintln!("usage: count | id | open tag path n | run tag path n | launch method tag path n"),
    }
}
