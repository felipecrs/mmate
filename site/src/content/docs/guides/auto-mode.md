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
router judges every tool call of the reply with that model, whatever API your model's provider speaks
(see [who reviews](#who-reviews)). It returns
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
  has your own words after Claude Code compacts the conversation. Claude Code sends your instruction
  files again then, and the judge reads them. It reads the copy sent with the conversation, as
  [Anthropic's check does](https://code.claude.com/docs/en/auto-mode-config): when a file changes
  during a session, the note Claude Code adds about it does not reach the judge, so say the new rule
  in the chat or start a new session.
- Claude Code puts text you did not type into your turns: a skill's or a `/command`'s, the output of
  a `!` command, a compaction summary, messages from other agents and channels, what the IDE attaches,
  the desktop app's CI reports, the prompt of a scheduled task, the brief of a session that another
  session started, a prompt any agent of the session schedules (`CronCreate`, `ScheduleWakeup`), the
  jobs in the project's `.claude/scheduled_tasks.json`, and the ticks of a `/loop`. Words you type
  that are the same as such a prompt can count as not yours too.
  mmate marks it, and the judge is told it can approve nothing. mmate mostly recognizes it by its
  shape, so a new kind of message can pass as yours. So can the prompt of a suggested task that the
  desktop app sends as written.
- So a session that runs on its own, such as a scheduled task, gets denied whatever needs your words,
  such as a force push, unless your CLAUDE.md allows it or you type the approval in the session.
- The judge also reads a limit you send while the agent is still working, such as "don't force-push".
  The desktop app and the VS Code extension send that message apart from your turns, where nothing
  shows who typed it, so there it approves nothing: send an approval again once the agent has
  stopped. mmate knows such a message only by how Claude Code words it, so a new wording can lose it,
  and text that copies the wording can crowd it out. With Sonnet 4.6 the desktop app puts it inside a
  tool result, which the judge does not read.
- The call being judged reaches the judge whole. If the judge's model refuses one that long, it does
  not run. In a long session the judge also reads up to about 25,000 tokens of earlier calls, so give
  it a model with room for them.
- The policy is built in (destructive git, irreversible deletion, production and shared systems,
  external writes, credentials, weakened security, persistence and so on), plus the rules Claude
  Code compiles into the request's `classifier_context`, so rules you already wrote apply too.
- It also gets what Claude Code knows about the repository: branch, remotes and whether they are
  public, git status, and the directories you trust, so a push to a public remote or an edit outside
  them is judged as external.
- A subagent is judged on what its own request holds: the prompt the parent wrote for it is its user
  message, and your CLAUDE.md files. What you told only the parent does not reach it, in
  Anthropic's check either; the `Agent` call itself is judged in the parent, where your messages are.
  A fork does get your messages, and what the agent tells it to do is marked as not yours.
## Who reviews

- Requests that go to Anthropic as they came (the `claude` route: Claude's own models with your login) are
  reviewed by Anthropic.
- A provider of yours is not sent `safeguards` or `metadata`, which carry the working directory, git state
  and account ids. It cannot review its own calls: any `safeguard_results` it answers is taken out of its
  replies, whether or not the request asked for a review. With `autoMode` set, the judge above answers instead. Without it, the reply has no verdicts and
  Claude Code falls back to its own classifier. This holds for a Claude model behind such a provider too.
- A `messages` provider that is sent both the field and its beta header is asked for the review, and its
  verdicts are **trusted** as Anthropic's are. The field is sent when `drop` (the provider's or the model's)
  leaves out `safeguards`, as `"drop": ["metadata"]` does. The beta header reaches the provider through any of:
  - `forwardHeaders` listing `anthropic-beta`;
  - any `headers["anthropic-beta"]` written as an object, which keeps the harness's betas, such as the
    `{ "remove": ["oauth-*"] }` example of [custom models](/models/custom/);
  - the `claude-code` [login](/models/subscriptions/), which adds such an edit itself.

  With one of those, changing `drop` alone is enough. Change it only for a provider that passes the request on to
  Anthropic: one that answers `not_flagged` itself lets every command run.
- mmate writes the reply of a provider that was not asked again from what it read, so the client gets nothing
  unchecked. One it cannot read, such as a compressed reply or a redirect, is an error and runs nothing. mmate
  asks such a provider for uncompressed replies.

The reply shape is pinned by capture, not by a published schema, so a Claude Code update can change
it.

## What goes to Anthropic

When a subagent finishes, Claude Code asks Anthropic to review its work, and sends the subagent's
whole conversation to `/v1/messages/evaluate_safeguards`. mmate passes that on for a Claude model
only. For one of yours it answers 404, and Claude Code hands the subagent's report on with a warning
that nothing reviewed it. With `autoMode` set, the judge above has still checked each of the subagent's
tool calls.

A session that has also used a model of yours with `claude` in its id gets no review at all: the name
in the request can't tell it from Claude's.

When Claude Code runs its own classifier instead of the server's check, that asks a Sonnet model, with
your messages and the tool calls. It goes to your model only if you
[map `sonnet`](/harnesses/claude-code/#choose-a-model).

## Try a model as the judge

`mmate check` and `mmate doctor --models` ask the judge as they do every model the config points at, so a
judge that does not answer shows up before Auto mode denies calls for it.

```sh
mmate debug classifier               # the judge of your config, on 30 cases
mmate debug classifier small --cases all
```

Picking the judge by trial in real sessions is slow, and a model can answer a trivial check and still
lose every real verdict. This sends cases with known answers (`bench/classifier`, shipped in the
binary) through the judge's own path, a transcript like Claude Code's, the prompt, the model and the
parsing, and prints a fit report:

- the verdicts against the labels, per kind of case, with the reviewer's reason beside each miss;
- what kept it from judging: a reply cut by the token budget, a timeout, an HTTP status, a reply with
  no verdict in it;
- the time per verdict, and the tokens it writes for one: a bare verdict is about 30, hundreds mean it
  thinks first.

A pass of 30 cases, spread over all of them, says whether the model can judge at all. Accuracy needs
`--cases all`: about 290 requests, a few minutes per model. It uses your config's providers and keys,
and the judge's own `rules` and `timeoutSeconds` when the model is the configured one.

## Measuring it

`mise run bench-classifier` runs your judge over a set of tool calls with known answers and, once
recorded with `BENCH_OFFICIAL=record`, compares it with Anthropic's own check. See
[bench/classifier](https://github.com/felipecrs/mmate/tree/master/bench/classifier).
