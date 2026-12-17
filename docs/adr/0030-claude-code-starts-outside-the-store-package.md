# ADR 0030: The shim starts Claude Code outside Claude Desktop's Store package

Status: accepted (2026-12-17). Refs [anthropics/claude-code#96870](https://github.com/anthropics/claude-code/issues/96870).

## Context

Claude Desktop from the Microsoft Store runs in an MSIX package that gives its processes a private copy of AppData: a write under
`%LOCALAPPDATA%` or `%APPDATA%` lands in `Packages\Claude_…\LocalCache`, and only `Claude-Data`, `Claude-3p`, `Claude\logs` and
`Temp` are shared. `bindflt.sys`, the filter behind that, leaks one block of kernel nonpaged pool (tag `NtFC`, freed only by a restart)
every time a process in the package opens a path through a link under AppData: uv's Python, nvm's Node, pnpm's globals and npm's
workspace links. Claude Code's engine, and everything it starts (bash, git, python, hooks, MCP servers), runs in that context. The issue
reports 2.7 GB in 9 hours and 26 GB in a day.

The shim is the process Desktop starts as "Claude Code", so it decides how the real engine starts.

## Evidence

Measured on Windows 11 Pro 10.0.26300, Claude Desktop 19.28495.1.0 (Store), engine 2.1.347, with [`scripts/ntfc-probe.rs`](../../scripts/ntfc-probe.rs),
which reads `NtQuerySystemInformation(SystemPoolTagInformation)` unelevated and starts the children each way. The junction is
`%LOCALAPPDATA%\Microsoft\Windows\Temporary Internet Files` → `INetCache`, which every profile has; its reparse data is 0x104 bytes,
and a block is 288 B. Blocks leaked per open, after 100 or 200 opens, with the same opens of the target as the control.

**Where the processes of a session are.** 3 rounds of 200 opens:

| Process | Junction | Target |
|---|---|---|
| Bash tool (Git Bash under the engine) | 1.00 | 0.00 |
| PowerShell tool (`pwsh` is a Store package of its own) | 0.00 | 0.00 |

Both are children of the engine, which has no package identity (`GetCurrentPackageFullName` → no package). What the Bash tool's
processes have is a job object with no limit flags, which Desktop's package context puts them in.

**Ways to start a child from inside that context**, 100 opens in the child and 100 in a grandchild that it starts with a plain
`CreateProcess` (what bash, python and git are to the engine):

| Method | Child | Grandchild |
|---|---|---|
| `CreateProcess`, from bash | 0.99 | 1.00 |
| `CreateProcess` through the shim's own call | 1.00 | 1.01 |
| `CREATE_BREAKAWAY_FROM_JOB` | refused: `ERROR_ACCESS_DENIED` (the job allows no breakaway) | |
| `PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY` `ENABLE_PROCESS_TREE` (1), `DISABLE_PROCESS_TREE` (2), `OVERRIDE` (4), 1 + 4 | 1.00 | 1.00 |
| `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` = the shell's `explorer.exe` | 0.00 | 0.00 |
| `Win32_Process.Create` (WMI) | 0.00 | 0.00 |
| Explorer opening a `.cmd` | 0.00 | 0.00 |
| The shell's `ShellExecute`, through the `ShellWindows` COM object | 0.00 | 0.00 |
| Task Scheduler (task registered, started, removed; the child is in a job of the scheduler's) | 0.00 | 0.00 |

The desktop app policy attribute is documented as relevant "only to win32 applications that have been converted to UWP packages by
using the Desktop Bridge": the shim has no identity, and the child stays in the job. The ways that work are the ones whose child has
a parent outside the package. The Win32 documentation of `PARENT_PROCESS` says the child takes "handles, the device map, … the process
token, and job object" from the process named, not from its creator.

Of those, only `PARENT_PROCESS` takes the engine's standard handles, which Desktop's stream-json protocol is: WMI, Explorer, the
shell COM object and Task Scheduler start a process with none of the creator's handles.

**Through the real shim**, a copy of the debug build in a fake `…\Claude-Data\<package>\claude-code\1\abc\claude.exe` with a
stand-in engine as `claude.exe.real`, on a private port and state, run from the Bash tool (inside the package's context):

| `harnesses.claude.breakaway` | Engine, 100 opens | The engine's child, 100 opens |
|---|---|---|
| `on` | 0.00–0.01 | 0.00 |
| `off` | 1.00 | 1.00 |

With `on`: the stand-in's stdin reached it and its stdout and stderr came back, the exit code 42 became the shim's, the environment
and working folder arrived, the engine's parent was the shell's `explorer.exe`, `\\.\pipe\LOCAL\cc-msg-…` (Desktop's messaging pipe,
in `CLAUDE_CODE_MESSAGING_SOCKET`) was reachable from it, and `taskkill /T /F` on the shim ended the engine within 2 seconds, because
it is in the shim's kill-on-close job and not in the shim's process tree. The real engine (`claude.exe --version`, hard-linked as the `.real` of that shim) starts this way and prints its version.

To run it from a Code session of the Store build, which is the only place it is meaningful: `rustc -O scripts/ntfc-probe.rs -o ntfc.exe`,
then `ntfc open junction "%LOCALAPPDATA%\Microsoft\Windows\Temporary Internet Files" 200` from the Bash tool. Each leaked open costs 288 B until
the next restart; the whole study cost about 0.6 MB.

## Decision

On Windows, when the shim runs from `…\Claude-Data\…` (the Store package's data folder) and the mode is not `off`, it starts the engine
with `CreateProcessW`, as a child of the shell:

- The parent is the process of the shell window (`GetShellWindow`), taken only when it runs as the same user, in the same session and at the
  same elevation as the shim. The child takes the parent's token, so a shell of another user or elevation is never used.
- The shim's three standard handles are copied into the shell for the creation, listed as the only ones to inherit, and closed there
  at once.
- The engine starts suspended, goes into the shim's kill-on-close job, and then runs. If that cannot be done it is ended and not left
  running.
- Anything that fails (no shell, another user, no handle) starts the engine as before and says why on stderr: a session that leaks is better
  than none.
- The setting is `harnesses.claude.breakaway`, `on` (default) or `off`. It is not a mode in the sense of
  [ADR 0017](0017-modes-are-for-every-harness.md): `native` has no meaning for it, and the config refuses it. `mmate mode off` leaves
  Claude Code alone, which includes this.
- It applies to the shim only. `mmate claude` runs in your terminal, where the console is the point.

`on` is the default because the leak is silent and grows with ordinary work (any Python, Node or pnpm tool installed under AppData), the
shim is where the engine starts, every failure ends in the old behaviour, and the engine is tied to the shim's life. `off` is there for
a Desktop or an EDR that does not like it.

## Consequences

- Engine and children keep 0 blocks per open. Desktop's own processes (its git polling, the MCP servers it runs for chat, the terminal
  tab) still run in the package and leak where they did.
- The engine sees the real `%LOCALAPPDATA%` and `%APPDATA%`, as it does in a terminal. What it and its tools wrote there before sits in
  `Packages\Claude_…\LocalCache` and is not seen any more; they write it again into the real folders. On this machine that private copy
  held pnpm's store (3,531 files), zig's cache (2,986), Playwright's browsers (333) and uv's and NuGet's folders. Nothing is deleted. A tool
  installed with `npm -g` from a session is in that copy too; install it again, or copy it, to see it from the engine.
  `Temp`, `Claude-Data` and `.claude` are the same folders in both views.
- `Packages\…` paths in a shell are no longer a place to look for what the agent installed, which also ends the surprise of the issue's
  "split AppData".
- In Task Manager the engine is under `explorer.exe`, not under the shim. Anything that finds a session's processes by parent id (Desktop's
  own `taskkill /T`) reaches the shim only; the job ends the rest when the shim does, which `taskkill /T /F` on the shim showed.
- Starting a process under another parent is a technique malware uses, so a security product may report it. `breakaway: off` is the answer
  to that.
- Not tested: a real Desktop session. A stand-in engine and the real `claude.exe --version` were. See the report of the change for the
  commands that test it.
- An upstream fix (a Windows update for `bindflt.sys`, or Desktop's manifest turning file-system write virtualization off) makes this
  unnecessary. TODO: remove this once the issue is closed and the fix has reached the Windows build in use.
