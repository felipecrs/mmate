---
title: Where models come from
description: The three sources of models in mmate, the handle each one gets, and how a tool names a model.
sidebar:
  order: 1
---

mmate gets models from three sources. Each has its own section of the config and its own handle
prefix, so two models with the same name never collide.

| Source | Handle | What it is |
|--------|--------|------------|
| [opencode](/models/opencode/) | `oc/<provider>/<model>` | The models and keys of your installed opencode. Turned on with `mmate opencode on`. |
| [Codex login](/models/subscriptions/#chatgpt-through-codex) | `codex/<model>` | The models your ChatGPT plan gives the Codex CLI. Listed on their own once `codex login` has been run. |
| [Custom](/models/custom/) | `custom/<name>` | Yours: a provider that speaks one wire format, and names for models on it. |

A **handle** is what you type wherever a model is named: a `--model` flag, a setting, a `picker`
entry, a `fallback` list. The bare name of a custom model also works, as an alias, so `big` and
`custom/big` are one model.

```sh
mmate models        # every model, with its handle and what each tool maps to it
mmate check         # a one-token request to each, with the latency
```

## Wire formats

mmate translates between the format a tool speaks and the one a provider speaks. A provider's
`format` says what the provider takes:

| `format` | The provider takes | Used for |
|----------|--------------------|----------|
| `anthropic` | Anthropic Messages, at `<baseUrl>/v1/messages` | Anthropic, and gateways that copy it. No translation for Claude Code. |
| `openai` | OpenAI chat completions, at `<baseUrl>/chat/completions` | OpenRouter, Ollama, vLLM and most gateways. Requests and replies are translated. |
| `responses` | OpenAI Responses | The ChatGPT backend, and Responses-only gateways. |

Claude Code speaks Anthropic Messages to the router, and Codex speaks OpenAI Responses. Either can
reach a model of any format.

## Credentials

A provider names where its key comes from: an environment variable (`apiKeyEnv`), a stored
credential (`credential`), or neither for a local server. [Subscriptions and keys](/models/subscriptions/)
covers the stored ones. A key is sent to the provider it belongs to, and nowhere else.
