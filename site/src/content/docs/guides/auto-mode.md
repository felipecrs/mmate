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
{ "harnesses": { "claude": { "autoMode": "custom/fast" } } }
```

`autoMode` is a model, or `{ "model": "custom/fast", "rules": "...", "timeoutSeconds": 30 }` with
extra policy text and a time limit per check.

When a request carries the `safeguards` field (the `dangerous-tool-use-2026-09-03` beta), the
router judges every tool call of the reply with that model. It returns
`safeguard_results` in the final `message_delta` (top-level for non-streaming), so Claude Code takes
the verdicts as the server's own and stops falling back to its own classifier requests.

- The verdict vocabulary has no "ask". Allow maps to `not_flagged`. Deny and ask map to `flagged`,
  which Claude Code denies and shows the reason for. A classifier failure maps to `unavailable`,
  which denies the call as unreviewed.
- The policy is built in (destructive git, irreversible deletion, production and shared systems,
  external writes, credentials, weakened security, persistence and so on), plus the rules Claude
  Code compiles into the request's `classifier_context`, so rules you already wrote apply too.
- The `safeguards` and `metadata` fields are never sent to an upstream. They carry the working
  directory, git state and account ids.
- For requests that go to Anthropic unchanged (the `claude` route, or a Claude model), Anthropic's
  own review applies.

The reply shape is pinned by capture, not by a published schema, so a Claude Code update can change
it.
