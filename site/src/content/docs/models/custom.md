---
title: Custom models
description: Define a provider and name the models on it, with their limits, vision, reasoning levels and fallbacks.
sidebar:
  order: 4
---

`custom` is yours: **providers** are endpoints that each speak one wire format, and **models** are
names for one model on a provider. A model's handle is `custom/<name>`.

```jsonc
{
  "custom": {
    "providers": {
      "openrouter": { "format": "openai", "baseUrl": "https://openrouter.ai/api/v1", "apiKeyEnv": "OPENROUTER_API_KEY" },
      "ollama": { "format": "openai", "baseUrl": "http://localhost:11434/v1" },
      "native": { "format": "anthropic", "baseUrl": "https://llm.example.com", "apiKeyEnv": "LLM_KEY",
        "headers": { "anthropic-version": "2023-06-01", "x-user": "${USER}" } }
    },
    "models": {
      "big": { "provider": "openrouter", "id": "z-ai/glm-5", "context": 200000, "maxOutput": 32768,
        "reasoning": { "levels": ["low", "medium", "high"] } },
      "small": { "provider": "ollama", "id": "qwen3:8b", "vision": false },
      "fast": { "provider": "native", "id": "vendor/flash",
        "reasoning": { "off": { "param": "thinking", "value": { "type": "disabled" } } } }
    }
  }
}
```

The bare name also works wherever a handle is accepted, so `big` and `custom/big` are one model.
The [configuration reference](/reference/configuration/) lists every key.

## Limits and vision

- `context` is the window. The shim keeps every Claude Code session inside the smallest window among
  the models it can reach, so a switch mid-session never outgrows the model that answers.
- `maxOutput` is the largest `max_tokens` the provider accepts. Requests are lowered to it.
  `maxTokensParam` names the field when it is not `max_tokens`.
- `vision: false` replaces images with a text note instead of failing. Add `imageModel`, the handle
  of a model with vision, and a request whose latest message carries an image (a pasted
  screenshot, a tool result) goes there. Earlier images stay a text note, so the next turn
  returns to this model.

## Reasoning effort

`reasoning` says how a model takes effort. [Reasoning effort](/guides/reasoning-effort/) has the
details.

## Headers and the request

- A provider gets `user-agent: mmate/<version>` (never the client's), your configured `headers`,
  its own key, and only the client's headers listed in its `forwardHeaders` (default
  `["content-type"]`).
- `${VAR}` in a header comes from the environment. A `null` value drops that header.
- A header can be an object that edits the client's comma-separated list, such as
  `"anthropic-beta": { "remove": ["oauth-*"], "add": ["some-beta"] }`.
- `drop` names request fields that are never sent (default `safeguards` and `metadata`, which
  carry the working directory, git state and account ids), and `body` is JSON merged over every
  body.

## Prompt caching and sessions

`sessionHeaders` and `sessionBody` make a request carry the session's id, in the header names
and the body field (such as `prompt_cache_key`) you list. Use them for gateways that keep one
conversation on one backend, or cache by a key.

## Counting tokens

`countTokens` is `auto` (ask the provider, estimate when it fails), `estimate` (never ask) or
`forward` (relay). `openai` providers always estimate.
