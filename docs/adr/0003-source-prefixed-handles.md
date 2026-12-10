# ADR 0003: Every model handle carries its source

Status: accepted (2026-12-09), naming superseded by [0009](0009-names-tool-source-model.md). From [#1](https://github.com/felipecrs/mmate/issues/1).

## Context

Models come from opencode, the Codex login and the user's own config. The same model name can come
from more than one of them, and a bare name does not say which provider answers. Issue #1 asked for
the provider next to the model's name.

## Decision

- Every handle has its source as a prefix: `oc/<provider>/<model>` for opencode, `codex/<model>` for
  the Codex login, `custom/<name>` for the user's own models.
- The config section for the user's own providers and models is `custom`, next to `opencode`, so the
  section name matches the prefix.
- The bare name of a custom model stays an alias wherever a handle is accepted. The config is
  rewritten to handles after merging the sources, so nothing downstream sees an alias.
- A model's display name carries its provider: `GLM-5.3 (gateway-chat)`.

## Consequences

- No migration from the earlier `models` key: an unknown key is refused with its name (mmate is
  before 1.0).
- VS Code's picker shows the display name with its provider, so two models of one name can be told
  apart.
