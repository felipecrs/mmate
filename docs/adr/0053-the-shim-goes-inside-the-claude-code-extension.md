# ADR 0053: The shim goes inside Anthropic's Claude Code extension

Status: accepted (2026-12-31).

## Context

Anthropic's Claude Code extension for VS Code runs the Claude Code binary it ships
(`resources/native-binary/claude`), not the one on the `PATH`. After `mmate setup` its chat still
ran on Claude: none of Desktop's shim, the `PATH` shims, the band or mmate's own extension is on
that path.

The extension offers two settings for this
([VS Code](https://code.claude.com/docs/en/vs-code),
[settings](https://code.claude.com/docs/en/vs-code-settings)):

- `claudeCode.claudeProcessWrapper`: run this program, with the bundled binary as its first
  argument. The docs warn that "conversations can start in a different permission mode, and
  terminal and tab access is unavailable".
- `claudeCode.environmentVariables`: variables for chat sessions.

## Evidence

Claude Code extension 2.1.358 in VS Code 1.151.1 on Windows 11, throwaway folders, a fake key and
stand-in providers; the extension's code read for what the runs could not show.

- **No setup:** the chat's request reached the Anthropic stand-in.
- **Wrapper** (a program that only passes through): the extension started sessions with
  `--permission-mode=default` (Manual, where it showed Auto without it). Its code also drops the
  terminal tool, refuses to delete sessions, starts no chat ahead, turns off auto mode setup and
  saves no file before Claude reads or runs it, whenever a wrapper is set. A user's own wrapper
  would be replaced.
- **Variables:** they can point Claude Code at a router, but nothing starts it, `mmate mode off`
  cannot take effect, and a router that is down is a refused connection instead of the reason.
  Context limits and picker rows would be written once and go stale.
- **Shim in place of the bundled binary:** the extension runs the same path and passes no
  permission mode, as without mmate. The request carried the same 16 tools. `on`, `native` and
  `off` worked, the model menu listed the config's models, and with a broken config the chat showed
  the shim's reason (exit 78) instead of starting a session. No VS Code setting is written.

So the extension keeps every feature with the shim. The shim does not survive an update, though:
VS Code unpacks an extension into `.<uuid>` and renames the folder to
`anthropic.claude-code-<version>-…`, with Anthropic's binary in it, and releases are frequent.
VS Code cannot swap an extension that has activated (`canRemoveExtension` in its workbench), so the
new version runs only after extensions restart.

## Decision

`mmate install claude-vscode` puts the shim where the extension's binary is, as
`install desktop` does ([ADR 0011](0011-desktop-payload-records-the-shim.md)), and records the
extensions folder in the state folder. The router looks at the recorded folders every 5 seconds and
puts the shim in a version that lacks it, under a lock that `install` and `uninstall` also take: two
at once could put the shim where the original is kept. `uninstall` forgets the folder before it
restores the binaries. A version that fails is tried again 5 minutes later, without holding up the
others, and a shim with no original beside it is refused.

The swap never leaves the path empty. The original gets a second name (`.real`, a hard link) and the
shim is renamed over the first. Windows refuses to rename over a running program that has one name
(seen: error 5) and allows it once it has two, so an update of the shim gives it a second name too.

It also installs mmate's VS Code extension when `code` is on the `PATH`, because a router has to run
for an update to be routed. That extension attaches to a router when VS Code starts
(`onStartupFinished`), with no chat open: seen with Claude Code's extension disabled, `mmate attach`
and the router it started were running, and the router stopped after VS Code closed. `doctor` and
`status` fail while a recorded folder that has Claude Code lacks mmate's extension.

Claude Desktop stays as it is: after its updates the band and `doctor` ask to reinstall. The same
watch could cover it, as a change of its own.

## Consequences

- An update is routed within 5 seconds while the router runs (4 and 5 seconds measured).
- No router runs with VS Code when mmate's extension is set to `standalone` or to a router of the
  user's own (`mmate.url`), when there is no `code` to install it with, or once it is uninstalled.
  An update installed then starts on Claude until something starts a router.
- `claudeCode.useTerminal` runs the `claude` on the `PATH`, which the `PATH` shims cover.
- The router has until the user restarts extensions, before the new version is first used.
- The shim is a copy of mmate beside the original, in every version of the extension.
- A shim from an older mmate stays until the next extension update or
  `mmate install claude-vscode`.
- Not tried: macOS and Linux with the real extension, Remote-SSH and WSL windows, and a signed-in
  Claude account.
