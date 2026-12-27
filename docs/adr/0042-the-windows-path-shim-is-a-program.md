# ADR 0042: The Windows PATH shim is a program, not a batch file

Status: accepted (2026-12-27).

## Context

`mmate install shims` wrote `claude.cmd`, `codex.cmd` and `copilot.cmd` on Windows. Git Bash did not run
them and neither did a program that starts `claude`, so the real harness ran instead, on the user's own
subscription, while `mmate doctor` said the shim worked. Where the shim did run, cmd.exe read its
arguments as batch text.

## Evidence

Windows 11 10.0.26300, Git 2.56.1, PowerShell 7.7.1 and 5.1, Node 26.15.1, rustc 1.100.1. A folder first
on the `PATH` holds the shim, a later one the real `claude.exe`. Who ran:

| `claude` typed or started by | `.cmd` | `.cmd` and an `sh` script | `.exe` |
|------------------------------|--------|---------------------------|--------|
| cmd.exe | shim | shim | shim |
| PowerShell 5.1 and 7 | shim | shim | shim |
| Git Bash | **real** | shim | shim |
| A program with no shell (Node `spawn`, Rust `Command`) | **real** | **real** | shim |

What arrived, from PowerShell 7:

| Argument | Through `claude.cmd` | Through `claude.exe` |
|----------|----------------------|----------------------|
| `"line1`nline2" last` | `line1`, the rest lost | as typed |
| `'{"a":"b c"}'` | `{a:b c}` | as typed |
| `'a&b'` | `a`, and cmd.exe ran `b` | as typed |

PowerShell 5.1 takes the quotes out of the JSON for any program, so no shim can keep them there.

npm installs a harness as a `.cmd` too. Rust's escaping carries quotes, `&`, `%` and `^` through npm's
`.cmd` (npm 12.2.3) as given, but refuses an argument with a line break (`batch file arguments are
invalid`), so mmate could not start the harness.

## Decision

- A PATH shim on Windows is `claude.exe`: a copy of mmate. Beside it, `claude.exe.real` holds `mmate path
  shim` and the path of the installed mmate. A program with a `.real` beside it already runs as a shim, and
  one that finds this text there starts `mmate claude -- <arguments>`. The copy only forwards, so an
  upgrade of mmate is used without writing the shims again.
- Both launchers (the `sh` script on Unix too) put `--` before the arguments: `mmate claude` takes a first
  `--` for its own, and the shim must pass on what was typed.
- A harness that npm installed as a `.cmd` is started as what the `.cmd` runs: the program, or `node` with
  the script. Only the two forms npm writes are read. Any other `.cmd` starts as before.

## Consequences

- Each shim is a copy of mmate, about 5 MB.
- `install shims` removes the `.cmd` an older mmate wrote, and `doctor` fails while only that one is there.
- A shim that is running cannot be written over or removed, so it is moved aside to `.old` (ADR 0006).
- A program that force-ends the shim it started (Node's `child.kill()`) ends the shim only: the mmate and
  the harness it started go on, as when `mmate claude` itself is force-ended. Ending them with it takes
  kill-on-close job objects in the shim and in mmate that still let the router and the harness's own
  children leave. That is a change of its own.
- The shim hands its caller's pipes on to the harness and keeps them from the router the session starts,
  which would otherwise hold them open after the harness is gone.
- A shim started by a program with no console starts mmate in a hidden one, or a window would open.
- A PATH shim of another state folder (`MMATE_STATE`) is not taken for the real harness: each would start
  the other without end. The `sh` shim on Unix is not told apart this way.
- A harness installed by pnpm or yarn is still a `.cmd`, and still takes no line break. So does one from
  npm that is run without mmate (`MMATE_BYPASS=1`, `mmate mode off`).
