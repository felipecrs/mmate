---
title: A stronger model when a command keeps failing
description: Send the next requests of a Claude Code session to a stronger model after the same command fails several times, and what each switch costs.
sidebar:
  order: 2
---

An agent can run the same failing command again and again. `stuck` hands the next few requests to a
stronger model, then goes back:

```jsonc
{
  "harnesses": {
    "claude": {
      "stuck": { "model": "claude-opus-5-6", "after": 3, "turns": 3 }
    }
  }
}
```

It is off unless you set it. Tests show that the switch happens; **none shows that it gets a session
unstuck**. Each switch costs money, so keep it only if it helps on your own work.

`model` is a Claude model id, or one of your models. A Claude id that your
[`models`](/harnesses/claude-code/#choose-a-model) map sends elsewhere is refused. `after` and `turns` are both 3
unless you set them.

## What counts as stuck

- The same shell command, word for word, exits with an error `after` times without a success between.
- A call you refused or interrupted does not count.
- A command whose failure is hidden does not count: `cargo test | tail` exits 0.
- Each subagent counts on its own.

The next `turns` requests then go to the stronger model. The ones it fails to answer count too, so a
model that cannot answer never holds the session. It goes back sooner when the command succeeds.
Claude Code's side requests (titles, prompt suggestions, the Auto mode check, compaction) are not moved
and do not count.

## What a switch costs

A prompt cache belongs to one model, so the stronger model has to write the conversation into its own
cache at the write price. Measured with a Claude plan login, Claude Code 2.1.355, Haiku 5.5 to
Sonnet 5.6 on a prompt of about 11,000 tokens:

| Request | Read from cache | Written to cache |
|---|---|---|
| First on the stronger model | 2,709 | 8,190 |
| Back after 3 requests | 10,763 | 452 |
| Back after 8 requests | 5,410 | 6,652 |

The extra cost of one escalation of 3 requests, at API list prices, worked out from that pattern and
not measured at these sizes (2,000 new input and 500 output tokens per request):

| Prompt size | Haiku to Sonnet | Sonnet to Opus |
|---|---|---|
| 50,000 | $0.24 | $0.43 |
| 100,000 | $0.45 | $0.85 |
| 200,000 | $0.85 | $1.68 |

For scale, one Sonnet request at 100,000 tokens is about $0.02. On a Claude plan the same tokens come
out of your usage limit. A long stay on the stronger model also makes the way back expensive, as the
last row of the first table shows.

## How you can tell

- [The band](/harnesses/claude-code/#the-band) says how many requests went to the stronger model, and
  a toast says so when the number grows.
- `mmate status` says the same.
- `mmate logs --json` marks each of those requests with `"stuck": "stronger"`.
- Claude Code's own `/cost` counts their tokens under the session's model, so it shows less than you
  spent.

## Good to know

- Name a model stronger than the ones you work on. mmate cannot tell which is stronger, so a session on
  a larger model is moved too.
- If `model` is one of yours, give it a large [`context`](/reference/configuration/), and in Auto mode
  set [`autoMode`](/guides/auto-mode/) too. `mmate doctor` says when the window is too small or
  `autoMode` is missing.
- Going from one of your models to a Claude model, Claude can refuse the first request for the thinking
  blocks your model wrote. Claude Code drops them and sends it again, which uses one of the `turns`.
- A session on [`native`](/harnesses/claude-code/#mode-on-native-or-off) is never moved.
- If `model` is a Claude model whose usage limit you have reached, its requests show Claude's limit
  message. With [`onUsageLimit`](/guides/usage-limit/) set, the request that meets the limit goes to
  that model instead, conversation and all, and mmate does not ask `model` again until the reset.
- The count is in memory. After a router restart, each open session sends its whole conversation once
  and the failures are counted from it again. Only a new failure switches models.
- It works with Claude Code only.
