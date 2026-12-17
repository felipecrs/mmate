---
title: Auto mode
description: How mmate answers Claude Code's Auto mode check for models that are not Anthropic's, and what it does not cover.
sidebar:
  order: 3
---

Claude Code's Auto mode asks a check, which runs on Anthropic's servers, to approve each tool call.
It cannot run for another endpoint, and no pass-through makes a non-Anthropic upstream review
anything. With `harnesses.claude.autoMode` set, mmate answers it from the router instead.

```jsonc partial
{ "harnesses": { "claude": { "autoMode": "fast" } } }
```

`autoMode` is a model, or `{ "model": "fast", "rules": "...", "timeoutSeconds": 30 }` with
extra policy text and a time limit per check.

When a request carries the `safeguards` field (the `dangerous-tool-use-2026-09-03` beta), the
router judges every tool call of the reply with that model. It returns
`safeguard_results` in the final `message_delta` (top-level for non-streaming), so Claude Code takes
the verdicts as the server's own and stops falling back to its own classifier requests.

- The verdict vocabulary has no "ask". Allow maps to `not_flagged`. Deny and ask map to `flagged`,
  which Claude Code denies and shows the reason for. A classifier failure maps to `unavailable`,
  which denies the call as unreviewed. The audit line of the request says why under `judge`:
  a `timeout` (raise `timeoutSeconds`), an `http` status, a reply `cut` by the token budget, or a
  reply with no verdict (`unparsable`).
- The judge may write up to 4096 tokens, so a model that thinks whatever the effort still has room
  for the verdict after its reasoning; a reply that runs out is asked again with four times as many.
  The router lowers the budget to the model's `maxOutput`. A model that thinks for thousands of tokens
  is slow as a judge: give it a larger `timeoutSeconds`, or pick one that answers at once.
- The judge reads what Anthropic's own check reads: your CLAUDE.md and AGENTS.md files (the instructions Claude Code loads), your messages and the
  agent's tool calls, not the agent's prose or the tool output (Anthropic found both hurt, and the output is where
  prompt injection comes in). The harness blocks Claude Code adds to a message (CLAUDE.md, reminders)
  are removed (your instruction files stay, so an instruction like "you may deploy to staging after the tests
  pass" counts), and the router remembers what you asked during the session in memory, so it still
  has your own words after Claude Code compacts the conversation.
- The policy is built in (destructive git, irreversible deletion, production and shared systems,
  external writes, credentials, weakened security, persistence and so on), plus the rules Claude
  Code compiles into the request's `classifier_context`, so rules you already wrote apply too.
- It also gets what Claude Code knows about the repository: branch, remotes and whether they are
  public, git status, and the directories you trust, so a push to a public remote or an edit outside
  them is judged as external.
- A subagent is judged on what its own request holds: the prompt the parent wrote for it is its user
  message, and your CLAUDE.md files. What you told only the parent does not reach it, in
  Anthropic's check either; the `Agent` call itself is judged in the parent, where your messages are.
- The `safeguards` and `metadata` fields are never sent to an upstream. They carry the working
  directory, git state and account ids.
- For requests that go to Anthropic unchanged (the `claude` route, or a Claude model), Anthropic's
  own review applies.

The reply shape is pinned by capture, not by a published schema, so a Claude Code update can change
it.

## Measuring it

`mise run bench-classifier` runs your judge over a set of tool calls with known answers and, once
recorded with `BENCH_OFFICIAL=record`, compares it with Anthropic's own check. See
[bench/classifier](https://github.com/felipecrs/mmate/tree/master/bench/classifier).
