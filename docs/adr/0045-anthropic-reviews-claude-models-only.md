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

A second capture, a session on Claude whose subagent ran on a model of the user's, sent the request
too, naming the user's model.

## Decision

A `POST` under `/v1/messages/` that is not a model call is passed on only when its `model` is a
Claude model's: a Claude id that `/v1/messages` would not send to a provider. A body that cannot be
read, or that holds messages and names no model, is held back. So is every review of a session that a
model of the user's with `claude` in its id has answered, since the name cannot tell the two apart.
What is held back gets a 404. It gets no audit line: with no reply to show, one counts as a failed
request, and `mmate status` then asks for attention after every subagent.

The upstream ids of all models were considered instead: discovery lists Claude's own ids, so that
held back the reviews of sessions on Claude.

## Consequences

- A subagent on a model of the user's is not reviewed as a whole, under a Claude main session too,
  and the parent is warned. With `autoMode` set, each of its tool calls was still checked.
- This covers the review only. Claude Code's own classifier, used without the server check, sends a
  subagent's tool calls to a Sonnet model as an ordinary request, which goes where `sonnet` is mapped.
- A session that uses both a provider's Claude model and Claude has no subagent reviewed by Anthropic.
- A provider whose ids do not say `claude`, but whose replies name a Claude model that is neither
  configured nor mapped, still gets through. So does a review right after the router restarts.
- mmate could judge the handoff itself, as it does tool calls. The reply Claude Code takes for it is
  not known: it has only been seen refused.
