# ADR 0032: A reasoning level is judged by how much the model thinks at it

Status: accepted (2026-12-23). Fixes [#28](https://github.com/felipecrs/mmate/issues/28).

## Context

The probe checked which `reasoning.levels` a server accepts. A server can accept a name and ignore it, so a config the
probe passed could still send Claude Code's `high` to the light mode and its `max` to nothing.

## Evidence

GLM-5.3 behind one OpenAI-compatible endpoint (the report of #28, three requests per value): the server took every name
and ignored all but `low` and `high`. `none`, `max`, `xhigh` and `banana` all thought as much as no effort did, which
was also the most it ever thought. On the same endpoint the prompt thought 176 tokens at temperature 0 and a median of
360 (217 to 394) with no temperature.

GLM-5.3 through OpenRouter (2026-12-23, `reasoning.effort`, temperature 0, median thinking tokens of three, lowest and
highest in brackets):

| no effort | `minimal` | `low` | `medium` | `high` | `xhigh` | `max` |
|---|---|---|---|---|---|---|
| 705 (113-738) | 106 (79-112) | 76 (45-121) | 113 (91-116) | 132 (131-150) | 131 (131-132) | 700 (126-1225) |

`banana` and `off: none` were refused with a 400. The samples of one value differ by up to ten times here, since
OpenRouter picks among hosts. In an earlier run, comparing medians alone put `medium` below `low` and
reordered the ladder on that noise.

## Decision

The full probe measures what it accepted: three requests per level at temperature 0, plus no effort, `off`, and a
made-up level when the server takes one. A last run with no temperature is only reported, for a client that sends none.

A level is ignored when its samples overlap the made-up one's and their medians are within a fifth, and it takes two
declared levels like that: one may be the honest default. A level is out of order when its samples do not overlap those of a lower one and their
medians are more than a fifth apart. The suggestion changes only what was found wrong: `off` alone leaves `levels` and
`map`, and the user's `map` entries stay. Nothing is judged when a declared level could not be tried or a value answered
fewer than two of its three requests, and only a 4xx counts as `off` refused.

## Consequences

- A probe of a model with `reasoning.levels` sends about three requests per level and six to twelve more. `--quick`
  skips them.
- Three samples miss a small difference. Levels that close are treated as the same, which leaves the config alone.
- A server that refuses temperature is measured without it, and the finding says so.
