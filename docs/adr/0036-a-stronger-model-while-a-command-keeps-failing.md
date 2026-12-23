# ADR 0036: A stronger model while a command keeps failing

Status: accepted, off by default. Tried with Claude Code 2.1.355 on Windows through `mmate claude`, on a private port and config with a Claude plan login (2026-12-23), Haiku 5.5 to Sonnet 5.6, with a command scripted to fail. **Not shown: that the stronger model gets a session unstuck.** Not tried: Claude Desktop, VS Code, macOS, an interactive session.

## Context

An agent can repeat a failing command. A stronger model might get past it, but running every request
on it costs more, so `stuck` switches only while the command keeps failing.

## Evidence

**The router cannot read the conversation from a request.** With
[Message Threads](https://platform.claude.com/docs/en/build-with-claude/message-threads) a follow-up
holds only the new tool results. The command they belong to is in an earlier reply, so the router reads
replies as they stream.

**A thread cannot change model.** Anthropic refuses a `continue` request whose model differs from the
thread's (`thread_fingerprint_mismatch`). Answering it 404 `thread_not_found` makes Claude Code send
the whole conversation as a new thread, without an error on screen, and the router answers that itself,
so no request is spent. Seen in both directions on the real login.

**The cost of a switch** (tokens of the real replies, prompt of about 11,000):

| Request | Read from cache | Written to cache |
|---|---|---|
| First on Sonnet | 2,709 | 8,190 |
| Back on Haiku after 3 requests | 10,763 | 452 |
| Back on Haiku after 8 requests | 5,410 | 6,652 |

The way back is cheap only while Haiku's cache is within the 20 blocks the API looks back. A
3-request escalation from Sonnet to Opus at 100,000 tokens works out to about $0.85 more at list price,
against about $0.02 for one Sonnet request (modeled, not measured).

**Telling requests apart.** Claude Code sends `x-claude-code-request-class` (`main`, `subagent`,
`workflow`, `compaction`, `auxiliary`) and, for subagents, `x-claude-code-agent-id`
([gateway hint headers](https://code.claude.com/docs/en/llm-gateway-protocol#gateway-hint-headers)).
Against a stand-in, 2.1.355 sent `compaction` for `/compact` and `auxiliary` for prompt suggestions,
both with the whole conversation and no thread.

## Decision

- `harnesses.claude.stuck` names the model, with `after` (3) and `turns` (3). Off unless set.
- Stuck is the same command, word for word, failing with `Exit code` `after` times with no success
  between. Refused and interrupted calls do not count. Each subagent counts apart; `auxiliary` and
  `compaction` requests neither count nor move. Only a result since the last reply switches models, so
  a history sent again does not act on old failures.
- A Claude `model` that `harnesses.claude.models` sends to another model is refused, and a session the
  map already sends to `model` is left alone.
- A model of the user's is reached with `router/switch.rs`
  ([ADR 0033](0033-carry-on-at-the-usage-limit.md)). A Claude model is renamed after the 404 above and
  goes on as any request for it would, its usage limit included. Either way it is decided once per
  request, so a `fallback` list or `onUsageLimit` does not decide it again.
- `turns` counts requests sent, answered or not: a stronger model that cannot answer (a wrong id, a
  refused setting) must not hold the session.
- State is in memory. A thread the router does not know is asked for again, so a restart costs each
  open session one resend. The count is rebuilt from the conversation that comes back.
- A session that may no longer move (`native`, a usage limit on the stronger model, `stuck` taken out
  of the config) still has a thread of the stronger model's asked for again, as long as the router
  remembers it. After a restart it does not, and Anthropic would refuse that thread.
- The band, `mmate status` and the audit line (`stuck`) say when it happened, and the reply of a moved
  request carries `x-mmate-model`.
- A usage limit ([ADR 0033](0033-carry-on-at-the-usage-limit.md)) met on the stronger Claude model is
  recorded against that model, not the session's. An account-wide limit (`five_hour`, `seven_day`)
  covers every Claude model, the session's included. A model at its limit is not asked again until the
  reset.

## Considered

- **Keep the state on disk.** Asking again for an unknown thread covers the restart with no file, and
  also covers a session the router never saw.
- **Count commands that look alike** (same program, same error). No data says what alike should mean,
  and a wrong match spends money.
- **Change the reasoning effort instead of the model.** `effort` is fixed per thread like the model,
  and was not measured.

## Consequences

- Each switch writes a prompt cache. The guide says what it costs.
- From a model of the user's to a Claude model, Anthropic can refuse the first request for that model's
  thinking blocks ([ADR 0033](0033-carry-on-at-the-usage-limit.md) saw this on the way back from a
  usage limit). It uses one of the `turns`. Not tried with this feature.
- Claude Code counts the other model's tokens under the session's model, so `/cost` reads low.
- mmate cannot rank models: a session on a stronger model than `model` is moved down to it.
- Keep it only if a measure shows it unsticks sessions; remove it otherwise.
