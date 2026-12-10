# ADR 0015: A coding program is a harness, never a tool

Status: accepted (2026-12-10). Replaces the word choice of [0009](0009-names-tool-source-model.md): "tool" becomes "harness".

## Context

[ADR 0009](0009-names-tool-source-model.md) named Claude Code, Codex, Copilot CLI and VS Code
"tools" and banned "harness" in anything a user reads. The code never followed: `src/harness/`,
`harness::Harness` and `--harness`-style comments stayed, so the code and the docs used different
words for one thing.

"Tool" also means something else in this project, all the time: a model's tool calls (`tool_use`,
`tool_result`, `tool_choice`, the 128-tool cap in chat completions), MCP tools, and the
`--tools` flag of Claude Code. A sentence such as "every tool lists it" or "a tool's own
credentials" could not be told from "a tool call's credentials".

## Decision

- **harness** is Claude Code, Codex, Copilot CLI or VS Code. Their settings are under `harnesses`
  (was `tools`), the docs section is `/harnesses/`, and the launcher parameters, help text, errors and
  the band say "harness".
- **tool** means only what a model calls: a tool call, a tool result, a tool definition.
- No migration: an old `tools` key is refused as an unknown key, as for every other rename before 1.0.

## Consequences

- VS Code's own docs use "agent harnesses" for Copilot Chat's agent flavours
  (`/harnesses/vscode/#agent-harnesses`). That section names the VS Code feature; it is not a
  harness of mmate's.
- ADR 0009's other words (source, provider, api, model, upstream id, name, family, credential,
  route) stand.
