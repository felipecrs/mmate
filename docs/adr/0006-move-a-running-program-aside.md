# ADR 0006: Move a running program aside, never replace it

Status: accepted (2026-12-09).

## Context

`mmate install claude` renames Claude Code's binary to `claude.exe.real` and puts the shim where it
was. On Windows it failed for a user with `cannot move claude.exe: Access is denied (os error 5)`.

The message named the wrong file. Claude Desktop had put a fresh original back where the shim
was, so a `claude.exe.real` from the earlier install was still there, and six Claude Code sessions
were running that file (the sessions had started before the earlier install renamed it, and Windows
reports their old name).

## Evidence

Tested on Windows 11, with stand-in copies of `ping.exe` and of Claude Code's own binary, and on the
real folder:

| Operation | Result |
|-----------|--------|
| Rename a running program to a new name | Works |
| Rename a running program over a file that is not running | Works |
| Delete a running program | Access is denied |
| Rename `claude.exe` over `claude.exe.real` while sessions run the latter | Access is denied |
| Rename `claude.exe.real` to a new name, with the same sessions running | Works |
| Rename `claude.exe` to `claude.exe.real` once that name is free | Works |

A file mapped by a running program can be renamed but not replaced or deleted.

## Decision

On Windows, `replace(from, to)` first moves what is at `to` aside to `to.old` (or `.old.N` when an
earlier one is still running), then renames `from` into place, and puts the old one back if that
fails. The aside is removed at once when nothing runs it, and by a later replace otherwise. `install`
and `uninstall` both use it. `install` also builds the shim before it touches the original, so a
failure leaves Claude Code where it was.

## Consequences

- `install` is safe to repeat after Desktop restores the original, or an update, with sessions running.
- A running program's old file stays on disk until its sessions end.
