# ADR 0045: Anthropic reviews the subagents of Claude models only

Status: accepted (2026-12-27).

## Context

mmate passes every path it does not serve on to Anthropic, with Claude Code's own login. In Auto mode
with the server's check (which mmate answers for the user's models,
[ADR 0022](0022-the-auto-mode-judge-reads-what-anthropics-reads.md)), Claude Code also reviews a
subagent's work when it finishes, through `POST /v1/messages/evaluate_safeguards`.

Captured from Claude Code 2.1.358, a session on a `chat` model of the user's with `autoMode` set,
with stand-ins for both Anthropic and the provider:

- The request reached the stand-in for Anthropic. Its body holds `model`, `system`, `messages` (the
  user's prompt and the subagent's tool calls and results), `tools`, `metadata`, `safeguards`
  (working directory, git state, trusted directories) and `subject`.
- `model` is what the subagent's replies named: the upstream id, not the name Claude Code asked for.
- Answered 400, 403 or 404, Claude Code goes on: it logs that the handoff classifier is unavailable
  and hands the subagent's output to its parent with a warning. It does not retry, and does not
  review it with its own classifier.

## Decision

A `POST` under `/v1/messages/` that is not a model call is passed on only if its body names no model,
or a Claude model. A model of the user's is one that `/v1/messages` would send to a provider, a name
that is no Claude id, or the upstream id of a configured model. Anything else gets a 404 and an audit
line. A body that cannot be read is held back too.

## Consequences

- A subagent on a model of the user's is not reviewed as a whole. Each of its tool calls still is, by
  `autoMode`'s judge. This holds under a Claude main session too: the subagent's files and command
  output stay away from Anthropic, and the parent is warned.
- A Claude model behind a provider, configured under the very id Anthropic uses, is held back in a
  session on Claude too. A provider that reports a Claude id that is neither configured nor mapped
  still gets through.
- mmate could judge the handoff itself, as it does tool calls. The reply Claude Code takes for it is
  not known: it has only been seen refused.
