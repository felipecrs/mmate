---
name: opencode-sync
description: Keep mmate's opencode integration (src/opencode.rs) in step with opencode. Use when opencode ships a new version, when `mmate` stops listing or reaching opencode models, or before changing anything in src/opencode.rs.
---

# opencode integration: what it mirrors and how to keep it current

`src/opencode.rs` does not run opencode's provider code. It reads opencode's model list and credentials from `opencode serve`, and turns them into ordinary mmate providers and models. So it copies a few *facts* about opencode, and goes stale only when those change.

## Baseline

| opencode | tag | commit | checked |
|---|---|---|---|
| v2 | `v2.4.6` | `9f37636147` | 2026-12-09 |
| v1 | `v1.19.6` | `git rev-parse v1.19.6` | 2026-12-09 |

Update this table when you port. Repository: `https://github.com/anomalyco/opencode` (a checkout is at `D:\Repos\opencode` on the maintainer's machine; `git fetch --tags` there).

## What is mirrored, and where to diff

| mmate (`src/opencode.rs`) | opencode source to watch | What to look for |
|---|---|---|
| `GET /api/model?types=chat`, `/api/provider`, `/api/credential` (v2) | `packages/server/src/handlers/{model,provider,credential}.ts`, `packages/protocol/src/groups/{model,provider,credential}.ts` | renamed or moved routes, changed fields (`providerID`, `modelID`, `package`, `settings.baseURL`, `headers`, `variants`, `limit`, `capabilities.input`, `enabled`, `active`, `integrationID`, credential `value` shapes) |
| `family()`: package name to API format | `packages/ai/src/providers/*` (the `package` ids models carry, e.g. `@opencode/ai/providers/anthropic`) | new packages; a package whose wire format changed. Only Anthropic Messages and OpenAI-compatible chat are supported; others are skipped on purpose |
| variants to `reasoning.levels` / `off` | model `variants` in `packages/core` model resolution; `packages/ai/src/protocols/anthropic-messages.ts` | variant ids (`none`, `low`, ...) and what they set |
| `user-agent: opencode/<version>` on generated providers (version from `/global/health` on v1, `opencode --version` on v2); session headers `x-opencode-session-id`, `x-session-affinity`, `x-session-id` and `prompt_cache_key` | `packages/ai/src/protocols/*`, the session runtime in `packages/core` | what opencode sends on every request |
| `anthropic-version: 2023-06-01`, forwarding `anthropic-beta` | `packages/ai/src/protocols/anthropic-messages.ts` (`headers:`) | a new default version header |
| `cc_entrypoint` rewrite | Anthropic's behavior, not opencode's | if Anthropic stops answering "credit balance is too low" to `claude-desktop` entrypoints, drop the rule |
| token renewal through `POST /api/experimental/generate/text` | `packages/core/src/integration.ts` (`connection.resolve` refreshes), `packages/protocol/src/groups/generate.ts` | opencode only renews a token when it makes a request; if it gains a refresh route, call that instead |
| `opencode serve --port 0 --hostname 127.0.0.1`, banner `listening on <url>`, `OPENCODE_SERVER_PASSWORD` Basic auth (user `opencode`) | `packages/cli`/`packages/server` | flag or banner changes |

## opencode v1

`GET /global/health` answers JSON with `healthy: true` and a `version` on v1 (v2 serves its web app there); the code picks the path from it the way opencode's own client does (`detectServerProtocol` in `packages/app/src/utils/server-protocol.ts`). Each version's routes are in its source: v1 `packages/opencode/src/server/routes/instance/httpapi/groups/*.ts`, v2 `packages/protocol/src/groups/*.ts` (use `git show <tag>:<path>`). v1 is read from one call, `GET /config/providers` (the same one the `vscode-opencode-models-provider` extension uses): keys are on `options.apiKey` or `key`, models on `models.<id>.api.{id,url,npm}`, `limit`, `variants` (a map of effort name to AI SDK options), `capabilities.attachment`, and the user's own config providers are in it. `family_v1()` maps `@ai-sdk/*` packages to a format. A provider whose key is `opencode-oauth-dummy-key` signs in with OAuth and is skipped. To test v1: `npm i opencode-ai@1` in a scratch folder and run `OPENCODE_V1_COMMAND=<that opencode executable> cargo test --test opencode -- --ignored opencode_v1`.

## Built-in plugins mirrored

opencode's own plugins add per-request headers in `ctx.session.hook("model.request", ...)`. mmate copies the ones for the providers it reaches, so re-diff these files when porting:

- `packages/core/src/plugin/provider/openai.ts` (ChatGPT sign-in): Codex base URL, `originator`, `chatgpt-account-id`, `session-id`, no output limit. mmate sends zstd-compressed bodies there (`compress: "zstd"` in `src/chatgpt.rs`), as the backend needs.
- `packages/core/src/plugin/provider/github-copilot.ts`: `Openai-Intent`, `X-GitHub-Api-Version`, `X-Interaction-Type`, `X-Interaction-Id`, `x-initiator` (`agent` on a tool-result turn), `Copilot-Vision-Request`. mmate builds them in `assemble` (`initiatorHeader`, `visionHeader`).
- `packages/core/src/plugin/provider/claude-agent/*`: opencode reaches Claude through the user's own Claude Code login; mmate reads that token (`auth::CODEX`/`CLAUDE_CODE` credentials) and adds the OAuth beta and the Claude Code system line.

## Known gaps

- Plugins the user wrote run JavaScript inside opencode (`chat.params`, `chat.headers`, v2 `model.request`); mmate does not run them. The answer is the provider's `headers` in the config.
- Provider settings beyond `baseURL`/headers (Azure `resourceName`/`apiVersion`, `queryParams`, per-model `options`) are not applied.

## Port a newer opencode

1. In the opencode checkout, list what changed in the files above:
   `git log --oneline <baseline-tag>..<new-tag> -- packages/server/src/handlers packages/protocol/src/groups packages/ai/src/providers packages/ai/src/protocols/anthropic-messages.ts packages/core/src/integration.ts`
   and read the diffs that touch the fields in the table (`git diff <baseline-tag>..<new-tag> -- <path>`).
2. Install the new opencode, then run the live checks: `mise run e2e-opencode` (starts the real `mmate` with its own config and state, reads the installed opencode, and runs a Claude Code session). To see what the router derived, start `mmate serve` with `"opencode": {}` and run `mmate models`.
3. Change `src/opencode.rs` and its unit tests (they use sample JSON shaped like opencode's answers: update the samples from a real answer, with keys removed).
4. Update the baseline table above.

Never print credentials while debugging: `/api/credential` returns live keys and tokens.
