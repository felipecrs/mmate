# ADR 0041: Keys go to the OS keychain only when asked

Status: accepted (2026-12-27). Implements [#5](https://github.com/felipecrs/mmate/issues/5).

## Context

Stored keys sit in plain text in `credentials.json`, readable only by the user. #5 asked to keep them
in the OS keychain, and was parked until 1.0 because no migrations are owed before it
([ADR 0013](0013-config-and-state-under-home.md)). An opt-in owes none: with nothing set, the file is
as it was.

## Decision

- `mmate auth keychain on` moves every stored key into the keychain, and keys stored after it (by
  `mmate auth`, the dashboard or the opencode sync) go there. `off` moves them back. Both are all or
  nothing: a key that cannot be moved leaves the file as it was.
- A lock file (`credentials.lock`) is held while the file is read, changed and written back. Without
  it, a key the router stored during `off` could point at an entry `off` had just deleted.
- `credentials.json` stays the list of credentials. It holds the switch, and for a moved key the
  account name of its entry (service `mmate`) instead of the key. The name has a random part, so two
  state folders do not share an entry. `mmate auth list` says where each key is kept.
- A keychain that cannot be written or read is an error with the reason, never a quiet write to the
  file. On a headless server or WSL, `on` refuses (it writes, reads and deletes a throwaway entry
  first) and the file stays. `auth.env` remains the answer for servers and CI.
- An entry is never written twice: storing a key again makes a new one, and the old one is deleted
  once the file names the new one. So the router keeps a key it has read for the life of the process
  and asks the keychain once per key. A read that failed is tried again after 10 seconds.
- A key over 2,000 bytes takes several entries. Credential Manager takes 2,560 bytes each, a
  `security -i` line about 4,000, and an OAuth token from opencode can be longer than the first.
- A moved credential has no `api_key` field. An mmate from before this requires it, so it cannot read
  the file, and cannot write it back without the references to the entries. With no key moved yet it
  can, and its write drops the switch: keys stored after that are in the file, as `mmate auth list`
  shows.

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
  user of an option that is off by default. It is the one to take if asking for `libsecret-tools`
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

`tests/keychain.rs` stores fake keys through the built program, reads them from another process, moves
them back and deletes them. CI runs it on every change:

- Windows (Credential Manager) and macOS (the runner's login Keychain).
- Ubuntu with `gnome-keyring` unlocked in a `dbus-run-session`.
- Ubuntu with no session bus: `on` answers
  `no keychain here: secret-tool: Cannot autolaunch D-Bus without X11 $DISPLAY` and the file is unchanged.

On Ubuntu under WSL without `libsecret-tools` it answers `secret-tool is not installed`. In a container
with a keyring that was never unlocked and no display, `secret-tool store` fails with
`Cannot create an item in a locked collection` instead of waiting.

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

- Linux needs `libsecret-tools` (Debian, Ubuntu) or `libsecret` for the option.
- A locked keyring can prompt when the router first asks. It waits 30 seconds, then the request fails
  with the reason.
- Uninstalling mmate, or deleting the state folder, leaves the entries. `mmate auth keychain off` or
  `mmate auth remove` first deletes them.
- An older mmate, a running router included, finds no key at all once one has moved. Restart the
  router after an upgrade, and run `mmate auth keychain off` before going back to an older version.
- The macOS Keychain refuses a key with a quote, a backslash, a space or a non-ASCII character,
  which no API key has.
- A keychain entry changed by hand, outside mmate, is seen when the router restarts.
