---
title: Your models
description: Define a provider and the models on it, with their limits, vision, reasoning levels and fallbacks.
sidebar:
  order: 2
---

Your own models need two things in the config: a **provider**, which is one endpoint, the API it
speaks and where its key comes from, and a **model**, which is one model on a provider. A model
under `models.big` is the model `custom/big`, and `big` is its short name.

```jsonc
{
  "providers": {
    "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } },
    "ollama": { "api": "chat", "baseUrl": "http://localhost:11434/v1" },
    "gateway": { "api": "messages", "baseUrl": "https://llm.example.com", "auth": { "env": "LLM_KEY" },
      "headers": { "x-user": "${USER}" } }
  },
  "models": {
    "big": { "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5", "context": 200000, "maxOutput": 32768,
      "reasoning": { "levels": ["low", "medium", "high"] }, "fallback": ["custom/fast"] },
    "small": { "provider": "ollama", "id": "qwen3:8b", "vision": false, "imageModel": "custom/big" },
    "fast": { "provider": "gateway", "id": "vendor/flash",
      "reasoning": { "off": { "param": "thinking", "value": { "type": "disabled" } } } }
  }
}
```

Store the OpenRouter key once with `mmate auth add openrouter`. The
[configuration reference](/reference/configuration/) lists every key.

## Names

- The key (`big`) becomes `custom/big`. It cannot contain `/`.
- `id` is the upstream id: the provider's own name for the model.
- `name` is what harnesses show, next to the model: `GLM-5 · custom/big`. Without it, the last part of
  the upstream id is shown.
- `family` is the well-known model this one answers as, which Copilot and VS Code tune their prompts
  and tools for. mmate derives it from the upstream id; set it when that guess is wrong.

## Limits and vision

- `context` is the window in tokens. Claude Code is told to compact before the conversation
  outgrows it.
- `maxOutput` is the largest `max_tokens` the provider accepts. Requests are lowered to it.
  `maxTokensParam` names the field when it is not `max_tokens`.
- `vision: false` replaces images with a text note instead of failing. With `imageModel`, a request
  whose latest message carries an image (a pasted screenshot, a tool result) goes to that model
  instead. Earlier images stay a text note, so the next turn returns to this model.

## Reasoning effort

`reasoning` says how the model takes effort. [Reasoning effort](/guides/reasoning-effort/) has the
details.

## Headers and the request

- A provider gets `user-agent: mmate/<version>` (never the harness's), your `headers`, its own key, and
  only the harness's headers listed in its `forwardHeaders` (default `["content-type"]`).
- `${VAR}` in a header comes from the router's environment. A `null` value drops that header.
- A header can be an object that edits the harness's comma-separated list, such as
  `"anthropic-beta": { "remove": ["oauth-*"], "add": ["some-beta"] }`.
- `drop` names request fields that are never sent (default `safeguards` and `metadata`, which
  carry the working directory, git state and account ids), and `body` is JSON merged over every
  request body. A model's own `drop` and `body` override the provider's.

## Prompt caching and sessions

`sessionHeaders` and `sessionBody` make a request carry the session's id, in the headers and the
body field (such as `prompt_cache_key`) you name. Use them for gateways that keep one conversation on
one backend, or cache by a key.

## Counting tokens

`countTokens` says how Claude Code's token counts are answered: `auto` asks the provider and counts
locally when it fails, `local` never asks, `provider` relays the provider's answer. Providers on the
`chat` and `responses` APIs are always counted locally.
