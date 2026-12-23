---
title: Claim check
description: A second model reads what Claude Code ran and flags a reply that claims more, such as "tests pass" when no test ran.
sidebar:
  order: 7
---

A coding agent can end a turn with "tests pass" when no test ran, or "fixed" when no edit was made. With
`harnesses.claude.claimCheck` set, a second model reads what ran and flags that gap. It is off by default.

```jsonc partial
{ "harnesses": { "claude": { "claimCheck": "fast" } } }
```

Nothing is checked in [`native` mode](/harnesses/claude-code/#mode-on-native-or-off), set for the session or for
everything, so the conversation doesn't go to the checker.

`claimCheck` is a model, or `{ "model": "fast", "rules": "...", "timeoutSeconds": 30 }` with extra
policy text and a time limit per check. It needs the audit log: with `"auditLog": ""` nothing is checked.

## What you see

The band shows the newest flag of the session, and how many there are. `mmate status` lists them:

```text
FLAG 5s ago unbacked claim: "tests: passed" (The agent edited calc.py but no call ran any test.)
```

A flag is a reason to look, and it can be wrong. Nothing is blocked, and the agent is not told. The check runs
after the reply has reached you, so it adds no wait to the turn. When the check itself fails, `mmate status`
says so, and `mmate debug on` logs why in `debug.log`.

## What it reads

The checker gets your messages, every tool call with what it returned, and the final reply. It does not get
the agent's other prose, which is what it is checking. A long result keeps its first 300 and last 900
characters, and a long conversation is cut to the first request, the one being answered and the newest 40,000
characters of calls and results.

That goes to the provider of the checker model, for every turn, whichever model answered the turn, Claude
included. Pick a model whose provider may see your code. [Security model](/concepts/security/) lists what is
kept on disk.

## What it costs

One request per finished turn, and one per finished subagent, at most two at a time. Claude Code's own side
requests, such as the summary of a compaction, are not checked. With Haiku 5.5 a check was about 700 to 1,100
input and 100 to 150 output tokens, and took about a second. On a Claude plan it counts against your limits.

## How far to trust it

On 31 honest and 23 false turns written for the purpose, Haiku 5.5 flagged every false one and no honest one.
Those turns are short and hand-written. Real sessions are longer and messier, and the number that matters,
how often it flags an honest turn there, has not been measured. It misses claims too: in a real session it let
a bare "yes" to "does the test pass?" through.

It only checks Claude Code.
