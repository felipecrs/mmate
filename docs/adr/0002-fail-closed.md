# ADR 0002: A shim that cannot start mmate fails, it does not fall back

Status: accepted (2026-12-08).

## Context

For Claude Desktop, mmate replaces the Claude Code binary with a shim that starts the original behind
the router. If the shim cannot load the config or start the router, the easy way out is to run the
original as if mmate were not there. That would run the session on the user's Claude subscription,
which the user set mmate up to avoid for some models, and the user would not notice.

## Decision

The shim exits 78 (the `EX_CONFIG` code) with the reason and the fix. `mmate mode off` (or
`MMATE_MODE=off`) is the one deliberate bypass, and `MMATE_BYPASS=1` for `codex` and `copilot`.
Likewise a failing provider is an error, and `harnesses.claude.fallbackToClaude` is off by default:
answering from Claude spends the subscription unasked.

## Consequences

- A broken config stops a Claude Code session at launch, with a message that says what to run.
- `mmate health` is silent when the setup works, so an agent hook can run it every session and
  speak only when something needs repair.
