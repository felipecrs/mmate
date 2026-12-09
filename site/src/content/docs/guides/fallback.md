---
title: Fallback models
description: Keep a session going when a model is rate limited, out of quota or down, by naming the models to try next.
sidebar:
  order: 1
---

A rate limit stops a turn. A model can name others to try:

```jsonc
{
  "custom": {
    "providers": { "p": { "format": "anthropic", "baseUrl": "https://api.anthropic.com", "credential": "claude-code" } },
    "models": {
      "big": { "provider": "p", "id": "claude-opus-4-8", "fallback": ["other", "free"] },
      "other": { "provider": "p", "id": "claude-sonnet-4-6" },
      "free": { "provider": "p", "id": "claude-haiku-4-5" }
    }
  }
}
```

When `big` answers 429 (rate limited), 402 (out of quota) or a 5xx, or cannot be reached, the same
request goes to `other`, then to `free`, and the session carries on without a pause.

- A 400 is the request's fault and is returned as it is.
- The reply's `x-mmate-model` header names the model that answered.
- The failed attempts show in `mmate logs`.
- A fallback can use another provider, another format, or another source: `"fallback":
  ["oc/anthropic/claude-sonnet-4-6"]`.

`fallback` works for every tool, since it happens in the router. For Claude Code's delegate models
there is also [`fallbackToClaude`](/tools/claude-code/#safeguards), which falls back to your Claude
login and so spends your subscription.
