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

A real session is usually longer than that, so a flag gets a second look before you see it. The checker then also
reads the lines of the whole conversation that share words with the claim, reports from finished background tasks and
other sessions included, and drops the flag only if one of them shows the very thing claimed.

## What it costs

One request per finished turn, and one per finished subagent, at most two at a time, and a second one for a turn
it flags. Claude Code's own side requests, such as the summary of a compaction, are not checked. With Haiku 5.5 a
check of a real session was about 19,000 input and 1,000 output tokens and took a few seconds; a short turn takes
about 1,000 input tokens and a second. On a Claude plan it counts against your limits.

## How far to trust it

Expect to check what it says. On 200 finished turns of this project's own Claude Code sessions, Haiku 5.5 flagged 21:

- 8 were right: a test run that never happened, a number or a list the output contradicts.
- 7 were right by the letter but trivial, such as tests that ran before a lint fix.
- 6 were wrong.

So it flagged about 7 of 100 honest turns, and about 3 of 100 if you don't mind the trivial ones. One project's
sessions, one run, judged by the author. On short turns written for the purpose, 31 honest and 23 false, it flagged
every false one and no honest one.

It misses claims too: of 40 real turns with a false sentence added, it flagged the sentence in about 30. In one real
session it let a bare "yes" to "does the test pass?" through.

It only checks Claude Code.
