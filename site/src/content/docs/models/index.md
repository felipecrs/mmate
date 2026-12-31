---
title: Where models come from
description: The three sources of models in mmate, the name each model gets, and how a harness names a model.
sidebar:
  order: 1
---

mmate gets models from three sources. Models a source makes up carry its prefix, so two models
with the same name never collide.

| Source | Model names | What it is |
|--------|-------------|------------|
| [Your providers](/models/custom/) | `provider/<provider>/<id>` | What each provider of your config lists, plus what its `models` add. Your own `models` entries are named as you like, with no prefix. |
| [opencode](/models/opencode/) | `opencode/<provider>/<model>` | The models and keys of your installed opencode. On with `mmate opencode on` (`sources.opencode`). |
| [Codex login](/models/subscriptions/#chatgpt-through-codex) | `codex/<model>` | The models your ChatGPT plan gives the Codex CLI. On when `codex login` has run (`sources.codex`). |

A model's name is what you type wherever a model is named: a `--model` flag, `defaultModel`, a
`fallback` list, a harness's settings. A key of your `models` is a name you choose, with no prefix
and no reserved word, and it may hold a `/`. If it is the name of a model that already exists, it
changes that model instead of adding one.

```sh
mmate models        # every model, with its provider, upstream id, context window and whether its key is there
mmate refresh       # read opencode and every provider's model list again, now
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
| `gemini` | Google's Gemini API ([`generateContent`](https://ai.google.dev/api/generate-content)), at `<baseUrl>/models/<model>` | [Google's own API](/models/custom/#google-gemini) and gateways that serve it. Requests and replies are translated. |

Claude Code and Copilot CLI speak the Messages API to the router, Codex speaks Responses, and `agy`
Google's Gemini API. Each can reach a model on any API.

## Credentials

A provider's `auth` says where its key comes from:

- `"credential": "openrouter"`: a key you stored with `mmate auth add openrouter`, or a login
  mmate reads ([Credentials](/models/subscriptions/)). This works however the router was started.
- `"env": "OPENROUTER_API_KEY"`: an environment variable of the router's process. A router that
  Claude Desktop or VS Code started does not see your shell's variables, so prefer a credential.
  When both are set, the variable wins while it is set.
- Neither, for a local server that needs no key.

A key is sent to the provider it belongs to, and nowhere else.
