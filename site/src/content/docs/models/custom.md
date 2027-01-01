---
title: Your providers and models
description: Define a provider, let mmate discover its models, and set limits, vision, reasoning levels and fallbacks.
sidebar:
  order: 2
---

A **provider** is one endpoint: the API it speaks and where its key comes from. Define one and mmate
asks it which models it has, so each of them is a model with no further entry. A **model** entry is
only for what you want to change, or for a model the provider does not list.

```jsonc
{
  "providers": {
    "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } },
    "ollama": { "api": "chat", "baseUrl": "http://localhost:11434/v1" },
    "gateway": { "api": "messages", "baseUrl": "https://llm.example.com", "auth": { "env": "LLM_KEY" },
      "discover": false, "headers": { "x-user": "${USER}" },
      "models": { "vendor/flash": { "reasoning": { "off": { "param": "thinking", "value": { "type": "disabled" } } } } } }
  },
  "models": {
    "big": { "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5", "context": 200000, "maxOutput": 32768,
      "reasoning": { "levels": ["low", "medium", "high"] }, "fallback": ["provider/gateway/vendor/flash"] }
  }
}
```

After `mmate refresh`, a key that is the name of a discovered model changes it:

```jsonc partial
{ "models": { "provider/ollama/qwen3:8b": { "vision": false, "imageModel": "big" } } }
```

A model or server you do not know yet: `mmate probe NAME` finds what is odd about it and the config that
fixes it ([An odd model](/guides/odd-model/)).

