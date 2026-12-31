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
- `fallbackToNative` exists for Claude Code and, since 2026-12-29 (addendum below), Codex.
- Codex in `native` mode starts on the model Codex itself picks: the launcher adds no `model=`.

## Addendum, 2026-12-29: `fallbackToNative` for Codex

`harnesses.codex.fallbackToNative` ([#84](https://github.com/felipecrs/mmate/issues/84)) answers from Codex's own
login when the model behind a name in `harnesses.codex.models` fails, where `native` mode sends that name. It is off
by default, because it spends the ChatGPT plan or the OpenAI API key.

- The rules are Claude's: a 5xx, no connection, a timeout, or a 404 from a model with no `fallback` list. A 429 and
  a reply that had started stay errors. The cooldown of [ADR 0046](0046-a-failed-model-is-skipped-for-a-while.md)
  applies, also to a model on a Responses provider. Such a model follows its `fallback` list too (since 2026-12-31),
  and Codex's login is not asked again when it is a model of that list.
- Only mapped names: `codex/<name>` is the model that a mapped name stands for. A name of the user's own stands for
  none, and choosing one would be a guess.
- With no login that can answer, the model's own error is the answer.
- A ChatGPT sign-in [saves an API key beside its tokens](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/login/src/server.rs#L980-L983),
  and Codex [uses that key only for an API-key login](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/login/src/auth/manager.rs#L401-L406).
  So neither this nor `native` mode sends a plan's conversation to it.

What another model left in the conversation has to go first, in `native` mode too, which a session can switch to:

- **Reasoning this router packed** (`mm1:`, a thinking block and its signature). OpenAI answers a 400
  `invalid_encrypted_content` to a request with reasoning it cannot verify
  ([openai/codex#17541](https://github.com/openai/codex/issues/17541)), so forwarding it would fail each request of
  the session. The items are left out and logged as `another model's thinking`. The same turns without them
  [were accepted](https://github.com/BerriAI/litellm/pull/43781) in LiteLLM's tests.
- **Reasoning of another Responses provider** looks like OpenAI's own. A request refused for it is sent once more
  without any reasoning, whatever the mode or setting. Only that refusal is: `error.code`
  [`invalid_encrypted_content`](https://github.com/openai/codex/issues/8134), or a
  [null code](https://github.com/openai/codex/issues/3942) with the same message about encrypted content. Any other
  400, such as a full context window, is the answer. Codex keeps the reasoning in its history and the router
  remembers nothing about it, so every later turn of that conversation is refused and sent again the same way.
- **The ids this router gives items** are numbered from the start in each reply (`msg_1`, `fc_1`), and Codex 0.180.0
  [sends them back](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/client.rs#L1552-L1565).
  OpenAI's API answers `Duplicate item found with id` to an id that comes twice in a request with `store: false`
  ([TanStack/ai#1345](https://github.com/TanStack/ai/issues/1345),
  [BerriAI/litellm#47881](https://github.com/BerriAI/litellm/issues/47881)). They are left out and logged as `item ids`.

All of it was tried against stand-ins that refuse the same things, not against ChatGPT.
