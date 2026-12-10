---
title: Environment and files
description: The environment variables mmate reads and sets, and where it keeps its config and state.
sidebar:
  order: 4
---

## Files

| What | Linux and macOS | Windows |
|------|-----------------|---------|
| Config | `~/.config/mmate/config.jsonc` | `%APPDATA%\mmate\config.jsonc` |
| State folder | `~/.local/state/mmate/` | `%LOCALAPPDATA%\mmate\` |

The state folder holds:

| File | What it is |
|------|------------|
| `audit.jsonl` | One JSON line per model request. |
| `credentials.json` | Keys stored with `mmate auth`, and copied from opencode while its models are on. |
| `opencode-models.json` | The models read from opencode. |
| `bin` | The path `install` recorded for `mmate`, for tools that cannot find it on the `PATH`. |
| `shims/` | The launchers made by `mmate install shims`. |
| `copilot-providers.json` | The providers file `mmate copilot` hands to Copilot CLI. Rewritten on each start. |
| `mode`, `modes/<session>` | The global and per-session route (`mmate mode`). |
| `dumps/` | Requests saved by `mmate debug on`. |
| `uninstalled` | Set by `uninstall` and cleared by `install`: the setup is deliberately not in place. |

On Windows, a program from the Microsoft Store (Claude Desktop is one) may see its own copy of
`%APPDATA%` and `%LOCALAPPDATA%` for files it creates there. Keep mmate's files where `mmate` itself
put them.

## Variables mmate reads

| Variable | Meaning |
|----------|---------|
| `MMATE_CONFIG` | The config file. Same as `--config`. |
| `MMATE_STATE` | The state folder. |
| `MMATE_MODE` | `off` makes a shim leave Claude Code alone, like `mmate mode off`. |
| `MMATE_BYPASS` | `1` runs the real `claude`, `codex` or `copilot` without mmate. |

## Variables mmate sets

For the tool it starts:

| Variable | Meaning |
|----------|---------|
| `MMATE_URL` | The router's address. The Claude Code band shows only when it is set. |
| `MMATE_BIN` | The path of `mmate`, so mods can run it without relying on the `PATH`. |
| `ANTHROPIC_BASE_URL` | The router, for Claude Code. |
| `COPILOT_PROVIDERS_CONFIG` | The `copilot-providers.json` mmate wrote, for Copilot CLI. |
| `ANTHROPIC_DEFAULT_{HAIKU,SONNET,OPUS}_MODEL` | `mmate-haiku`, `mmate-sonnet`, `mmate-opus`, for the aliases mapped in `tools.claude.models`. |
| `CLAUDE_CODE_MAX_CONTEXT_TOKENS`, `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | The smallest `context` among the session's model and the models mapped to `sonnet` and `opus` ([Context window](/tools/claude-code/#context-window)). |
