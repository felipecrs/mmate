# ADR 0024: A provider or model can add instructions for the harness's tools, off by default

Status: accepted (2026-12-13).

## Context

Claude Code's prompt and tools are written for Claude. [The tool call benchmark](../../bench/toolcalls/README.md)
asks a model for the next reply of 63 situations in Claude Code's real request and checks each call against
the real tool schemas. Seven non-Claude models went through the router on the first 48: none sent a call that broke a
schema and none left one in its text, so the translation holds (ADRs [0018](0018-translation-never-drops-silently.md)
and [0021](0021-a-broken-reply-is-an-error-not-a-short-answer.md)). What differs is behaviour: two of them look
around (`ls`, `Glob`, a `Read`) where the user named the command or the edit, DeepSeek V4.1 Flash on 8 of the 48
cases and MiniMax M3 on 4, against 2 for Claude Haiku 5.5 and for most of the others. That costs a turn, not a
wrong result, so the benchmark scores it "looked first" and not "wrong".

Nothing in mmate shaped how a model behaves, and the settings that could (`body`, `replace`) were not
made for it: `replace` matches a sentence of Claude Code's prompt, which changes with each version and does
not exist in Codex's or Copilot's.

## Decision

- `instructions` on a provider, and on a model (which replaces the provider's; `""` turns them off for
  that model): text put last in the system prompt of a request that carries tools. A request without tools
  is sent as it came (a title, a summary or a completion usually carries none).
- Last, not first: the client's own blocks keep their place, and a cache marker it set stays on the block it
  chose. Near the start (after the prompt's first line, with `replace`) or last gave no consistent difference
  in the benchmark (DeepSeek V4.1 Flash 44 of 48 near the start and 42 last, MiniMax M3 42.5 and 44.5).
- Not added to a request that sets `tool_choice` to `none`, nor to what Codex sends a `responses` provider,
  which goes through as it is (so do `body`, `drop` and `replace`).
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

DeepSeek V4.1 Flash's three runs equal its best run as is (42), so its gain is likely, not proven; MiniMax M3
(44 and 45 over a range of 40 to 42) is the clearer one, but on the 48 the text was written after seeing. On the 15
cases it never saw, both gain about a case (DeepSeek V4.1 Flash 11, 10, 10 against 8 to 10; MiniMax M3 13, 13 against
11 to 15): inside the noise, or just above it. The evidence for the text is thin. The same text put after the first line of the system
prompt with `replace` gave 44, 44 and 11.0 for DeepSeek V4.1 Flash. A temperature of 0.2 helped MiniMax M3
(44 of 48) and did nothing for DeepSeek V4.1 Flash; it is a `body` setting and needs no field.

## Alternatives

- **Nothing in code, a documented `replace`.** Works for one Claude Code version on one harness; the
  next prompt change breaks it silently.
- **On by default for models that look first.** Models change monthly, three models and 63 cases are little
  evidence, and a changed prompt is a behaviour the user did not ask for. The gain is a saved turn at best.
- **A per-harness prompt.** Each harness has its own request shape; the system prompt is the one place the
  fronts share, except VS Code's, which sends none.

## Consequences

- The gain is small and uneven: about three to four cases of 48 for the two models that look first, about one
  of 15 on cases the text never saw. GLM-5.3-Flash, which already acts directly, moved by a case, inside the
  noise. A model gets the text only when someone sets it.
- Only Claude Code's request was measured. VS Code sends no system prompt (its prompt is in the first user
  message), so there the text is the whole system prompt, ahead of VS Code's own; that is untested. A request
  that carries tools but asks for text only, such as the summary of Claude Code's `/compact`, may get the text
  too; I did not capture one to see.
- On whole tasks it made no difference. Six small projects with failing tests, run through the real Claude Code
  ([bench/tasks](../../bench/tasks/README.md)), four runs each: DeepSeek V4.1 Flash finished 24 of 24 both ways,
  in 8.4 turns as is and 8.1 with the text, 9 seconds either way; MiniMax M3 finished 24 of 24 both ways, in 8.3
  and 8.2 turns, 13 and 14 seconds. The first-reply benchmark counts a look around as a miss, but on tasks this
  small the models finish either way and the look costs about a turn. Harder tasks may differ; none was run.
  The field stays because it is cheap and off, not because it was shown to save time.
- The text counts as input tokens on every request that carries tools, about 50 tokens.

## Addendum, 2026-12-31

What Codex sends a `responses` provider had gone through with none of the config applied, so a `body` such as
OpenRouter's `data_collection: deny`, a `replace` rule that redacts, `drop`, `vision: false`, `maxOutput` and a pinned
`effort` did nothing, and a provider that asks which turn is the agent's (`initiatorHeader`) or carries an image
(`visionHeader`) was not told. All of them apply now, except that a `sessionBody` of `prompt_cache_key` leaves Codex's
own key, or its absence: Codex 0.180.0 picks it apart from the `session-id` header (a guardian's review, an ephemeral
fork, a host's own policy). `instructions` is still not added: Codex's prompt was never
measured with it. `maxOutput` only lowers a limit that is sent: the Codex login's provider drops
`max_output_tokens` ([chatgpt.rs](../../src/chatgpt.rs)), and Codex 0.180.0 sends none.
