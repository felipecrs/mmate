---
title: Plan on Claude, write code with your model
description: Use Claude Code's opusplan so Claude Opus plans and one of your models does the typing.
sidebar:
  order: 3
---

Claude Code's [`opusplan`](https://code.claude.com/docs/en/model-config#opusplan-model-setting) model
plans on Opus and does the rest on Sonnet. Map `sonnet` to one of your models, and Claude Opus plans
while your model reads, edits and runs commands:

```jsonc
{
  "providers": {
    "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } }
  },
  "models": {
    "big": { "provider": "openrouter", "id": "z-ai/glm-5", "context": 200000 }
  },
  "harnesses": {
    "claude": { "models": { "sonnet": "big" }, "autoMode": "big" }
  }
}
```

Then, in a new session:

```sh
mmate claude --model opusplan
```

Or type `/model opusplan` in a running one. Turn on plan mode (Shift+Tab), ask for the plan and
approve it: Opus writes the plan, and `big` carries it out with the whole conversation. Plan mode again
brings Opus back.

## What to expect

- **Planning uses your Claude plan; the Sonnet work uses your provider.** What Claude Code asks Haiku
  for still goes to Claude unless you map `haiku` too. `mmate status` and
  [the band](/harnesses/claude-code/#the-band) show which model answered.
- **All Sonnet work moves**, not only `opusplan`'s: `/model sonnet` and the subagents that run on
  Sonnet go to `big` too.
- **The session compacts to fit `big`**, in plan mode too
  ([context window](/harnesses/claude-code/#context-window)).
- **Set [`autoMode`](/guides/auto-mode/)** if you approve plans into Auto mode. Without it, commands
  that need a check are refused while your model works.
- **Claude Code's `/cost`** counts your model's tokens at Sonnet's price.

## What going back and forth costs

A prompt cache belongs to one model. After a short stretch on your model Opus still found its cache:
the second planning request read 8,136 tokens and wrote 1,841. After a long stretch
the API no longer finds the conversation in Opus's cache, and Opus writes it again at the write price
([measured on a smaller model](/guides/stuck/#what-a-switch-costs)). Plan the next large step in a new
session when the old conversation is not needed.

## Tried with

Claude Code 2.1.355 on Windows, a Claude plan login for Opus 5.6 and a stand-in `messages` provider as
the `sonnet` model, over the Agent SDK's control protocol: two rounds of plan, approve and run. Not
tried: the interactive terminal, a real provider.
