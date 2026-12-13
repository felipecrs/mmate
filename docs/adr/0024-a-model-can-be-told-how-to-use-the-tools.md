# ADR 0024: A provider or model can add instructions for the harness's tools, off by default

Status: accepted (2026-12-13).

## Context

Claude Code's prompt and tools are written for Claude. [The tool call benchmark](../../bench/toolcalls/README.md)
asks a model for the next reply of 63 situations in Claude Code's real request and checks each call against
the real tool schemas. Seven non-Claude models went through the router on the first 48: none sent a call that broke a
schema and none left one in its text, so the translation holds (ADRs [0018](0018-translation-never-drops-silently.md)
and [0021](0021-a-broken-reply-is-an-error-not-a-short-answer.md)). What differs is behaviour: three of them look
around (`ls`, `Glob`, a `Read`) where Claude would run the command or make the edit the user named. That costs a
turn, not a wrong result, so the benchmark scores it "looked first" and not "wrong".

Nothing in mmate shaped how a model behaves, and the settings that could (`body`, `replace`) were not
made for it: `replace` matches a sentence of Claude Code's prompt, which changes with each version and does
not exist in Codex's or Copilot's.

## Decision

- `instructions` on a provider, and on a model (which replaces the provider's; `""` turns them off for
  that model): text put last in the system prompt of a request that carries tools. A request without tools
  (a title, a summary, a completion) is sent as it came.
- Last, not first: a prompt cache keeps the prefix it was given, so only the added block is new. The
  benchmark showed no difference between the two places.
- Off by default, for every model. mmate does not turn it on for a family of models.

## Evidence

Passes out of the 48 cases the text was written after seeing, and out of the 15 cases tagged `heldout` that
were written after it and never shown to it. As is: the mean of four runs (48) and three runs (15), with the
range in brackets. With the field: each run. The text is the one in [the guide](../../site/src/content/docs/guides/steering-a-model.md).

| Model | 48 as is | 48 with | 15 as is | 15 with |
|---|---|---|---|---|
| DeepSeek V4.1 Flash | 39.0 (37-42) | 42, 42, 42 | 9.3 (8-10) | 11, 10, 10 |
| MiniMax M3 | 40.8 (40-42) | 44, 45 | 12.3 (11-15) | 13, 13 |
| GLM-5.3-Flash | 45.5 (45-46) | 48, 45 | 12.3 (11-13) | 14, 13 |

The same text put after the first line of the system prompt with `replace` gave 44, 44 and 11.0 for DeepSeek
V4.1 Flash. A temperature of 0.2 helped MiniMax M3 (44 of 48) and did nothing for DeepSeek V4.1 Flash; it is a
`body` setting and needs no field.

## Alternatives

- **Nothing in code, a documented `replace`.** Works for one Claude Code version on one harness; the
  next prompt change breaks it silently.
- **On by default for models that look first.** Models change monthly, three models and 63 cases are little
  evidence, and a changed prompt is a behaviour the user did not ask for. The gain is a saved turn at best.
- **A per-harness prompt.** Each harness has its own request shape; one text on the system prompt is the
  part they share.

## Consequences

- The gain is small and uneven: about three to four cases of 48 for the two models that look first, about one
  of 15 on cases the text never saw, none for a model that does not. A model gets it only when someone sets it.
- The benchmark scores the first reply only. What a saved turn is worth in a whole task is not measured; the
  next step is a handful of end-to-end tasks with and without the text.
- The text counts as input tokens on every request that carries tools, about 50 tokens.
