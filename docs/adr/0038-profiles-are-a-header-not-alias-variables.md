# ADR 0038: A profile is a header, not alias variables

Status: accepted. Tried with Claude Code 2.1.358 on Windows through the built `mmate run`, and 2.1.355 on WSL, against stand-in providers on private ports (2026-12-26). Not tried: real models, Claude Desktop, macOS, managed settings that set the header.

## Context

Opening Claude Code on a model of one's own takes `--model` plus `ANTHROPIC_DEFAULT_HAIKU_MODEL`, `ANTHROPIC_DEFAULT_SONNET_MODEL`, `ANTHROPIC_DEFAULT_OPUS_MODEL` and `CLAUDE_CODE_SUBAGENT_MODEL` in `--settings`. Those variables change what an alias means. A request that names a full Claude id, as an agent definition can (`model: claude-opus-5-6`), keeps that id, and it is answered by whatever `claude.models` or the Claude login says.

## Evidence

**The header arrives on every request of the model API tried.** With `ANTHROPIC_CUSTOM_HEADERS` set, a stand-in received it on the main turn, a subagent that inherits the model, a subagent with a full id (`claude-opus-5-6`), the web search sub-request, WebFetch's summary (`claude-haiku-5-5`), the turn after a background task's notification, and an interactive session's background requests. The [docs](https://code.claude.com/docs/en/env-vars) do not say which requests carry it.

**Where it has to be set.** A settings file's `env.ANTHROPIC_CUSTOM_HEADERS` replaces the shell's value. `--settings` outranks user and project settings, merging `env` key by key, and a second `--settings` replaces the first entirely. So the header goes into `--settings`, into the user's own one if they passed one.

## Decision

- `profiles.<name>` names a `model`, `args` and `models` exceptions. `mmate run <name> [ARGS...]` starts Claude Code on it, in mode `on`.
- The launcher adds `x-mmate-profile: <name>` to the headers the user already sets (their `--settings`, else a settings file, else the shell). Managed settings that set the variable outrank `--settings`, so the launch is refused.
- The router answers every Claude alias or id of a request carrying it with `models[id]`, else `models[alias]`, else `model`, with no fallback to Claude. Names of the user's own models are left as asked. A session later switched to `native` goes back to Claude.
- The router takes the header off before anything else, so no provider sees it. A profile it does not know is a 400 on model requests, never a request to Claude. A router older than the launcher is already refused ([#42](https://github.com/felipecrs/mmate/pull/42)), so none ignores the header.
- `autoMode`, `claimCheck`, `stuck` and `onUsageLimit` work as configured: a `stuck.model` that is a Claude id is asked of Claude.

A session started from inside a profile session inherits the header from the environment.
