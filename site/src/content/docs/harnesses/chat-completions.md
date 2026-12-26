---
title: Chat Completions
description: Use your models from any program that speaks only the OpenAI Chat Completions API, such as Opensky.
sidebar:
  order: 5
---

A program that speaks only the [Chat Completions API](https://developers.openai.com/api/reference/resources/chat/subresources/completions/methods/create),
such as [Opensky](https://github.com/saadkamal/opensky), can use every model of your router. Start the
router, and leave it running:

```sh
mmate serve
```

Such a program does not start the router itself. If `mmate serve` says the address is in use, a router that
a harness started is running, and it stops soon after that harness does: run `mmate stop` first.

Then, in the program:

- **Base URL:** `http://127.0.0.1:8789/v1`
- **API key:** anything, or none. The router ignores it and sends each provider's own.
- **Model:** one that `mmate models` lists, such as `opencode/anthropic/claude-sonnet-5-5` or a name
  you gave. Programs that offer a list read it from `GET /v1/models`.

## What a request gets

A model on a `chat` provider gets your request as it is, with the model's own settings applied:
[fallbacks](/guides/fallback/), [reasoning effort](/guides/reasoning-effort/), `maxOutput`,
`instructions`, `body`, `drop` and `replace`.

A model on a `messages` or `responses` provider is asked in that API, and the reply comes back as a
chat completion or as its stream, tool calls included.

- **Refused**, with the reason: more than one choice (`n`), log probabilities, audio, files,
  custom tools and the old `functions` fields.
- **Left out**, and named in the audit log: penalties, `seed`, `logit_bias`, `metadata`, `user` and
  other fields these APIs have no place for, `strict`, and reasoning the program sends back. A field
  mmate does not know is logged as `unknown fields`.
- **Emulated**: `response_format: json_object` becomes an instruction to reply with JSON, and
  `tool_choice: allowed_tools` offers only those tools.

## Claude models

- On a `messages` provider the [prompt is cached](https://platform.claude.com/docs/en/build-with-claude/prompt-caching). When a request has no `cache_control`, the router marks the end of the
  system prompt (or of the tools) and the end of the conversation, for five minutes. Writing the cache costs
  a quarter more than plain input and reading it a tenth or less, so a conversation saves from its second
  turn. To decide yourself, send your own `cache_control`.
- A `temperature` or `top_p` that a model refuses is left off: the request is sent again without it,
  and the audit log says so.
- Recent Claude models refuse a forced tool (`tool_choice: required` or a named function), and a
  `json_schema` needs `"additionalProperties": false` on every object. Their error comes back as it is.
- Claude returns reasoning (`reasoning_content`) only when asked. Set
  `"body": { "thinking": { "type": "adaptive", "display": "summarized" } }` on a model that takes it.

## Limits

- The router listens on this machine only, and asks for no key.
- A web page on another site cannot post here: the route takes `application/json` only and sends no
  CORS headers. The router does not check the `Host` header, so a page that rebinds its own domain
  name to this machine is not stopped.
