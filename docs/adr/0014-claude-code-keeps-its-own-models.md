# ADR 0014: Claude Code keeps its own model names

Status: accepted (2026-12-10). Replaces the `mmate-haiku`, `mmate-sonnet` and `mmate-opus` ids.

## Context

The shim set `ANTHROPIC_DEFAULT_{HAIKU,SONNET,OPUS}_MODEL` to `mmate-*` ids so the router could tell
an alias request from a request for a Claude id, and `mmate claude` put `--model <defaultModel>` on
the command line. Claude Code then showed `mmate-sonnet` and "custom/x is not recognized" instead of
its own models, which the owner did not want.

## Decision

- The shim sets no model variable. Claude Code's `sonnet` is the Sonnet it knows, and the request
  carries that id.
- The router maps by id: an id listed in `tools.claude.models` goes to that model; another
  `claude-*` id follows its family's `haiku`, `sonnet` or `opus` entry, else stays on Claude as sent.
  The `claude` route sends everything to Claude. The old `mmate-*` ids are still answered, for
  sessions started by an earlier mmate.
- `mmate claude` adds `--model` only for `tools.claude.model`, never from `defaultModel`.

## Consequences

- A newer Claude than the one you mapped still reaches the right model.
- Claude Code no longer pins to a Claude id of mmate's: it uses whatever it considers current.
- With no `tools.claude.models` entry and no `tools.claude.model`, `mmate claude` runs on Claude.

Since 2026-12-27 `fable` is a fourth family, as it is a fourth Claude Code
[model alias](https://code.claude.com/docs/en/model-config). `claude.native` defaults to the current model
of each family: Haiku 5.5, Sonnet 5.6, Opus 5.6 and Fable 5.2.
