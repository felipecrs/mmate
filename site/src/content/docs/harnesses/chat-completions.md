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
chat completion or as its stream, tool calls and reasoning (`reasoning_content`) included.

- **Refused**, with the reason: more than one choice (`n`), log probabilities, audio, files,
  custom tools and the old `functions` fields.
- **Left out**, and named in the audit log: penalties, `seed`, `logit_bias`, `metadata`, `user` and
  other fields these APIs have no place for, and reasoning the program sends back.
- **Emulated**: `response_format: json_object` becomes an instruction to reply with JSON, and
  `tool_choice: allowed_tools` offers only those tools.

Claude 5 models refuse a `temperature` or `top_p` of the program's own. If yours sends one, add
`"drop": ["safeguards", "metadata", "temperature", "top_p"]` to the provider or the model.

## Limits

- The router listens on this machine only, and asks for no key.
- A program that runs in a web page cannot call it: the router sends no CORS headers.
