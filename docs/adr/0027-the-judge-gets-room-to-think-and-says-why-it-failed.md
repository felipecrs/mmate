# ADR 0027: The Auto mode judge gets room to think, and says why it failed

Status: accepted (2026-12-17).

## Context

Issue #18: a judge whose thinking cannot be turned off (GLM-5.3-flash behind an OpenAI-compatible provider)
spent all 800 tokens of `max_tokens` on reasoning, so every real verdict came back `content: ""` with
`finish_reason: "length"`. The call went back `unavailable` and Claude Code refused it. A small transcript whose
reasoning stayed under 800 tokens still got a verdict, so the failure looked intermittent. The issue's measurement:
the same prompt uncapped returned the verdict; capped at 800 it was cut with `reasoning_tokens: 800`.

Issue #16: nobody could tell a timeout from an unparsable reply from an HTTP error without re-running with
`mmate debug on`.

## Decision

- **The judge asks for 4096 tokens, not 800.** A model that answers at once writes about 30 and never spends the
  rest, so the budget costs nothing there. The router already lowers `max_tokens` to a model's `maxOutput`, and the
  judge reads the same limit so it knows what it can ask.
- **A reply cut by the budget is asked again with four times as much**, if the model can write that much, and
  the model is asked with that much from then on (as `NO_TEMPERATURE` remembers a model that refuses
  `temperature`). Any other failure is retried once as it was. A cut that cannot get more room fails at once:
  the same request would be cut at the same place.
- **A failure is named by its kind** (`cut`, `timeout`, `http <status>`, `unparsable`, `unreachable`) and the
  kind goes into the audit line of the request under `judge`. What the model or the provider wrote stays out of it,
  because the audit log is what users attach to bug reports (PRIVACY.md); that text is in `debug.log`, which only
  exists while `mmate debug on` is.
- **The reason does not go on the wire.** `safeguard_results` is pinned by capture, not by a published schema, and
  an unknown key on an entry could be refused by Claude Code's own validation, which would deny every call. A
  failure also stays `unavailable` rather than `flagged` with an explanation, which would change what Claude Code
  does with it. Not tested against a real Claude Code.
- **`mmate debug classifier`** (#19) sends the shipped cases through the same path and prints the report, so a
  judge is chosen by trial before real sessions find out. The cases moved from `tests/` into
  `src/harness/claude/cases.rs`; the benchmark and the command share them.

## Per-model settings that came with it

- **`timeoutSeconds` on a model** (#17) replaces its provider's. The request carries the limit of the model it was
  routed to, so it holds whatever the model was asked for by (name or upstream id), and for a translated and a
  passed-through request alike.
- **`reasoning.effort`** (#20) pins the effort of every request to a model. The pin wins over a level the request
  carries: the alternative, filling only requests with no level, makes the same alias behave differently in Claude
  Code and in VS Code. A model with a pin has no effort menu. `off` needs `reasoning.off`, or the pin would silently
  send nothing.
- The probe's `reasoning` check (#14) sweeps the declared levels and the usual ones beside them, after asking for a
  level no model has: a server that accepts it checks nothing, so no level is judged. The value `off` sends is not a
  level, and a `map` is cleared while a level is tried, since either would test or suggest the wrong thing.

## Evidence and what is missing

- A scripted judge reproduces #18: it answers `length` with an empty reply until `max_tokens` is 8000, and the
  router gets a verdict on the retry (`tests/classifier.rs`). A failure's reason reaches the audit line of a
  streamed and of a plain request.
- No real provider was asked. The 4096 and the factor of four are not measured against a model: 4096 is the
  issue's own suggestion and covers its reproduction (800 tokens of reasoning), and a model that needs more than
  16384 tokens to judge one call is not a usable judge anyway (`mmate debug classifier` shows how many tokens
  it writes per verdict).
- The audit line counted no tokens for a chat reply that was not streamed (it read `completion_tokens`, which it
  did not know); it does now, so the judge's tokens per verdict are real.
