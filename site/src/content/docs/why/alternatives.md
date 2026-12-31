---
title: Alternatives
description: How mmate compares with setting a base URL by hand, claude-code-router, LiteLLM and VS Code's own custom endpoints, and when each is the better pick.
sidebar:
  order: 2
---

What each option does, from its own documentation as of December 2026. Check a project's page before
you rely on a row: they change.

| | Base URL or provider setting, by hand | claude-code-router | LiteLLM | mmate |
|-|-|-|-|-|
| Harnesses it serves | One harness per setting | Claude Code, Codex, OpenCode and other listed clients | Any client that speaks its Anthropic or OpenAI endpoints | Claude Code, Codex, Copilot CLI, Antigravity CLI and VS Code |
| Runs as | Nothing | A local gateway on `127.0.0.1:3456`, as an app or an npm CLI (Node.js 22+) | A self-hosted gateway. Its setup steps use Docker, Helm or Terraform, and a Postgres database for keys, spend and logs | One Rust binary, started when a session needs it |
| Translates between APIs | No: the endpoint must speak the harness's API | Yes, across OpenAI, Anthropic and Gemini formats | Yes, behind `/v1/messages` and `/v1/responses` | Yes: Anthropic Messages, OpenAI chat completions and Responses, and Gemini |
| Fallback models | No | Yes, ordered | Yes | Yes |
| VS Code inline completions and next edits on your model | No | Not listed | Not a feature of the gateway | Yes, through the extension |

## Setting the base URL by hand

Every harness has a way to point at another endpoint, and it is the right answer when one harness and one
endpoint that already speaks its API is all you need.

- **Claude Code** takes `ANTHROPIC_BASE_URL`, and a credential in `ANTHROPIC_AUTH_TOKEN` or
  `ANTHROPIC_API_KEY`. The endpoint must speak Anthropic Messages. Anthropic's
  [gateway documentation](https://code.claude.com/docs/en/llm-gateway) says it does not support
  routing Claude Code to non-Claude models through any gateway. mmate does it anyway, so treat it as
  unsupported by Anthropic: a Claude Code update can break it.
- **Codex** takes `model_providers` in its config. Its `wire_api` supports `responses` only, so the
  endpoint must speak OpenAI Responses.
- **GitHub Copilot CLI** takes a `providers.json` for custom models, with provider types `openai`,
  `azure` and `anthropic`.
- **Antigravity CLI** takes `GOOGLE_GEMINI_BASE_URL` in its
  [API-key mode](https://antigravity.google/docs/install/#using-a-gemini-api-key), so the endpoint must speak the
  Gemini API.
- **VS Code** has a Custom Endpoint provider for Chat Completions, Responses and Anthropic
  Messages. GitHub's documentation says custom models apply to the chat experience and utility
  tasks only: inline suggestions still use GitHub's own models.

What mmate adds is one place for the models and keys, translation between APIs, a sign-in
as a credential, fallbacks, and completions in VS Code.

## claude-code-router

[claude-code-router](https://github.com/musistudio/claude-code-router) is a local gateway for Claude
Code and other clients, MIT licensed, with ordered fallback models. If Claude Code, Codex or
OpenCode are the harnesses you use, it covers the same ground as mmate's router. Copilot CLI and VS Code
are not on its list of clients.

## LiteLLM

[LiteLLM](https://docs.litellm.ai) is a gateway for a team: virtual keys, spend tracking, logs and
load balancing, in front of many providers. It exposes `/v1/messages` in Anthropic format and
`/v1/responses` in OpenAI format. It is the right pick when several people share one gateway. For
one developer's machine it is more to run than a coding harness needs.

## opencode

[opencode](https://opencode.ai) is a coding agent of its own. mmate does not replace it: it reads
opencode's models and keys, so what you set up there works in every other harness
([opencode's models](/models/opencode/)).

## Where mmate is not the answer

- You use one harness and one endpoint that speaks its API: set the base URL.
- A team needs shared keys, budgets and audit: use a gateway built for that, such as LiteLLM.
- You need a setup Anthropic supports for Claude Code: use Claude apps gateway or a gateway that
  forwards to Claude models.
