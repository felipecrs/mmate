---
title: Replay a session on another model
description: Ask another model the saved requests of a session and compare the next step it would take, and what that comparison cannot tell you.
sidebar:
  order: 6
---

`mmate debug replay` takes each step of a saved session, asks another model what it would do next from
the same history, and sets its answer beside what was done. It helps you look before you move work to a
cheaper model. It does not tell you that the cheaper model is good enough.

## Run it

```sh
mmate debug on                 # before the session starts
# work as usual
mmate debug replay --model fast --model big --judge big
mmate debug off
mmate debug clear              # deletes the saved conversations
```

- `--model` is one of your models; repeat it. Add the model that answered the session, too: how often it
  agrees with itself is what the other models' numbers are measured against.
- `--judge` names a model that compares each step that differs. It is not told which answer was taken, and
  is asked twice with the two swapped. When the two verdicts disagree, the step counts as `unsure`.
- `--session` takes a session id or enough of its first letters to name one. The default is the newest saved one. `--steps` (20)
  limits how many steps are replayed.

The requests are real: one per step and model, plus two to the judge for each step that differs. They are
billed, or count against your plan. To try a Claude model on your Claude plan, give it a provider:

```jsonc partial
{
  "providers": { "claude": { "api": "messages", "baseUrl": "https://api.anthropic.com", "auth": { "credential": "claude-code" } } },
  "models": { "haiku-plan": { "provider": "claude", "id": "claude-haiku-5-5" } }
}
```

Replaying sends the whole saved conversation, the code in it included, to each model you name and to the
judge.

## Read the output

```text
 1. claude-sonnet-5-6: Bash git ls-files && cat README.md
    haiku-plan: differs: Bash ls -R . | head && cat README.md
      judge: AsGood. Both list the files and read the README.
```

The table at the end has a row per model. `same`, `close`, `part`, `differs` and `words` compare the tool
calls literally: the same calls, the same files or commands with other arguments, fewer of the calls made
at once, something else, or text on both sides. The next columns count the judge's verdicts. Then come the
errors, the input, cached and output tokens, the time, and the price at list rates. A model with errors
counts only the steps it answered. `-` means the audit log does not say what a step took, or a model has no
list price. A step a model's API cannot take counts as an error, and what was left out of the others is named
under the table.

The judge reads a digest: long arguments and outputs are cut in the middle, and it is told how much.

## What it cannot tell you

- **Whether the model would finish the task.** Every step starts from the history of the model that
  answered, so a model never builds on its own mistakes.
- **How often it is right.** One session is a handful of steps, and a model answers differently from run
  to run.
- **Whether a different call is worse.** Two shell commands that do the same rarely match letter for
  letter. The judge is a model with tastes of its own: read its reasons.
- **What it would cost or how fast it would feel.** The price is list price, with cache writes counted as
  plain input, and a replay does not hit the cache the way a session does. The time is that of one
  request at a time.
- **What it would make of its own reasoning.** It gets the other model's history: a Claude model cannot
  read another's thinking, and a routed model's thinking is left out.

## What can be replayed

- Claude Code sessions, on Claude's models or yours. A request that was translated for a provider is saved
  as Claude Code sent it, too.
- Requests that offer no tools are not steps, and neither are Claude Code's prompt suggestions.
- Web search and the other tools Anthropic runs are not offered to the replayed model: replaying runs nothing.
- Not Copilot CLI, `agy` or VS Code requests, which name no session, nor Codex on a `responses` provider, which
  are not saved.
- Claude Code may keep a conversation on Anthropic's side and send only what is new. mmate rebuilds it
  from the saved replies, so turn debugging on before the session starts. The last 200 requests are kept,
  side requests and other sessions' included: a longer session replays only the steps whose whole
  conversation is still saved, and says how many are not.
