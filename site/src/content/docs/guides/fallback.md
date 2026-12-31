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
    "big": { "provider": "openrouter", "id": "z-ai/glm-5", "fallback": ["other", "local"] },
    "other": { "provider": "openrouter", "id": "qwen/qwen3-coder" },
    "local": { "provider": "ollama", "id": "qwen3:8b" }
  }
}
```

When `big` answers 429 (rate limited), 402 (out of quota) or a 5xx, cannot be reached, or does not
start to answer within its `timeoutSeconds` (its own, else its provider's; default 300; for a request mmate translates to a chat
or Responses API that counts to the first token, not only to the headers), the same request goes to
`other`, then to `local`, and the session carries on without a pause. A failure after the reply has
started cannot fall back: the client has already seen part of it.

- A 400 is the request's fault and is returned as it is.
- A gateway that answers 424, 425, 423, 421 or 499 because its vendor failed counts as down: those are told as a
  503 (the status the gateway sent is in the `x-mmate-upstream-status` header and in `mmate logs`), so Claude Code retries
  them as it does any outage, and a `fallback` takes over. A gateway that says its vendor refused the request
  (`vendor_status_code` 4xx in the body) is returned as it is.
- The reply's `x-mmate-model` header names the model that answered.
- The failed attempts show in `mmate logs`.
- A fallback can use another provider, another API, or another source: `"fallback":
  ["opencode/anthropic/claude-sonnet-5-5"]`.

## Codex on a Responses API model

Codex's request is passed through to such a model, and falls back like any other: a fallback on a Responses
provider is passed through too, and one on another API gets the request translated.

- One provider cannot read the reasoning another encrypted. A request refused for that
  (`invalid_encrypted_content`) is sent once more without any reasoning.
- The reply has started once the provider accepts the request. A failure it sends inside the stream after that
  (`response.failed`) does not fall back.

## A model that just failed is skipped

After a model answers 429, 402 or a 5xx, or does not answer in time, later requests go to its fallback without
trying it first, so an outage costs its `timeoutSeconds` once rather than on every request.

```jsonc partial
{ "cooldownSeconds": 60 }
```

- It is skipped for the `retry-after` the provider sends, else for `cooldownSeconds` (default 60), and never for
  more than an hour. `cooldownSeconds: 0` turns this off.
- A model's own slip (a tool call written as text, a malformed one from Gemini) starts no cooldown: the provider is
  up.
- The last model of a chain is always tried, as there is nothing after it. So is a model you ask for by
  itself, with no `fallback`.
- With [`fallbackToNative`](/harnesses/claude-code/#safeguards), an alias whose models are all being skipped goes
  straight to Claude, unless the last one was rate limited or out of quota: those still do not spend your
  subscription. [Codex](/harnesses/codex/#when-your-model-fails) has the same, with its own login.
- A skipped model leaves no line in `mmate logs`: the answer shows under the model that gave it.
- It is kept in memory: a restarted router, a changed config, or a change to your Codex models tries every
  model again.

`fallback` works for every harness, since it happens in the router. For the Claude Code aliases mapped
in `harnesses.claude.models` there is also [`fallbackToNative`](/harnesses/claude-code/#safeguards), which
falls back to your Claude login and so spends your subscription. Codex has
[one of its own](/harnesses/codex/#when-your-model-fails), also on a Responses API model. For your Claude plan's own limit, see
[Carry on at Claude's usage limit](/guides/usage-limit/).
