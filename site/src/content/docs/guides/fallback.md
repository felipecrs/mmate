---
title: Fallback models
description: Keep a session going when a model is rate limited, out of quota or down, by naming the models to try next.
sidebar:
  order: 1
---

A rate limit stops a turn. A model can name others to try:

```jsonc
{
  "providers": {
    "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } },
    "ollama": { "api": "chat", "baseUrl": "http://localhost:11434/v1" }
  },
  "models": {
    "big": { "provider": "openrouter", "id": "z-ai/glm-5", "fallback": ["custom/other", "custom/local"] },
    "other": { "provider": "openrouter", "id": "qwen/qwen3-coder" },
    "local": { "provider": "ollama", "id": "qwen3:8b" }
  }
}
```

When `big` answers 429 (rate limited), 402 (out of quota) or a 5xx, or cannot be reached, the same
request goes to `custom/other`, then to `custom/local`, and the session carries on without a pause.

- A 400 is the request's fault and is returned as it is.
- The reply's `x-mmate-model` header names the model that answered.
- The failed attempts show in `mmate logs`.
- A fallback can use another provider, another API, or another source: `"fallback":
  ["oc/anthropic/claude-sonnet-5-5"]`.

`fallback` works for every harness, since it happens in the router. For the Claude Code aliases mapped
in `harnesses.claude.models` there is also [`fallbackToClaude`](/harnesses/claude-code/#safeguards), which
falls back to your Claude login and so spends your subscription.
