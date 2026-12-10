# ADR 0013: Config and state live under the home folder

Status: accepted (2026-12-10). Replaces the Windows folders `%APPDATA%\mmate` and `%LOCALAPPDATA%\mmate`.

## Context

Claude Desktop is a Microsoft Store (MSIX) app. A process it starts, such as the Claude Code shim,
sees its own private copy of `%APPDATA%` and `%LOCALAPPDATA%` under
`%LOCALAPPDATA%\Packages\Claude_<id>\LocalCache\{Roaming,Local}`.

## Evidence

On 2026-12-10 the owner edited `%APPDATA%\mmate\config.jsonc` to the new format. Desktop's Code tab
then failed with `exited with code 78 ... config.jsonc: opencode: unknown field` on the old
`"opencode": {}`. The private copy `...\LocalCache\Roaming\mmate` (written 2026-12-09 13:49) still held
the old config, and `...\LocalCache\Local\mmate` held a second state folder: its own credentials, mode
and opencode list. Every tool that runs inside the Store package therefore read another setup than the
terminal and the router did.

## Decision

Config is `~/.config/mmate/config.jsonc` and state is `~/.local/state/mmate/` on every system
(`%USERPROFILE%` on Windows), as the Unix builds already did and as ssoxy does. Folders under the home
folder are not redirected. `MMATE_CONFIG` and `MMATE_STATE` still win. There is no migration before
1.0: copy `config.jsonc` and `credentials.json` over, then run `mmate install` (the shims folder and the
recorded binary path moved with the state folder).
