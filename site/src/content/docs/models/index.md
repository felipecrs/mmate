---
title: Where models come from
description: The three sources of models in mmate, the name each model gets, and how a harness names a model.
sidebar:
  order: 1
---

mmate gets models from three sources. Each puts its prefix on its models' names, so two models
with the same name never collide.

| Source | Model names | What it is |
|--------|-------------|------------|
| [Your models](/models/custom/) | `custom/<name>` | The `providers` and `models` of your config. |
| [opencode](/models/opencode/) | `oc/<provider>/<model>` | The models and keys of your installed opencode. On with `mmate opencode on` (`sources.opencode`). |
| [Codex login](/models/subscriptions/#chatgpt-through-codex) | `codex/<model>` | The models your ChatGPT plan gives the Codex CLI. On when `codex login` has run (`sources.codex`). |

A model's name is what you type wherever a model is named: a `--model` flag, `defaultModel`, a
`fallback` list, a harness's settings. Your own models also have a short name, the key you gave them,
so `big` and `custom/big` are one model.

```sh
mmate models        # every model, with its provider, upstream id, context window and whether its key is there
mmate check         # a short request to each model the config points at; --all checks every model
```

## The default model

A harness started without a model starts on its own `model` setting (`harnesses.codex.model`, for
example), else on `defaultModel`. Claude Code is the exception: it starts on its own model unless
`harnesses.claude.model` names one. With neither, mmate takes the first of your own models, a large
one before a small one, and only when you have none, the first model of a source.

## APIs

A provider's `api` says which API it speaks. mmate translates between that and the API the harness
speaks:

| `api` | The provider takes | Used for |
|-------|--------------------|----------|
| `messages` | The Anthropic Messages API, at `<baseUrl>/v1/messages` | Anthropic, and gateways that copy it. No translation for Claude Code. |
| `chat` | OpenAI chat completions, at `<baseUrl>/chat/completions` | OpenRouter, Ollama, vLLM and most gateways. Requests and replies are translated. |
| `responses` | OpenAI Responses, at `<baseUrl>/responses` | The ChatGPT backend, and Responses-only gateways. |

Claude Code and Copilot CLI speak the Messages API to the router, and Codex speaks Responses. Each
can reach a model on any API.

## Credentials

A provider's `auth` says where its key comes from:

- `"credential": "openrouter"`: a key you stored with `mmate auth add openrouter`, or a login
  mmate reads ([Credentials](/models/subscriptions/)). This works however the router was started.
- `"env": "OPENROUTER_API_KEY"`: an environment variable of the router's process. A router that
  Claude Desktop or VS Code started does not see your shell's variables, so prefer a credential.
  When both are set, the variable wins while it is set.
- Neither, for a local server that needs no key.

A key is sent to the provider it belongs to, and nowhere else.
