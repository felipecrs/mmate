# ADR 0030: The shim starts Claude Code outside Claude Desktop's Store package

Status: accepted (2026-12-17). Refs [anthropics/claude-code#96870](https://github.com/anthropics/claude-code/issues/96870).

## Context

Claude Desktop from the Microsoft Store runs in an MSIX package that gives its processes a private copy of AppData: a write under
`%LOCALAPPDATA%` or `%APPDATA%` lands in `Packages\Claude_…\LocalCache`, and only the package's `ExcludedDirectories` (`Claude-Data`,
`Claude-3p`, `Claude\logs`, an Office folder) and `Temp` are shared. `bindflt.sys`, the filter behind that, leaks one block of kernel
nonpaged pool (tag `NtFC`, freed only by a restart) every time a process in the package opens a path through a link under AppData:
uv's Python, nvm's Node, pnpm's globals and npm's workspace links. Claude Code, and everything it starts (bash, git, python, hooks, MCP
servers), runs in that context. The issue reports 2.7 GB in 9 hours and 26 GB in a day.

The shim is the process Desktop starts as "Claude Code", so it decides how the real Claude Code starts.

## Evidence

Measured on Windows 11 Pro 10.0.26300, Claude Desktop 19.28495.1.0 (Store), Claude Code 2.1.347, with a tool that reads
`NtQuerySystemInformation(SystemPoolTagInformation)` unelevated and starts children each way. The tool is
[`examples/ntfc-probe.rs`](../../examples/ntfc-probe.rs) now, cut down to what the tables below need (`launch … outside` starts a
child with mmate's own `outside`); the numbers come from the longer file it was cut from. The junction is
`%LOCALAPPDATA%\Microsoft\Windows\Temporary Internet Files` → `INetCache`, which every profile has; its reparse data is 0x104 bytes,
and a block is 288 B. Blocks leaked per open, after 100 or 200 opens, with the same opens of the target as the control.

**Where the processes of a session are.** 3 rounds of 200 opens:

| Process | Junction | Target |
|---|---|---|
| Bash tool (Git Bash under Claude Code) | 1.00 | 0.00 |
| PowerShell tool (`pwsh` is a Store package of its own) | 0.00 | 0.00 |

Both are children of Claude Code, which has no package identity (`GetCurrentPackageFullName` → no package). What the Bash tool's
processes have is a job object with no limit flags, which Desktop's package context puts them in.

**Ways to start a child from inside that context**, 100 opens in the child and 100 in a grandchild that it starts with a plain
`CreateProcess` (what bash, python and git are to Claude Code):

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

Of those, only `PARENT_PROCESS` takes Claude Code's standard handles, which Desktop's stream-json protocol is: WMI, Explorer, the
shell COM object and Task Scheduler start a process with none of the creator's handles.

**Through the real shim**, a copy of the build in a fake `…\Claude-Data\<package>\claude-code\1\abc\claude.exe` with a stand-in as
`claude.exe.real`, on a private port and state, run from the Bash tool (inside the package's context):

| `harnesses.claude.breakaway` | Claude Code, 100 opens | What it started, 100 opens |
|---|---|---|
| `true` | 0.00–0.01 | 0.00 |
| `false` | 1.00 | 1.00 |

With `true`: the stand-in's stdin reached it and its stdout and stderr came back, the exit code 42 became the shim's, the environment
and working folder arrived, its parent was the shell's `explorer.exe`, and `\\.\pipe\LOCAL\cc-msg-…` (Desktop's messaging pipe, in
`CLAUDE_CODE_MESSAGING_SOCKET`) was reachable from it (by hand, once). The real Claude Code (`claude.exe --version`, hard-linked as the
`.real` of that shim) starts this way and prints its version. `tests/shim.rs` (`store::`) repeats the stdin, stdout, exit code,
environment and parent checks on every run, against a fake Store folder, and checks that `false` starts it as before.

**What ends Claude Code with the shim, and what keeps running.** A stand-in Claude Code starts a long-lived tool (what a `Start-Process`
or a dev server left running is), and the shim is either ended abruptly (`taskkill /T /F`, a crash) or exits after Claude Code did.
"Tool" is what Claude Code started, alive or dead afterwards, for each limit flag of the job the shim puts Claude Code in:

| Limit flags of the job | Shim ended abruptly: Claude Code / tool | Claude Code exits by itself: tool |
|---|---|---|
| none (what the package's job has) | alive / alive | alive |
| kill on close | dead / dead | dead |
| kill on close + silent breakaway ok | dead / alive | alive |
| kill on close + breakaway ok, tool started plainly | dead / dead | dead |
| kill on close + breakaway ok, tool started with `CREATE_BREAKAWAY_FROM_JOB` | dead / alive | alive |
| **kill on close, cleared when Claude Code exits** | **dead / dead** | **alive** |

Plain kill on close ends a tool that was meant to outlive the session (a GUI app, Docker Desktop, a dev server) as soon as Claude Code
exits, which the package's job never did. The silent breakaway flag keeps those, but then `taskkill /T /F` on the shim ends Claude Code
only, not what it started. Clearing the flag when Claude Code exits keeps both.

In a prototype, `PROC_THREAD_ATTRIBUTE_JOB_LIST` together with `PARENT_PROCESS` put the child in the job from its first instruction,
with the shell as its parent (a hard kill of the spawner ended it and its tool). That makes it unnecessary to start the child
suspended and put it in the job afterwards, where a shim that dies in between leaves it running outside the job.

**Who owns `Claude-3p`.** The `AppxManifest.xml` of the Store package lists four `ExcludedDirectories`: `Microsoft\Office\16.0\WEF`,
`Claude-3p`, `Claude-Data` and `Claude\logs`. Desktop's code (`app.asar`) says "The app's own data folder (it is named Claude-Data,
Claude-3p or Claude, under %LOCALAPPDATA% or %APPDATA% on Windows …)", and builds the names from `Claude` and a `-3p` suffix, next to
`AnthropicClaude`, the folder of the older exe installer. On this computer, where the Store package is the only Desktop installed (no
exe installer folders, no uninstall entries), `Claude-3p` holds a full Electron profile, created 2026-11-20, with a Claude Code of its own
(`claude-code\2.1.326`); its README says the folder is shared by installs. So `Claude-3p` is a data folder of Desktop's `-3p` variant,
which the Store package runs and leaves out of its private copy as it does `Claude-Data`. What this does not show is which Desktop
started that Claude Code a month ago. The exe installer's own folder is `Claude`. Counting a `Claude-3p` of an exe installer as the
Store's costs nothing: there the shim starts Claude Code as a child of the shell where that was not needed.

**What Desktop gives Claude Code.** Environment variables with an AppData path: `APPDATA`, `LOCALAPPDATA`, `CLAUDE_CODE_EXECPATH`
(`Claude-Data`), `CLAUDE_CODE_CHILD_NOTES_DIR` (`Temp`); `CLAUDE_CODE_MESSAGING_SOCKET` is a pipe. Arguments: `--add-dir` (`Claude-Data`),
`--disallowedTools` patterns (`Claude-3p`, `Claude-Data`, `Temp`) and `--settings` JSON. None is in the private copy. A
`CLAUDE_CONFIG_DIR` the user sets under `%APPDATA%`, which people do, is.

## Decision

On Windows, when the shim runs from `…\Claude-Data\…` or `…\Claude-3p\…` (compared without regard to case) and the mode is not `off`, it
starts Claude Code with `CreateProcessW`, as a child of the shell:

- The parent is the process of the shell window (`GetShellWindow`), taken only when it runs as the same user and at the same elevation
  as the shim. The window is on the shim's own desktop, so it is in the shim's session. The child takes the parent's token, so a shell
  of another user or elevation is never used.
- The child is in the shim's kill-on-close job from its first instruction (`PROC_THREAD_ATTRIBUTE_JOB_LIST`). When Claude Code exits by
  itself, the shim clears the job's kill-on-close before it exits, so what Claude Code left running keeps running, as it did.
- The shim's three standard handles are copied into the shell for the creation, listed as the only ones to inherit, and closed there
  at once. A handle that cannot be copied is no reason to start without it: nothing is started, and the shim falls back.
- A command that names the package's private copy of AppData is not started outside: a `CLAUDE…` or `ANTHROPIC…` variable, or an argument
  (or the value of `--name=value`), that is a path below `%LOCALAPPDATA%` or `%APPDATA%` outside `Claude-Data`, `Claude-3p`, `Temp` and
  `Claude\logs`. Started outside, Claude Code would read the real, empty folder.
- The environment is the shim's with the command's changes, matched without regard to case, as Windows reads names: a variable written
  `Anthropic_Base_Url` is replaced by `ANTHROPIC_BASE_URL`, not kept beside it.
- Anything that fails or is refused (no shell, another user, a handle that cannot be copied, the guard above) starts Claude Code as
  before and says why on stderr: a session that leaks is better than none.
- The setting is `harnesses.claude.breakaway`, a boolean, `true` by default. `mmate mode off` leaves Claude Code alone, which includes
  this.
- It applies to the shim only. `mmate claude` runs in your terminal, where the console is the point.

`true` is the default because the leak is silent and grows with ordinary work (any Python, Node or pnpm tool installed under AppData),
the shim is where Claude Code starts, every failure ends in the old behavior, and Claude Code is tied to the shim's life. `false` is
there for a Desktop or a security product that does not like it. The default is one line (`default_breakaway` in `src/options/claude.rs`).

## Consequences

- Claude Code and what it starts keep 0 blocks per open. Desktop's own processes (its git polling, the MCP servers it runs for chat, the
  terminal tab) still run in the package and leak where they did.
- Claude Code sees the real `%LOCALAPPDATA%` and `%APPDATA%`, as it does in a terminal. What it and its tools wrote there before sits in
  `Packages\Claude_…\LocalCache` and is not seen any more; they write it again into the real folders. On the computer measured, that
  private copy held pnpm's store (3,531 files), zig's cache (2,986), Playwright's browsers (333) and uv's and NuGet's folders. Nothing is
  deleted. A tool installed with `npm -g` from a session is in that copy too; install it again, or copy it, to see it from Claude Code.
  `Temp`, `Claude-Data` and `.claude` are the same folders in both views.
- `Packages\…` paths in a shell are no longer a place to look for what the agent installed, which also ends the surprise of the issue's
  "split AppData".
- In Task Manager, Claude Code is under `explorer.exe`, not under the shim. Anything that finds a session's processes by parent id
  (Desktop's own `taskkill /T`) reaches the shim only; the job ends the rest when the shim does, which `taskkill /T /F` on the shim showed.
- Two cases are not covered. The shim's standard handles are copies inside Explorer from their duplication to the return of
  `CreateProcessW` (microseconds): a shim killed in between leaves them there until Explorer exits, so a pipe's write end stays open in
  Explorer. And a path spelled with 8.3 short names (`FELIPE~1`) is not recognized by the check of the private copy; Desktop passes
  long ones.
- Starting a process under another parent is a technique malware uses, so a security product may report it. `breakaway: false` is the
  answer to that.
- Not tested: a real Desktop session; a shell of another user or elevation; a computer with no shell window (the `tests/shim.rs` and
  `src/outside.rs` tests that need one say so and skip). A stand-in Claude Code through a fake Store folder, and the real
  `claude.exe --version`, were. To test it on the real Desktop:
  1. `cargo build --example ntfc-probe`, and install this build with `mmate install desktop`; restart Desktop and open a Code session.
  2. In the session's Bash tool, run `target\debug\examples\ntfc-probe.exe id`: the job should say kill on close yes (before: no).
  3. Run `target\debug\examples\ntfc-probe.exe open t "%LOCALAPPDATA%\Microsoft\Windows\Temporary Internet Files" 200`: blocks 0 (before: 200,
     which is 58 KB until the next restart).
  4. `Get-CimInstance Win32_Process -Filter "Name='claude.exe.real'"` shows `explorer.exe` as the parent. End the session: Claude Code is gone.
  5. Set `"breakaway": false` and repeat 2 and 3 to see the old numbers.
- An upstream fix (a Windows update for `bindflt.sys`, or Desktop's manifest turning file-system write virtualization off) makes this
  unnecessary. TODO: remove this once the issue is closed and the fix has reached the Windows build in use.
