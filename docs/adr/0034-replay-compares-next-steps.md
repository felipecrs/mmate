# ADR 0034: Replay compares next steps, and does not say which model to use

Status: accepted (2026-12-23).

## Context

"Could I have used the cheaper model?" needs the cheaper model to do the whole task, with tools that change files,
and someone to judge the result. Asking it one step at a time, from the history the original model made, is cheap and
changes nothing, but answers a smaller question.

## Evidence

Eight steps of two small coding tasks done by Sonnet 5.6, replayed on Haiku 5.5 and on Sonnet 5.6 itself, judged by
Sonnet (2026-12-23; the first four steps with one judging order only):

| | Haiku 5.5 | Sonnet 5.6 again |
|---|---|---|
| judged no worse than the step taken | 5 of 8 | 8 of 8 |
| input / output tokens (taken: 69,826 / 1,274) | 70,261 / 2,026 | 70,253 / 1,403 |
| list price | $0.0027 (taken: $0.0331) | |

Sonnet repeated its own shell command literally in 1 of 6 steps, so literal comparison alone says nothing about shell
commands. The judge marked "run the tests before fixing" as worse than fixing at once: it has a taste.

Claude Code 2.1.355 sends only the new messages of a conversation (a
[message thread](https://platform.claude.com/docs/en/build-with-claude/message-threads)), with no system prompt and no
tools, so a saved request alone cannot be asked again.

## Decision

- Replay is an inspection tool, `mmate debug replay`, and its docs say what it cannot tell.
- Each step is replayed from the original history. No tool runs, so tools Anthropic runs are not offered.
- Calls are compared literally, and a judge is optional: blind, in both orders, with no verdict when they disagree.
- A debug dump keeps the reply, and, when the provider got a translation, the request as the harness sent it.
  `src/threads.rs` rebuilds a thread's conversation from them.

## Consequences

- With `mmate debug on`, dumps hold replies and Claude's own requests too, and a translated request twice. 200 are
  kept (30 before), so that a session can be rebuilt from its start.
- A session of Codex on a Responses provider, or of a harness that names no session, cannot be replayed.
- A Claude session's earlier thinking is replayed as it was. The
  [prefix check](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks) could refuse
  it, since a provider adds to the system prompt, but Sonnet 5.6 accepted it on the Claude plan (2026-12-23), with the
  identity line mmate puts first and with a line appended.
