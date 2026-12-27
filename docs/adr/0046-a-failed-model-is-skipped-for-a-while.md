# ADR 0046: A model that just failed is skipped for a while

Status: accepted (2026-12-27).

## Context

With `fallback` or `fallbackToNative`, every request tried the first model before moving on. For a
refusal that costs one quick round trip. For a model that does not answer it costs the whole
`timeoutSeconds`, 300 s by default, on every request of the session.

## Decision

A model that answers 402, 429 or 5xx (a timeout is a 504) is skipped by later requests that have
something else to try: for the `retry-after` it sent, at most an hour, else for `cooldownSeconds`
(60). A success clears it.

- The last model of a chain, and a model with no fallback, are always tried: a request never fails
  without having asked anyone.
- Claude is reached by skipping only where it is reached by failing: after a server error. A rate
  limit never spends the subscription.
- The cooldown is the model that answered: a failing `imageModel` leaves the model that asked for it alone.
- A model's own slip (a tool call written as text, Gemini's malformed or unexpected call) starts none, though
  mmate answers 529 or 502 for it: the provider is up.
- A reload of the config clears them. A request sent before the reload can still start one.
- No cooldown is longer than an hour, whether the provider or `cooldownSeconds` asked for it.
- A 404 is not remembered. It is also how a continued message thread is answered.
- Only the seconds form of `retry-after` is read; a date falls back to `cooldownSeconds`.
- The state is in memory, per model.

## Consequences

- After an outage ends, a session can stay on the fallback for up to the cooldown, and its prompt
  cache on the first model may be gone.
- A 5xx that only one request provokes, or one slow reply that times out, moves the other sessions
  to the fallback for the cooldown too.
- With `fallbackToNative`, when every model of an alias is cooling and Claude fails too, your model is not tried
  until the cooldown ends.
- 60 s is a judgement, not a measurement: short enough that a recovered model is back within a
  minute, long enough that a hanging one is not tried on each step of a session.
