# ADR 0041: Keys go to the OS keychain where there is one

Status: accepted (2026-12-27). Implements [#5](https://github.com/felipecrs/mmate/issues/5). Replaces
this ADR's first decision, the same day, to use the keychain only after `mmate auth keychain on`
(0.19.0).

## Context

Stored keys sit in plain text in `credentials.json`, readable only by the user. #5 asked to keep them
in the OS keychain. It shipped as an option, which owes no migration before 1.0
([ADR 0013](0013-config-and-state-under-home.md)). The maintainer then decided it is the default
wherever it works, for new keys and for those already in the file.

## Decision

- Unless the user chose otherwise, a key that is stored (`mmate auth`, the dashboard, the opencode
  sync) goes to the keychain, and the keys still in the file go with it.
- "Where it works" means that the keychain is unlocked, asked without unlocking it, and that a
  throwaway entry can be written, read and deleted. Anywhere else (a headless server, WSL without
  `libsecret-tools`, a container, a locked keyring) keys stay in the file, with no error, and
  `mmate auth list` says where each is. A key the keychain refuses stays in the file too.
- `credentials.json` records only a choice: `"keychain": true` after `on`, `false` after `off`. The
  default records nothing, so a session without a keychain keeps storing on a machine that has one.
- `mmate auth keychain off` moves every key back and sticks. `on` stays strict: a key that cannot be
  stored is an error, never a quiet write to the file. Both are all or nothing.
- Nothing opens an unlock dialog on its own: not the default, not the router, which runs in the
  background, and not the dashboard, which reads the keys again every second, nor the commands the
  dashboard runs (it sets `MMATE_NEVER_PROMPT` on them). All refuse a locked keychain with the
  reason, whatever was chosen. A command run by the user for a key that already moved, or after
  `on`, may still be asked for the password.
- A lock file (`credentials.lock`) is held while the file is read, changed and written back. Without
  it, a key the router stored during `off` could point at an entry `off` had just deleted.
- `credentials.json` stays the list of credentials. For a moved key it holds the account name of its
  entry (service `mmate`) instead of the key. The name has a random part, so two state folders do not
  share an entry.
- An entry is never written twice: storing a key again makes a new one, and the old one is deleted
  once the file names the new one. So the router keeps a key it has read for the life of the process
  and asks the keychain once per key. A read that failed is tried again after 10 seconds.
- An old entry that cannot be deleted (a locked keyring) is listed under `unused` in
  `credentials.json`, and every later change to the file tries it again, without asking to unlock.
  The dashboard says so until a key is pressed, the command line prints it. Without the list nothing
  would name the entry, and neither `auth remove` nor `off` could delete it.
- A key over 2,000 bytes takes several entries. Credential Manager takes 2,560 bytes each, a
  `security -i` line about 4,000, and an OAuth token from opencode can be longer than the first.
- A moved credential has no `api_key` field. An mmate from before 0.19.0 requires it, so it cannot
  read the file, and cannot write it back without the references to the entries.

## When keys in the file move

Two moments: when a key is stored, and when the router starts.

- A key is usually stored once. Waiting for the next one would leave most keys in the file for good.
- Every request goes through the router ([ADR 0001](0001-shared-router-on-demand.md)), and a router
  whose program was replaced hands over to the new one by itself, so an upgrade moves the keys with
  no command to run.
- Commands that only read (`auth list`, `check`) write nothing.
- The router waits 5 seconds first. A retiring router keeps accepting next to its successor until
  the successor has answered, and one from before 0.19.0 cannot read a moved key.

## Never asking to unlock

`secret-tool` has no way to say "do not ask", so on Linux mmate looks first, over the session bus:
`ReadAlias default` and the `Locked` property of the
[Secret Service](https://specifications.freedesktop.org/secret-service/latest/), with `dbus-send`.
Counted with `dbus-monitor` on a locked GNOME keyring (Debian trixie container, 2026-12-27):

| Run | Unlock dialogs it asked for |
|-----|-----------------------------|
| mmate's look (`dbus-send`: `ReadAlias`, `Locked`) | 0 |
| `secret-tool lookup` | 1 |
| `secret-tool store` | 1 |

A keyring that was never made answers `ReadAlias` with `/`, where a store would ask to create one;
that, and the in-memory `session` keyring as the default, count as no keychain. On macOS the look is
[`SecKeychainGetStatus`](https://developer.apple.com/documentation/security/seckeychaingetstatus(_:_:)),
which unlocks nothing. Credential Manager has no lock and never asks.

## Tests

The library's unit tests have a keychain in memory. Every other program cargo builds here, the
dashboard's tests among them (they are in the binary, which links the real library), would use the
real one, so `.cargo/config.toml` sets `MMATE_KEYCHAIN=off` for whatever cargo runs: it keeps the
default from using the keychain. `tests/keychain.rs` removes it for the program it starts. Cargo
reads that file only when run from inside the repository, so the dashboard's tests also turn the
keychain off in their own scratch `credentials.json`.

## How each store is reached

| System | Store | Through |
|--------|-------|---------|
| Windows | Credential Manager, generic credentials, not roaming | `CredWriteW`, `CredReadW`, `CredDeleteW` of `windows-sys`, already a dependency |
| macOS | login Keychain | `/usr/bin/security`, the command with the key on stdin |
| Linux | Secret Service | libsecret's `secret-tool`, the key on stdin |

No new crate. The candidates for Linux, the only system where one costs much, each added to mmate
0.17 and built with its release profile for `x86_64-unknown-linux-gnu` (Ubuntu under WSL, Rust 1.99,
2026-12-27). Every crate is maintained: its newest release is from the last two months.

| Option | Binary | Crates | New shared libraries |
|--------|--------|--------|----------------------|
| none (before) | 5,219,384 B | 172 | |
| `keyring-core` 1.1.0 + `zbus-secret-service-keyring-store` 2.0.0 | +993,856 B (19%) | +34 | none |
| `secret-service` 6.0.0 (zbus), `crypto-rust` | +870,432 B (17%) | +32 | none |
| `dbus-secret-service` 4.2.1 | +321,792 B (6%) | +4 | `libdbus-1.so.3`, `libsystemd.so.0` |
| `secret-tool` | +26,976 B (0.5%) | 0 | none |

- **libdbus** would be linked: the binary would not start on a server without it, for a feature that
  server cannot use.
- **zbus** links nothing and needs no package, but is a sixth more binary and 32 more crates for every
  user, many of whom have no Secret Service. It is the one to take if asking for `libsecret-tools`
  proves to be a burden.
- **`keyring`** is the usual crate. Version 4 is a set of one store crate per system over
  `keyring-core`; on Linux it is the zbus or libdbus row above.

On macOS the other way is the Security framework (the `security-framework` crate, already in the tree).
It ties an entry to the program that made it, and mmate's releases are signed ad hoc, so every upgrade
is another program. On a GitHub `macos-latest` runner (2026-12-27), a small ad-hoc signed program added
an entry and read it (status 0); the same source rebuilt with one constant changed got
`errSecAuthFailed` (-25293) with prompts turned off, which on a desktop is a password prompt after every
upgrade, in front of a router that runs in the background. `security` is Apple's own program and stays
the same across upgrades. GitHub CLI reaches the Keychain the same way (through
[go-keyring](https://github.com/zalando/go-keyring)).

## Evidence for each store

`tests/keychain.rs` stores fake keys through the built program with nothing chosen, turns the
keychain off and on, lets the router move the keys of a file from before, reads them from another
process and deletes them. CI runs it on every change:

- Windows (Credential Manager) and macOS (the runner's login Keychain).
- Ubuntu with `gnome-keyring` unlocked in a `dbus-run-session`.
- Ubuntu with no session bus: the keys stay in the file, through a router start too, and `on`
  answers `no keychain here: secret-tool: Cannot autolaunch D-Bus without X11 $DISPLAY`.

On Ubuntu under WSL without `libsecret-tools` it answers `secret-tool is not installed`.

One more test there, on Linux, plays a locked keyring with stand-ins for `dbus-send` and
`secret-tool`: a command told never to prompt stops before the lookup.

## What it protects

The keys are encrypted with the user's login and leave the file that a backup, a sync folder, a
dotfiles repository or an agent reading files would pick up. It does **not** stop a program that runs
as the user from asking the keychain, which #5 named as the problem with the file: Windows Credential
Manager and an unlocked Secret Service answer any program of the session, and an entry made by
`security` is open to any program that runs `security`.

## Claude Desktop's Store package

The package keeps its own copy of AppData ([ADR 0030](0030-claude-code-starts-outside-the-store-package.md)),
and a router started from inside it must see the same keys as a terminal. It does: Credential Manager
is not one of the things the package keeps a copy of.

Tried on Windows 11 Pro 10.0.26300 with Claude Desktop 20.3155.1.0 (Store) on 2026-12-27. With the
keychain on and one scratch state folder, three processes each stored a fake key with mmate and
listed all of them. A marker each wrote to `%LOCALAPPDATA%` shows where it ran:

| Process | Package | Its marker landed in | Keys it listed |
|---------|---------|----------------------|----------------|
| Bash tool of a Code session (what Claude Code, the shim and a router they start are) | no identity, in Desktop's job | the private copy | its own |
| started by WMI, outside | none | the real folder | the first and its own |
| `Invoke-CommandInDesktopPackage -PreventBreakaway` | has the package's identity | the private copy | all three |

The first process, asked again at the end, listed all three. Not tried: a session through an
installed shim on a real Desktop.

## Consequences

- Linux needs `libsecret-tools` (Debian, Ubuntu) or `libsecret`, `dbus-send` and an unlocked default
  keyring. A desktop that logs in without a password usually keeps its keyring locked: keys stay in
  the file while it is. Keys that moved while it was unlocked need it unlocked again after the next
  login.
- On the built program (Debian trixie container, 2026-12-27), with the keyring locked: a request for a
  moved key answered 401 with `the keyring is locked`, `auth add` kept the new key in the file, and
  neither asked for a dialog. After an unlock the same router served the key.
- Keys move without being asked, to a place only that computer's sessions can read. Where one cannot
  be read (over SSH: Windows gives a
  [network logon no credential set](https://learn.microsoft.com/en-us/windows/win32/api/wincred/nf-wincred-credwritew#return-value),
  macOS a locked keychain; a locked keyring; a state folder copied or synced to another computer),
  requests that need it fail with the reason. mmate does not look in the file then. `off`, run where
  the keys can be read, is the way out. A router already started by the desktop session still serves
  them.
- The router is shared ([ADR 0001](0001-shared-router-on-demand.md)), so one started over SSH on
  Windows or macOS also serves the desktop's harnesses while it runs, and cannot read moved keys for
  them either. `mmate restart` on the desktop replaces it, and `off` there works too. From reading the
  code, not run.
- Uninstalling mmate, or deleting the state folder, leaves the entries. `mmate auth keychain off` or
  `mmate auth remove` first deletes them.
- 0.19.0 did not record `off`, so whoever turned it off there has to do it again. It also drops a
  recorded `off`, and the `unused` list, when it rewrites the file.
- A version before 0.19.0, a running router included, finds no key at all once one has moved. Run
  `mmate auth keychain off` before going back to one.
- The macOS Keychain refuses a key with a quote, a backslash, a space or a non-ASCII character,
  which no API key has.
- A keychain entry changed by hand, outside mmate, is seen when the router restarts.
