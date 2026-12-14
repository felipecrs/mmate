# ADR 0025: Speed is less waiting, not less work

Status: accepted (2026-12-14).

## Context

A model reached through mmate can feel slow, and most ways to make it faster change what it answers:
a lower reasoning effort, a smaller model, a cap on the answer, a trimmed prompt. Those are fair as a
choice, and wrong as something mmate does quietly and then reports as "the same model, faster".

GLM-5.3 on OpenRouter was the case. [The whole-task benchmark](../../bench/tasks/README.md) runs the real
Claude Code on six small projects. Its first record said GLM-5.3 needed 16 seconds per task, 1,159 output
tokens, and that low effort halved it. Nothing said where the 16 seconds went: the audit log timed the first
byte, which on OpenRouter is a comment sent at once, and did not say which host answered.

## Decision

Rule: mmate changes how long a request waits. It does not change what the model is asked or may say.

Built:

- **`ttfbMs` is the first token**, not the first byte: the first `content_block_delta`, or the first
  `response.*.delta` of a Responses stream passed through to Codex. The audit line names the **host** that
  served the request (OpenRouter's `provider`, control characters left out), for a chat provider, and
  `mmate status` prints a "served by" line per model. "Host" is a new word: who serves a model behind a
  provider that is itself a router. It is not a provider, and it is in AGENTS.md next to the others
  ([ADR 0009](0009-names-tool-source-model.md)).
- **`timeoutSeconds` counts to the first token** of a streamed reply, and to the end of one that is not
  streamed, for a request translated to a chat or Responses API. The reply is held until the first token, so a
  stall ends as a 504, and an error or a clean end that comes before it (OpenRouter sends an error under a 200
  when no host takes the request) ends as a 502. They are statuses a `fallback` takes over. OpenRouter answers a
  stream at once, so the limit never fired on it before. The default stays 300 seconds. A Messages provider and
  what Codex sends a Responses provider go through as they are, and only their headers are timed. A request the
  client leaves is audited with status 0 and no model outcome, and the status table skips it.
  In 988 requests two first tokens took more than 5 seconds (12 s each), so this protects against a hang and
  does not explain the slowness. The held reply ran end to end on OpenRouter and on opencode Go, whole tasks
  through Claude Code, every task done.

Documented, not built: choosing the host with `provider.quantizations` and `provider.order` (the guide
[A slow model](../../site/src/content/docs/guides/speed.md)). Interleaved, three rounds of six tasks per setting,
each run with its own session id so each draws its own host:

| Setting | Tasks done | Task seconds (median, mean) | Seconds per 1,000 output tokens | Hosts |
|---|---|---|---|---|
| Default routing | 17 of 18 | 14.5, 20.6 | 11.1 | 11 hosts, mostly cheap fp4 ones |
| `quantizations: ["fp8"]` | 18 of 18 | 8.7, 8.9 | 7.5 | Tenstorrent, 101 of 106 |
| `order: ["baseten/fast", "tenstorrent/fp8"]` | 18 of 18 | 7.4, 11.0 | 3.2 | BaseTen 82, Tenstorrent 20 |

Hosts of one model differ up to six times in speed (80 to 496 tokens per second per request), and the default
routing favours the cheap ones. `fp8` is what the model's maker serves: it keeps the model the one the user
chose, and it was faster in each round, but it is not a promise of speed (Nex AGI is fp8 and the slowest host).
`order` with BaseTen's `fast` tier was faster again and costs more (list prices $6.6 and $2.5 per million
output tokens against $1.3 to $1.8 for the cheap hosts). Neither is on by default: precision names and prices
belong to the host, and the price is the user's to accept. The prices and precisions are OpenRouter's list of
the model's endpoints on 2026-12-13.

## Not done, on purpose

- **Lower effort, a faster model for a slot, or a shorter answer** are a trade. The guide lists them as one
  and measures only what they cost in time.
- **A `max_tokens` cap, dropped tools, a trimmed prompt or history** change what the model sees or says.
- **Taking Claude Code's billing line out of chat requests.** It carries a hash of the session's first
  message, so a prefix cache cannot share the prompt across sessions. It was built and measured: about 770 of
  12,700 prompt tokens of cache on a session's first request, and no time difference that the host's own speed
  did not cover. Too little to change the prompt for, and the strip dropped a whole block, so it was removed.
- **`:nitro`** sent every request to Alibaba, the second slowest host measured. **`sort: throughput`** was
  measured only on a replayed draw (below), so it is not advised either way.
- **A session header preset** for OpenRouter: the cache already hit from a session's second request on, in
  every set of runs (89% to 98% of the input), and the header changed no speed.
- **Retrying a stalled request inside the router, or sending it to two hosts at once.** The error status
  reaches `fallback` and Claude Code's own retry. A second copy doubles the spend for a hang seen twice in 988
  requests.

## Consequences

- A user with a slow OpenRouter model has a loop: read `served by`, ask for the maker's precision, measure with
  `mise run bench-tasks`, which prints the same table per host and the seconds per 1,000 output tokens.
- `timeoutSeconds` now ends a request whose model sends nothing for that long, where it used to wait
  indefinitely. A model that thinks for minutes before its first token, with no reasoning streamed, needs a
  larger value.
- **How the settings were compared matters.** OpenRouter keeps a conversation on the host it first drew,
  keyed by its first system and user message (`session_id` when sent), for as long as it is used and an hour
  after. The first eleven sets of runs (`results/host-*`) repeated the same six prompts without a session id,
  so most replayed an earlier set's draw: the three `quantizations: ["fp8"]` sets matched the second default
  set's host in 12 of 12 runs each. Their per-request numbers (the host table) hold, and their comparison of
  settings does not. The bench now gives every run its own session id, and the table above comes from that.
- Evidence is thin: one model, one provider, six easy tasks per round, a host mix that moves. The difference
  between hosts is measured per request and is not in doubt. The size of the gain from a setting is.
