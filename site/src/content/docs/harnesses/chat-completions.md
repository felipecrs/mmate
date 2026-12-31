---
title: Chat Completions
description: Use your models from any program that speaks only the OpenAI Chat Completions API, such as Opensky.
sidebar:
  order: 6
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
`instructions`, `body`, `drop` and `replace`. If the provider refuses a request that holds `input_audio` or a `file`
part, it gets the request again with a note in that part's place: without the audio, then without the files that are
no PDF, then without any file, then without those files and the audio, so what it takes is kept. The audit log says
`audio`, `files` or `documents`. A refusal that says the request is too long reaches your program as it is
([which words count](/reference/translation/)).

A model on a `messages`, `responses` or `gemini` provider is asked in that API, and the reply comes back as a
chat completion or as its stream, tool calls included.

- **Carried:** text, images, tools, and a PDF attached as a `file` part. Any other file, or one named by
  `file_id`, becomes a note that it could not be sent, and `files` in the audit log.
- **Audio** (`input_audio`) goes to a `gemini` or `responses` provider. A `messages` provider gets a note in its place,
  and so does a provider that refuses the request with it
  ([few OpenAI models take audio](https://developers.openai.com/api/docs/guides/audio-understanding)). The audit log
  says `audio`.
- **A provider that refuses a PDF** gets the request again with a note in its place, a `messages` one too
  ([DeepSeek's](https://api-docs.deepseek.com/guides/anthropic_api/) takes no PDF), and the audit log says `documents`.
  With audio as well, it goes without the audio, then without the PDFs, then without both, so what the provider takes
  is kept.
- **Refused**, with the reason: more than one choice (`n`), log probabilities, audio replies,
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
  turn when that comes within five minutes. To decide yourself, send your own `cache_control`.
- A `temperature` or `top_p` that a model refuses is left off: the request is sent again without it,
  and the audit log says so.
- Claude Opus and Sonnet from 5.5, and Fable from 5.1,
  [refuse a forced tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/define-tools#forcing-tool-use)
  (`tool_choice: required` or a named function). Haiku 5.5 takes it.
- A `json_schema` needs `"additionalProperties": false` on every object. Claude's error comes back as
  it is.
- Claude returns reasoning (`reasoning_content`) only when asked. Set
  `"body": { "thinking": { "type": "adaptive", "display": "summarized" } }` on a model that takes it.
- On a Claude plan (the [`claude-code` credential](/models/subscriptions/#a-claude-plan)), Anthropic can
  refuse a program's request: "Third-party apps now draw from your extra usage, not your plan limits".
  [Plan logins are for Claude Code and Anthropic's own apps](https://code.claude.com/docs/en/legal-and-compliance#authentication-and-credential-use),
  so give other programs an API key.

## Limits

- The router listens on this machine only, and asks for no key.
- A web page cannot post here, whatever site it is from: the router
  [refuses it](/concepts/security/#what-it-listens-on). A browser extension or a desktop program
  can. The route takes `application/json` only.
- A program that reaches the router under another name or address gets that refusal too. For one in a
  container that uses `host.docker.internal`, list the name in your config:
  `"listen": { "allowedHosts": ["host.docker.internal"] }`. The router still listens on loopback only,
  so that name has to lead there. With Docker Engine on Linux it does not: use
  [host networking](https://docs.docker.com/engine/network/drivers/host/) and `127.0.0.1` there, which
  needs no setting.
