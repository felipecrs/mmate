---
title: HTTP endpoints
description: The routes of the router, for the harnesses it serves and for scripts.
sidebar:
  order: 3
---

The router listens on `127.0.0.1:8789` by default (`listen`). The `/__` routes are mmate's own. A request
whose `Host` is another name gets a 403, on every route, unless `listen.allowedHosts` lists it. So does a
request a browser sends for a web page ([why](/concepts/security/#what-it-listens-on)).

## Model APIs

| Route | For |
|-------|-----|
| `POST /v1/messages` | Anthropic Messages: Claude Code, Copilot CLI, and anything that speaks it. |
| `POST /v1/messages/count_tokens` | Token counting, following each provider's `countTokens`. |
| `POST /v1/messages/threads/{id}/messages` | Where newer Claude Code may continue a [message thread](https://platform.claude.com/docs/en/build-with-claude/message-threads). A Claude model is passed on to Anthropic. Your models keep no thread, so it is answered `thread_not_found` and Claude Code sends the whole conversation. |
| `POST /v1/messages/evaluate_safeguards` | Claude Code's [review of a subagent's work](/guides/auto-mode/#what-goes-to-anthropic), with the subagent's whole conversation. Passed on to Anthropic for a Claude model. For yours it gets a 404. So does any other request under `/v1/messages/` that names a model of yours. |
| `POST /v1/responses` | OpenAI Responses: Codex. |
| `POST /v1/chat/completions` | OpenAI Chat Completions: [anything else](/harnesses/chat-completions/). |
| `POST /v1beta/models/{model}:generateContent`, `:streamGenerateContent?alt=sse` | Google's Gemini API: [Antigravity CLI](/harnesses/antigravity/). Any model of yours, on any API. A Gemini model is answered by `harnesses.agy.models`, else `harnesses.agy.model`. Anything else under `/v1beta` gets a 404. |
| `GET /v1/models`, `/v1/models/{id}` | Your models, for those programs. A request that names an `anthropic-version` goes to Anthropic, as before. Codex's own (`?client_version=`) gets the model list of its ChatGPT sign-in. |

A request for one of mmate's models goes to its provider. On `/v1/messages`, a request for a Claude
model (`claude-…`) goes to Anthropic with the harness's own login; any other unknown model gets a 404
that names the closest model. `/v1/responses`, `/v1/chat/completions` and `/v1beta` have no pass-through. OpenAI's embeddings,
completions, moderations, audio and images paths, and `/v1/responses` with anything after it, get a 404; any other
path mmate does not serve is passed on to Anthropic. A request through the HTTP proxy to `api.anthropic.com` is passed on even on those paths.

## mmate's routes

| Route | What it does |
|-------|--------------|
| `GET /__healthz` | `{ "ok": true, "pid": N, "version": "X.Y.Z" }`. Used to find a running router and to refuse an older one. |
| `POST /__register` | A session registers and stays connected. The router leaves ten seconds after the last one closes. |
| `GET /__models` | The models as JSON: `handle` (the model), `id` (the upstream id), `name`, `label`, `family`, `provider`, the context window, output limit and vision (images taken, by itself or through its `imageModel`). |
| `GET /__vscode/plan` | The roles, the models and the VS Code settings that point at them. |
| `POST /__complete` | An inline completion for the text around a cursor. |
| `POST /__edit` | A next edit prediction for a window of text and the recent edits. |
| `POST /__refresh` | Read opencode and every provider again (`mmate refresh`). |

The router binds to localhost only, and the `/__` routes are for harnesses on the same machine.
