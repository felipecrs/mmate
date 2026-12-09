---
name: opencode-sync
description: Keep modmate's opencode integration (src/opencode.rs) in step with opencode. Use when opencode ships a new version, when `modmate` stops listing or reaching opencode models, or before changing anything in src/opencode.rs.
---

# opencode integration: what it mirrors and how to keep it current

`src/opencode.rs` does not run opencode's provider code. It reads opencode's model list and credentials from `opencode serve`, and turns them into ordinary modmate providers and models. So it copies a few *facts* about opencode, and goes stale only when those change.

## Baseline

| opencode | tag | commit | checked |
|---|---|---|---|
| v2 | `v2.4.6` | `9f37636147` | 2026-12-09 |
| v1 | `v1.19.6` | see `git rev-parse v1.19.6` | 2026-12-09 |

Update this table when you port. Repository: `https://github.com/anomalyco/opencode` (a checkout is at `D:\Repos\opencode` on the maintainer's machine; `git fetch --tags` there).

## What is mirrored, and where to diff

| modmate (`src/opencode.rs`) | opencode source to watch | What to look for |
|---|---|---|
| `GET /api/model?types=chat`, `/api/provider`, `/api/credential` (v2) | `packages/server/src/handlers/{model,provider,credential}.ts`, `packages/protocol/src/groups/{model,provider,credential}.ts` | renamed or moved routes, changed fields (`providerID`, `modelID`, `package`, `settings.baseURL`, `headers`, `variants`, `limit`, `capabilities.input`, `enabled`, `active`, `integrationID`, credential `value` shapes) |
| `family()`: package name to API format | `packages/ai/src/providers/*` (the `package` ids models carry, e.g. `@opencode/ai/providers/anthropic`) | new packages; a package whose wire format changed. Only Anthropic Messages and OpenAI-compatible chat are supported; others are skipped on purpose |
| variants to `reasoning.levels` / `off` | model `variants` in `packages/core` model resolution; `packages/ai/src/protocols/anthropic-messages.ts` | variant ids (`none`, `low`, ...) and what they set |
| `anthropic-version: 2023-06-01`, forwarding `anthropic-beta` | `packages/ai/src/protocols/anthropic-messages.ts` (`headers:`) | a new default version header |
| `cc_entrypoint` rewrite | Anthropic's behavior, not opencode's | if Anthropic stops answering "credit balance is too low" to `claude-desktop` entrypoints, drop the rule |
| token renewal through `POST /api/experimental/generate/text` | `packages/core/src/integration.ts` (`connection.resolve` refreshes), `packages/protocol/src/groups/generate.ts` | opencode only renews a token when it makes a request; if it gains a refresh route, call that instead |
| `opencode serve --port 0 --hostname 127.0.0.1`, banner `listening on <url>`, `OPENCODE_SERVER_PASSWORD` Basic auth (user `opencode`) | `packages/cli`/`packages/server` | flag or banner changes |

## Port a newer opencode

1. In the opencode checkout, list what changed in the files above:
   `git log --oneline <baseline-tag>..<new-tag> -- packages/server/src/handlers packages/protocol/src/groups packages/ai/src/providers packages/ai/src/protocols/anthropic-messages.ts packages/core/src/integration.ts`
   and read the diffs that touch the fields in the table (`git diff <baseline-tag>..<new-tag> -- <path>`).
2. Install the new opencode, then run the live checks: `mise run e2e-opencode` (starts the real `modmate` with its own config and state, reads the installed opencode, and runs a Claude Code session). To see what the router derived, start `modmate serve` with `"opencode": {}` and run `modmate models`.
3. Change `src/opencode.rs` and its unit tests (they use sample JSON shaped like opencode's answers: update the samples from a real answer, with keys removed).
4. Update the baseline table above.

Never print credentials while debugging: `/api/credential` returns live keys and tokens.
