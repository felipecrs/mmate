# ADR 0017: A mode is `on`, `native` or `off`, for every harness

Status: accepted (2026-12-10). Replaces the `mmate | claude | off` route of Claude Code (see [0014](0014-claude-code-keeps-its-own-models.md)).

## Context

`mmate mode` chose where a Claude Code session's requests go: your models (`mmate`), Claude
(`claude`) or nowhere near mmate (`off`). The word `claude` and the single scope made it a feature of
one harness, while Codex, Copilot CLI and VS Code are as much of mmate. `mmate` as a value also
named the product twice in `mmate mode mmate`. The `claude` state has real value: a running session
switches to its own vendor with no relaunch, and the router still records it.

## Decision

- Modes are `on` (your models), `native` (the harness's own vendor, with its own login, through
  the router) and `off` (a launcher leaves the harness alone). `MMATE_MODE` takes the same words.
- A mode applies to a session, to one harness (`mmate mode native --harness codex`) or to every
  harness, the most specific winning. Files: `modes/<session>`, `mode.<harness>`, `mode`. Session files
  untouched for 30 days are deleted when the router starts.
- `native` exists for Claude Code (requests for Claude go to Anthropic with the session's own
  login) and for Codex: its requests go to Codex's own login, as `codex/<model>` through the ChatGPT
  plan, or to the OpenAI API with the key it signed in with (`provider codex-api`). With no login it
  refuses and says so; it never falls back to your models. Copilot CLI and VS Code have no native
  route: a launch in `native` mode stops with exit 78 and the reason.
- `fallbackToClaude` is now `fallbackToNative`, off by default for the same reason as before.
- Per-session mode files are state you set on purpose, kept on disk; they are not router-made
  session memory.

## Consequences

- No migration before 1.0: `mmate mode claude` is `mmate mode native`, `mmate` is `on`.
- `fallbackToNative` exists for Claude Code only. Codex answers a failed mapped model with an
  error; answering it from the ChatGPT plan is not built.
- Codex in `native` mode starts on the model Codex itself picks: the launcher adds no `model=`.
