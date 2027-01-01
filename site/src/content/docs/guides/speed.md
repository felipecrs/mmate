---
title: A slow model
description: What makes a model wait less without changing what it answers, what only looks like speed, and how to measure each.
sidebar:
  order: 4
---

A model that feels slow is often waiting, not working: for a host to take the request, or for a slow host to
write its answer. mmate can take some of that waiting away. It cannot make a model write faster, and it never
makes it write less. Anything that does is a trade you choose ([below](#what-changes-the-answer)).

## What mmate does for you

- `ttfbMs` in the audit log counts to the first token of the answer, and so do the speeds `mmate status` and the
  dashboard show (output tokens over the time after the first token). It used to count to the first byte, and
  OpenRouter sends comments while it waits for a host, which looked like the answer starting. A model that
  does not stream its reasoning reads faster than it is: its thinking counts as tokens but not as time.
- When the router in front of a chat model says which host served a request (OpenRouter does), the audit line
  has `host`, and `mmate status` prints a line under the model:
  `served by BaseTen (24 req, 524 tok/s), ...`. A Responses provider names none.
- For a request mmate translates to another API, [`timeoutSeconds`](/models/custom/) counts to the
  first token of the reply and not only to the headers, and a reply that is not streamed has the same time for
  all of it. A request that never starts ends as a 504, and an error or a clean end that comes before the first
  token ends the request at once. All are error statuses, so a [`fallback`](/guides/fallback/) takes over.
  OpenRouter answers a stream at once, so the limit never fired on it before. It stays at 300 seconds. A model
  that thinks for more than that without streaming its reasoning needs a larger `timeoutSeconds`. A Messages
  provider, and what Codex sends a Responses provider, are not translated: only their headers, and the body of
  an error, are timed.

## Pick the host

One model on OpenRouter has many hosts, and they differ more than anything else measured here. Twenty hosts
answered 988 requests of 180 whole Claude Code tasks on GLM-5.3, and 179 of the tasks were done. Each host's
median, for the hosts with the most requests:

| Host | Precision it lists | Requests | First token | Tokens per second |
|---|---|---|---|---|
| BaseTen | fp8 on its `fast` tier, fp4 | 214 | 597 ms | 496 |
| Tenstorrent | fp8 | 401 | 606 ms | 284 |
| Cohere | nvfp4 | 49 | 801 ms | 215 |
| Wafer | fp4 | 38 | 668 ms | 164 |
| Decart | fp4 | 54 | 792 ms | 143 |
| Alibaba | not stated | 71 | 1,317 ms | 117 |
| Nex AGI | fp8 | 12 | 1,732 ms | 80 |

The precisions and the prices below are from OpenRouter's list of the model's endpoints on 2026-12-13, not from
the runs. The model's maker serves GLM-5.3 at fp8, and many hosts serve a smaller fp4 copy for less money.
OpenRouter's default routing weighs price, speed and errors from the last few minutes, so it favours the cheap ones.

Two settings, each against the default, in three rounds taken in turn (each run has its own session id, so
its own draw of a host; 18 whole tasks per setting):

| Setting | Tasks done | Task seconds (median, mean) | Seconds per 1,000 output tokens (rounds) | Tokens per second | First token | Hosts (requests) |
|---|---|---|---|---|---|---|
| Default routing | 17 | 14.5, 20.6 | 11.1 (11.9, 10.7, 11.0) | 164 | 894 ms | Cohere 22, Decart 14, InferenceNet 12, Wafer 12 and 7 more |
| `quantizations: ["fp8"]` | 18 | 8.7, 8.9 | 7.5 (7.8, 7.0, 7.8) | 286 | 548 ms | Tenstorrent 101, Sail Research 5 |
| `order: ["baseten/fast", "tenstorrent/fp8"]` | 18 | 7.4, 11.0 | 3.2 (2.3, 5.7, 5.9) | 467 | 522 ms | BaseTen 82, Tenstorrent 20 |

The task not done was the model editing a test file, not a slow answer. The mean of `order` is high because
the model wrote 2,833 tokens a task in those rounds against 966 with fp8 and 1,713 by default: GLM-5.3's
output swings from run to run, so compare the seconds per 1,000 tokens and the medians.

Asking for the maker's precision keeps the model the one you chose, and it was faster in each round:

```jsonc
{
  "providers": {
    "openrouter": {
      "api": "chat",
      "baseUrl": "https://openrouter.ai/api/v1",
      "auth": { "credential": "openrouter" },
      "models": {
        "z-ai/glm-5.3": { "body": { "provider": { "quantizations": ["fp8"] } } }
      }
    }
  }
}
```

Naming BaseTen's `fast` tier first was faster again, in every round, and costs more: list prices that day were
$6.6 per million output tokens for it, $2.5 for Tenstorrent, and $1.3 to $1.8 for the cheap fp4 hosts. Prices
and hosts change; check the model's page on OpenRouter. The names are OpenRouter's endpoint slugs. A model
named in `order` is tried in that order, and 20 of 102 requests moved on to Tenstorrent.

- fp8 is not a promise of speed: Nex AGI is fp8 and the slowest host measured.
- A fixed sticky key (`"body": { "session_id": "..." }`) keeps every request on the host it first drew for as
  long as you use it (OpenRouter ends a sticky session after an idle hour). It landed on a fast host in one
  test, and a slow one would keep you.

## What did not help

- `:nitro` on the model id sends every request to the throughput leader. For GLM-5.3 that was Alibaba, the
  second slowest host measured (117 tokens per second), and one first token took 12 seconds.
- `sessionHeaders: ["x-session-id"]` carries the session's id to OpenRouter, which then keeps each session on
  one host from the start. It cost nothing and changed no speed (11.1 seconds per 1,000 tokens by default
  against 10.1 with it): the cache already served 89% to 98% of the input from a session's second request on, in
  every set of runs.
- Claude Code's first system line, `x-anthropic-billing-header: ...`, carries a hash of the session's first
  message, so it differs in every conversation. Taking it out of chat requests would let a host cache the system
  prompt across sessions. On GLM-5.3 the line cost about 770 of 12,700 prompt tokens of cache on a session's
  first request (8,832 cached against 9,600), and no time difference could be told from the host's. That is too
  little to change the prompt for, so mmate sends it.

## What changes the answer

These make a model faster by making it do less. They are yours to choose, and mmate does not turn any on:

- Lower reasoning effort. GLM-5.3 always reasons and defaults to its highest level.
  [Lowering it](/guides/steering-a-model/#a-model-that-thinks-a-lot-lower-its-effort) halved the mean time of
  six easy tasks. A model that thinks less may solve a harder task worse; that was not measured.
- A faster model in Claude Code's haiku slot, which it uses for small jobs.
- Shorter answers, a smaller prompt, less history. A `max_tokens` cap, dropped tools or a trimmed
  conversation all change what the model sees or may say. mmate leaves them alone.

## Measure your own

Each run is a whole task through the real Claude Code ([bench/tasks](https://github.com/felipecrs/mmate/tree/master/bench/tasks)).
From a checkout, with the OpenRouter key stored (`mmate auth add openrouter`), node and Claude Code on the `PATH`:

```powershell
$env:BENCH_MODEL = "openrouter/z-ai/glm-5.3"
$env:BENCH_REPEATS = "2"
$env:BENCH_VARIANT = "fp8"
$env:BENCH_PROVIDER = '{"body":{"provider":{"quantizations":["fp8"]}}}'
mise run bench-tasks
```

The report ends with a table of the hosts that answered (first token, speed, cache share) and the seconds per
1,000 output tokens. Each record keeps the setting it was made with.

- Compare seconds per 1,000 output tokens and the host table, and the medians more than the means.
- OpenRouter keeps a conversation on the host it first drew, keyed by its first messages, so two runs of one
  task replay one draw for an hour. The bench gives every run its own session id; keep that when you compare.
- Run each setting in turn with the others, over more than one round. The host mix moves within the hour.
- Twelve easy tasks say nothing about a hard one.
