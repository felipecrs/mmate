# ADR 0033: At Claude's usage limit, the router moves the session to the user's model

Status: accepted. Tried with Claude Code 2.1.355 on Windows through `mmate claude`, on a private port and config with a Claude plan login (2026-12-23): `claude -p` and one interactive session, the limit made by a stand-in in front of Anthropic, the named model once a `messages` provider on that login and otherwise a stand-in chat model. Not tried: a real limit, a real `chat` or `responses` provider, Claude Desktop, VS Code, macOS, subagents.

## Context

A Claude plan has a usage limit. When it is reached Claude Code stops until the reset ("You've hit
your 5-hour limit · resets 7:26am"), even with other models configured. `fallback` moves between the
user's own models and `fallbackToNative` goes from a model of theirs to Claude; nothing went from
Claude to theirs.

## Evidence

**What a limit looks like.** Anthropic documents rate limit headers for API keys only. A subscription's
replies carry `anthropic-ratelimit-unified-*`: `status` (`allowed`, `allowed_warning`, `rejected`),
`reset` (Unix seconds) and `representative-claim`, seen on real replies. A refusal is a 429 with
`status: rejected`. The names Claude Code 2.1.355 knows for the claim include `five_hour`,
`seven_day`, `seven_day_opus`, `seven_day_sonnet` and `seven_day_overage_included`: not all of them say
which model they cover. No limit was reached to measure this: the 429 in every run was made by a
stand-in in front of Anthropic. Claude Code treated it as the real one, showed its limit message and
did not retry.

**The conversation is not in the request.** With Message Threads, a `continue` request holds only the
new messages. A model of the user's has no thread, so the router already answers such a request with
404 `thread_not_found` and Claude Code sends everything
([#33](https://github.com/felipecrs/mmate/pull/33)). Moving a session is therefore only renaming the
model.

**The way back needs no code.** When the first request after the reset asks Anthropic to continue a
reply it never wrote, the answer is 404 `thread_not_found` and Claude Code sends the full
conversation; in other runs it sent the full conversation at once. When that holds thinking blocks of
another model, Anthropic answers 400 "Invalid `signature` in `thinking` block", and Claude Code drops
them and sends again. So coming back costs at most two refused requests.

**The context window.** Claude Code compacts where `CLAUDE_CODE_AUTO_COMPACT_WINDOW` says, never
above the model's own window and never below 100,000 tokens, and by itself near 400,000 on a 1M model
([model configuration](https://code.claude.com/docs/en/model-config#set-the-auto-compact-window)). The
variable is read when Claude Code starts, so it cannot change when the limit is reached.

## Decision

- `harnesses.claude.onUsageLimit` names a model. Off unless set.
- Only a 429 with `unified-status: rejected` counts. It lasts until `unified-reset`, else
  `retry-after`, and at least 10 s so a clock ahead of Anthropic's does not send the next request back.
  `five_hour` and `seven_day` cover every Claude model; any other claim covers the family of the model
  that was refused, and another family that is limited too says so with its own 429.
- A limit is one login's: it is kept under a hash of the request's credential header, so a session on
  another account or an API key is not moved (its conversation would go to another provider without
  Claude ever refusing it). A refreshed login token learns of the limit from one more refused request.
- Moving is one function, `router/switch.rs`: rename the model and send the request on, past the limit
  check, so it is never moved twice. The usual path takes care of the thread and of the model's
  `fallback`.
- A key of `models` is the user's model whatever its name reads like. Before, one such as
  `claude-opus-api` followed Claude's family rule to Claude, which as `onUsageLimit` would have sent
  the moved request back to the limit.
- A session on `native` asked for Claude alone and is not moved.
- **Too big for the named model:** its `context` bounds the session from the start, like the `sonnet`
  and `opus` models. A window of 400,000 or more changes nothing by itself, so it never delays
  compaction. Under 100,000 cannot be honored, and `mmate doctor` says so.
- **Saying so:** `mmate status` asks the router (`/__limit`) until when a limit holds the session, so
  it and the band show a session that was moved the model that answers and until when, with a toast on
  the move and, once the time has passed, on the way back. A session that changes accounts is no longer
  held. The refused request is logged as `planLimit` and is not counted as a failure. The health check
  stays small: the shim reads only 4 KiB of it, which the moved sessions' ids would have passed.
- Limits are kept in memory. A router that restarts learns of one from its first refused request.

## Considered

- **Refuse the move when the conversation is too big**, deciding at the limit. The estimate the router
  has (bytes divided by four) is rough, and the session would stop exactly when the feature is needed.
- **A note inside the model's reply.** It would stay in the transcript and go back to Claude as part
  of the conversation.
- **Keep the limit on disk.** A limit lifted early, as by a plan upgrade, would outlive a restart.

## Consequences

- A named model under 400,000 tokens makes sessions compact sooner even when the limit is never
  reached.
- In Auto mode a moved session needs `autoMode`, like any session on a model of the user's: the
  server's check cannot run for another endpoint, and Claude Code 2.1.355, which believes it talks to
  Anthropic ([ADR 0031](0031-the-router-is-a-proxy-not-a-base-url.md)), refuses the calls that need
  one rather than checking them itself (measured through `mmate claude`: from the start on the user's
  model and after a move, refused; with `autoMode`, judged and run). Choosing the judge for the user
  would hand a security decision to a model they did not pick for it. It only answers for a `chat` or
  `responses` provider.
- The headers are not documented. If they change, the router stops moving and Claude Code shows its
  limit message, as before.
- With usage credits on, Anthropic answers past the limit and there is nothing to move.
