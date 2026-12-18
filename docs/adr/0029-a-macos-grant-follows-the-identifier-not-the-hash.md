# ADR 0029: A macOS privacy grant follows the app's identifier, not the hash of its files

Status: accepted (2026-12-17). Fixes [#12](https://github.com/felipecrs/mmate/issues/12).

## Context

macOS keeps each privacy grant (Documents, Chrome's data, Full Disk Access, Apple Events) against the code requirement of the app that
asked for it. `mmate install desktop` signed Claude Code's app ad hoc, and for an ad hoc signature the designated requirement is
`cdhash H"…"`, the hash of the exact files. Every reinstall, and every Claude Desktop update that mmate repaired, was a new app with
the same bundle id, so a grant stopped working and `tccd` logged "Failed to match existing code requirement".

## Evidence

A stand-in app with the bundle id `com.anthropic.claude-code` that reads `~/Documents`, on macOS 15.8.4 (a dockur/macos
VM made by hand; [the e2e tests](../e2e-tests.md) use a macOS 14 one that installs itself up to Setup Assistant), built
twice at the same path, grants reset between the two rows, the prompts answered in the viewer:

| Signed | Build 1 | The same app rebuilt |
|---|---|---|
| `codesign -s -` (what mmate did) | prompt, Allow: reads Documents | prompt again; "Don't Allow" is the only way on (EPERM) |
| `codesign -s - -r='designated => identifier "com.anthropic.claude-code"'` | prompt, Allow: reads Documents | no prompt, reads Documents |

mmate's own build of the change, in the same VM (`e2e/macos/tests/wrapper.sh` is that check): the app's requirement is
`identifier "com.anthropic.claude-code"` before and after a reinstall, `codesign --verify -R` of the saved requirement passes after it, and
`codesign --verify --deep --strict` passes after `install` and `uninstall`.

The idea of the issue, a self-signed certificate, does not work unattended. A certificate in a keychain of mmate's own is
`CSSMERR_TP_NOT_TRUSTED`, and `codesign` refuses an untrusted identity, by name or by hash (`The specified item could not be found in the
keychain`). Trusting it takes `security add-trusted-cert`, which answers "The authorization was denied since no user interaction was
possible" outside a GUI approval. (`-d` with `sudo` would trust it for the whole system, which a command line tool should not do.)

## Decision

After the two signing passes it already makes, `install` and `uninstall` sign the bundle once more, shallow, still ad hoc, with the
requirement `designated => identifier "<the bundle's identifier>"`. The identifier is read from the app, not written in the code.

## Consequences

- A grant survives every reinstall of the shim and every Desktop update.
- The identity is weaker than a certificate: code with that identifier, signed ad hoc, satisfies the requirement and so inherits the
  grants. A process that runs as you could also read a certificate's key from your files, so this is a thin extra layer lost,
  not a boundary.
- Grants made against an older hash do not match the new requirement. Reset them once (`tccutil reset All com.anthropic.claude-code`, with
  `sudo` for the system database) and allow them again; the docs say so.
