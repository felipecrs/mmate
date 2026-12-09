---
title: HTTP endpoints
description: The routes of the router, for the tools it serves and for scripts.
sidebar:
  order: 3
---

The router listens on `127.0.0.1:8789` by default (`listen`). The `/__` routes are mmate's own.

## Model APIs

| Route | For |
|-------|-----|
| `POST /v1/messages` | Anthropic Messages: Claude Code, Copilot CLI, and anything that speaks it. |
| `POST /v1/messages/count_tokens` | Token counting, following each provider's `countTokens`. |
| `POST /v1/responses` | OpenAI Responses: Codex. |

A request for a model in your config goes to its provider. Anything else goes to Anthropic with the
client's own login.

## mmate's routes

| Route | What it does |
|-------|--------------|
| `GET /__healthz` | `{ "ok": true, "pid": N }`. Used to find a running router. |
| `POST /__register` | A session registers and stays connected. The router leaves ten seconds after the last one closes. |
| `GET /__models` | The models, with handle, id, name, label, family, provider, context window, output limit and vision. |
| `GET /__vscode/plan` | The roles, the models and the VS Code settings that point at them. |
| `POST /__complete` | An inline completion for the text around a cursor. |
| `POST /__edit` | A next edit prediction for a window of text and the recent edits. |
| `POST /__refresh` | Reread opencode's models and credentials. |

The router binds to localhost only, and the `/__` routes are for tools on the same machine.
