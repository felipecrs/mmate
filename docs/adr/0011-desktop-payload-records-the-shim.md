# ADR 0011: Record the shim in Desktop's `.payload`

Status: accepted (2026-12-09).

## Context

`mmate install desktop` puts the shim where Claude Desktop keeps Claude Code
(`claude-code/<version>/<build>/claude.exe`) and keeps the original as `claude.exe.real`. Desktop
kept putting the original back over the shim, after which every Code tab session ran on the
Claude subscription without a word. On the owner's computer it happened at 14:27 and again at
20:01 on 2026-12-09, each time right after Desktop started.

## Evidence

Read from Desktop 18.57950.1 (`app.asar`, `ClaudeCodeManager`), nothing changed on disk:

- The downloader writes two markers beside the binary: `.verified`, the manifest's checksum of
  the compressed download (the build folder is named after its first 12 hex digits), and
  `.payload`, `{"sha256", "size"}` of the unpacked binary.
- Before Desktop uses a version (`binaryExistsForTarget`, called when Desktop starts, from
  `getStatus` and when it resolves the binary for a session) it requires `.verified` to equal the
  manifest checksum, then calls `isCutShort`: a binary more than 64 KiB (`XKa=65536`) smaller than
  `.payload`'s `size` is logged as "cut short" and downloaded again, landing over `claude.exe`.
- `.payload`'s `sha256` is written but never compared. Nothing hashes the binary after the download.
- The shim is a few MB and Claude Code 381 MB, so the shim was always "cut short". The real folder
  matches: `claude.exe`, `.payload` and `.verified` all rewritten within one second at 20:01:40.
- Desktop has a "local binary" override (`initLocalBinary`, "LOCAL OVERRIDE"), but nothing calls it
  in the shipped build, and no setting or environment variable reaches it. There is no documented
  way to point Code sessions at another binary or base URL.

## Decision

`install` writes `.payload` with the shim's own size and hash before it swaps the binaries, so
Desktop never sees the shim against the original's size. Desktop's `.payload` is kept as
`.payload.real` and put back by `uninstall`. `.verified` is left alone: it describes the download,
which has not changed.

The router can tell whether Desktop still launches the shim in two `stat`s (`shim::routes`: the
binary differs in size from `claude.exe.real`), so a session can say it is not routed without
reading 381 MB.

## Consequences

- A Desktop restart no longer undoes the install. A new Claude Code version still arrives in a new
  folder without the shim: `doctor` names it and says to run `mmate install desktop`.
- If a later Desktop starts comparing the `sha256`, the hash in `.payload` is the shim's, so it
  still matches.
- Not yet seen on the real Desktop: whether it keeps the shim across a restart. To settle it, run
  `mmate install desktop`, quit and start Desktop, open a Code tab session, and check that
  `claude.exe` is still a few MB and `.payload` still records that size.