The quickest way is [the dashboard](/guides/dashboard/#providers-and-keys): `mmate`, the **Providers**
tab, `a`, OpenRouter, paste the key. By hand, store the key once with `mmate auth add openrouter`,
then run `mmate refresh`. The [configuration reference](/reference/configuration/) lists every key.

## Where a model's facts come from

From lowest to highest, each layer overrides the one before:

1. **Discovery.** mmate asks each provider `GET <baseUrl>/models` (`<baseUrl>/v1/models` for the
   Messages API) at `mmate refresh`, when the router starts and every six hours, and keeps the answer.
   What it reads depends on the provider: OpenRouter gives the context window, the output limit and
   whether images are taken; Anthropic gives limits, images and effort levels; most OpenAI-style
   gateways give only the id. Anything the answer lacks stays unknown, and nothing is refused for
   lacking it: an unknown context window is assumed to be 128,000 tokens, which `mmate models` shows
   as `~128000`.
2. **The provider's `models`.** An entry by upstream id adds to the discovered models and sets what
   you know. For a provider with no list endpoint, set `"discover": false` and list its models here.
3. **Your `models`.** A key that is the name of a model (`provider/ollama/qwen3:8b`, or an
   `opencode/` or `codex/` one) changes the fields it sets. A key that is not needs a `provider` and
   an `id`, and is a model of yours under the name you chose. It starts from that model as 1 and 2,
   opencode or the Codex login list it, with your changes under the model's own name, and takes
   nothing from the other names you chose. A key that gives both a `provider` and an `id` replaces
   the model it names.

If the list cannot be read, the last one is used and `mmate check` shows the error. A provider with
no list yet and no models says so too. A setting that names a discovered model before its first
list exists is refused with "run `mmate refresh`".

## Names

- A provider's model is `provider/<provider>/<id>`, such as `provider/openrouter/z-ai/glm-5`.
- A key of `models` is the name, whatever you write.
- `id` is the upstream id: the provider's own name for the model.
- `name` is what harnesses show, next to the model: `GLM-5 · big`. Without it, the name the provider
  gave, else the last part of the upstream id.
- `family` is the well-known model this one answers as, which Copilot and VS Code tune their prompts
  and tools for. mmate derives it from the upstream id; set it when that guess is wrong.

## Limits and vision

- `context` is the window in tokens. Claude Code is told to compact before the conversation
  outgrows it.
- `maxOutput` is the largest `max_tokens` the provider accepts. Requests are lowered to it.
  `maxTokensParam` names the field when it is not `max_tokens`.
- `vision: false` replaces images with a text note instead of failing. With `imageModel`, a request
  whose current turn carries an image (a pasted screenshot, a tool result, even with a hook's
  message after it) goes to that model instead. Earlier images stay a text note, so the next turn returns to this model.

## Reasoning effort

`reasoning` says how the model takes effort. [Reasoning effort](/guides/reasoning-effort/) has the
details.

## Headers and the request

- A provider gets `user-agent: mmate/<version>` (never the harness's), your `headers`, its own key, and
  only the harness's headers listed in its `forwardHeaders` (default `["content-type"]`). A `messages`
  provider also gets `anthropic-version: 2023-06-01`, unless your `headers` say otherwise.
- `${VAR}` in a header comes from the router's environment. A `null` value drops that header.
- A header can be an object that edits the harness's comma-separated list, such as
  `"anthropic-beta": { "remove": ["oauth-*"], "add": ["some-beta"] }`.
- `drop` names request fields that are never sent (default `safeguards` and `metadata`, which
  carry the working directory, git state and account ids), and `body` is JSON merged over every
  request body. A model's own `drop` and `body` override the provider's. Leaving `safeguards` out of `drop` can
  make a provider [trusted to review its own tool calls](/guides/auto-mode/#who-reviews): it also needs the
  harness's beta header, which a header edit like the one above, or the `claude-code` login, already sends.
- `timeoutSeconds` (default 300) is how long the provider may take to start answering: for a request mmate
  translates to another API, to the first token of a streamed reply (or to the whole reply when it
  is not streamed), since OpenRouter answers at once and only sends comments while it waits for a host. An
  error or a clean end that comes before the first token ends the request at once. Either way it ends as an
  error status, and a `fallback` takes over. An error's body has the same time to arrive. A model that thinks for
  minutes before it streams anything needs more.
  A model's own `timeoutSeconds` replaces the provider's, so a small model with a `fallback` can switch over
  sooner than a large one on the same provider.

## Google Gemini

Store a key from [Google AI Studio](https://aistudio.google.com/apikey) with `mmate auth add gemini`:

```jsonc partial
"providers": {
  "gemini": { "api": "gemini", "baseUrl": "https://generativelanguage.googleapis.com/v1beta",
    "auth": { "credential": "gemini" } }
},
"models": {
  "flash": { "provider": "gemini", "id": "gemini-3.8-flash",
    "reasoning": { "levels": ["low", "medium", "high"] } }
}
```

- `baseUrl` ends with the version. mmate adds `/models/<model>:generateContent`, or `:streamGenerateContent` for a
  streamed reply, and sends the key in `x-goog-api-key` (`auth.header` names another header, such as `authorization`
  for a bearer token).
- Set `reasoning` for thought summaries, and for Claude Code's effort level to reach the model, as
  [`thinkingLevel`](https://ai.google.dev/gemini-api/docs/thinking). Which levels a model takes differs.
- A tool turn that another model wrote goes without its
  [thought signature](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures), which
  [Translation](/reference/translation/#gemini) explains.

## Prompt caching and sessions

`sessionHeaders` and `sessionBody` make a request carry the session's id, in the headers and the
body field (such as `prompt_cache_key`) you name. Use them for gateways that keep one conversation on
one backend, or cache by a key.

`cacheControl: true` passes Anthropic's `cache_control` markers on to a `chat` provider as content
parts, for providers that take them (OpenRouter does, for Anthropic and Gemini models). Without it
the markers are left out, and the audit log says so (`dropped`). Codex and VS Code chats mark nothing, so the
router marks their requests; without `cacheControl` those markers aren't sent either. With it they go on text, images,
tool results and tool definitions.
[Translation](/reference/translation/) lists what else a translated request loses.

## Counting tokens

`countTokens` says how Claude Code's token counts are answered: `auto` asks the provider and counts
locally when it fails, `local` never asks, `provider` relays the provider's answer. Providers on the
`chat`, `responses` and `gemini` APIs are always counted locally.
