---
title: Carry on at Claude's usage limit
description: When your Claude plan's usage limit is reached, let Claude Code go on with another model until the limit resets.
sidebar:
  order: 2
---

Claude Code stops when your plan's usage limit is reached ("You've hit your limit · resets 7:26pm").
Name a model in `onUsageLimit` and the session goes on with it instead, then returns to Claude when
the limit resets:

```jsonc
{
  "providers": {
    "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } }
  },
  "models": {
    "big": { "provider": "openrouter", "id": "z-ai/glm-5" }
  },
  "harnesses": {
    "claude": { "onUsageLimit": "big", "autoMode": "big" }
  }
}
```

It is off unless you set it, and no request moves until Anthropic refuses one. A model under 400,000
tokens does make sessions compact sooner from the start ([below](#choose-the-model)).

In Auto mode, set [`autoMode`](/guides/auto-mode/) too. Anthropic cannot check another model's tool
calls, so without it the calls that need a check are refused while the limit lasts, as in any session
on your own model. It works with a `chat`, `responses` or `gemini` provider.

## What happens

1. A request for one of Claude's models gets a 429 that says the plan's limit is reached.
2. The router sends it to `onUsageLimit` instead, with the whole conversation. The model's
   [`fallback`](/guides/fallback/) list applies.
3. Every later request for Claude's models from that login goes there until the reset time
   Anthropic gave. A session on another account or an API key is not affected.
4. After the reset, the next request goes to Claude, with what the other model did.

A limit on one family, such as the weekly Opus or Fable limit, moves only that family's requests.
A session on [`native`](/harnesses/claude-code/#mode-on-native-or-off) is never moved.

## How you can tell

- [The band](/harnesses/claude-code/#the-band) shows `claude-opus-5-6 → big` and a line with the
  time Claude is tried again, and a toast says so when the session moves and when it comes back.
- `mmate status` says which model answers and for how long, once a session has moved.
- `mmate logs` shows the refused request and the ones the other model answered, whose replies carry
  `x-mmate-model`.

## Choose the model

- **Give it a large `context`.** Sessions compact early enough to fit it: one with a smaller window
  than 400,000 tokens makes sessions compact sooner, limit or not. Claude Code does not compact
  below 100,000 tokens, so a smaller model cannot take over a long session, and `mmate doctor` says so.
- **It needs tools.** It runs the same agent: it reads and edits your files.
- **A PDF in the conversation needs a model that reads files.** `chat`, `responses` and `gemini` providers get
  it as one; a provider that refuses it is [sent a note instead](/reference/translation/).
- **It gets your conversation.** Set it only to a provider you would send your code to.

## What it does not do

- With [usage credits](https://support.claude.com/en/articles/12429409-manage-usage-credits-for-paid-claude-plans)
  on, Claude answers past the limit at API prices, so nothing moves.
- It reads the reset time from headers that Anthropic does not document. If they change, you see
  Claude's own limit message again.
- Coming back costs up to two refused requests and sends Claude the conversation again, so its prompt
  cache has to be written again.
- A limit lifted early (an upgrade of your plan) is noticed at the reset, or when the router restarts.
- Claude Code counts the other model's tokens under the Claude model's name.
