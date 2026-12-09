# ADR 0007: Point Copilot CLI at the router with providers.json, not the legacy variables

Status: accepted (2026-12-09).

## Context

mmate first pointed GitHub Copilot CLI at the router with `COPILOT_PROVIDER_*` environment
variables, one model per launch. GitHub's documentation now calls those variables legacy and
says that a `providers.json` takes precedence over them.

## Evidence

Copilot CLI 1.0.123 (latest was 1.0.124), against a stand-in Anthropic server:

| Setup | Result |
|-------|--------|
| `COPILOT_PROVIDER_*` variables | Works: the request reached `/v1/messages` with the wire model, the token limit and the key. `copilot help providers-env` calls them legacy, "for a single run or a script". |
| `providers.json` named by `COPILOT_PROVIDERS_CONFIG` | Works, with model ids that contain slashes (`oc/anthropic/claude-x`), `wireModel`, and `maxOutputTokens` honored. A file named there wins over the variables. |

`mmate copilot` through a private router into the stand-in also worked, on a model picked by
`--model` and on the default.

## Decision

`mmate copilot` writes `copilot-providers.json` in the state folder: one provider of type
`anthropic` at the router, and a model for every handle (`id` and `wireModel` are the handle, `name`
is its label, the limits and vision come from the model). It starts `copilot` with
`COPILOT_PROVIDERS_CONFIG` set to it, and names the model `mmate/<handle>`: a `--model` that is one
of ours is rewritten, one that GitHub hosts is left alone, and with none the default is added.

The user's own `~/.copilot/providers.json` is never read or written, so no credentials of theirs are
copied. The cost is that their own models are not listed while Copilot runs under mmate.

## VS Code

VS Code's Copilot harness runs the Copilot SDK in the Agent Host, and the Local harness is deprecated
until February 2027. Neither VS Code's bundled code nor Copilot Chat's mentions `providers.json` or
`COPILOT_PROVIDERS_CONFIG`; the Agent Host registers model sources of its own. So VS Code chat does
not depend on this file, and the extension's models are a separate path. Whether the extension's
models appear in a Copilot-harness session's picker was not checked in the editor.

## Consequences

- `/model` in Copilot lists every mmate model.
- The legacy variables are not set. Copilot versions that predate `providers.json` are not supported.
