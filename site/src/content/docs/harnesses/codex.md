---
title: Codex
description: Run the Codex CLI on any model of your router, not only OpenAI's.
sidebar:
  order: 2
---

```sh
mmate codex                    # Codex on harnesses.codex.model, else defaultModel
mmate codex -m big      # on a model you name
```

Everything after `mmate codex` goes to Codex untouched. After `mmate install shims`, typing
`codex` does the same ([The `claude` CLI](/harnesses/claude-code/#the-claude-cli) has the details), and
`MMATE_BYPASS=1 codex` runs the real harness without mmate.

Codex speaks OpenAI Responses to the router. A model whose provider speaks Responses gets Codex's
request with only your config applied: its id, `body`, `drop`, `replace`, `maxOutput`, `vision: false`,
`imageModel` and a pinned `effort` (not `instructions`). Codex's `prompt_cache_key` stays its own. `maxOutput`
only lowers a `max_output_tokens` the request has, and Codex 0.180.0 sends none, so it caps nothing for Codex.

Any other model's request is translated, and the reply comes back as Responses events, thinking included. In `on`
mode Codex only reaches the router for mmate's models: a model the router does not have gets a 404, never a
pass-through to OpenAI. [Native](#native-codex-on-its-own-login) is the way to use Codex's own models.

Codex marks nothing for [Anthropic's prompt cache](https://platform.claude.com/docs/en/build-with-claude/prompt-caching), so the router marks each request to a `messages`
provider, or to a `chat` provider with `cacheControl: true`. On a Claude model that caches the instructions
and the end of the conversation for five minutes.

Codex shows a Claude model's reasoning too. It asks for a summary of it with each request to a model under a name of
yours, so the router asks Claude for its thinking, summarized
([`display: "summarized"`](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration)),
on any `messages` provider:

| Claude | What asking changes |
|---|---|
| 5 and later | It thinks anyway, and now the summary shows. The cost is the same. |
| 4.6, 4.7 and 4.8 | It thinks only when asked, so this turns thinking on, which costs more. |
| 4.5 and earlier | Nothing: they refuse the request, so there is no summary. |

To turn it off, set `model_reasoning_summary = "none"` in Codex's `config.toml`, or add `thinking` to the model's
[`drop`](/models/custom/), which takes it out for every harness. A `drop` of your own replaces the default, so keep
the default's fields in it, which carry your working directory and account ids:
`"drop": ["safeguards", "metadata", "thinking"]`. The same line is the cure when a gateway refuses `thinking` or
`display` for a Claude id.

On 4.6 to 4.8 an effort of `none` keeps thinking off too, so there is no summary. You set it with
`model_reasoning_effort`, and Codex's `/model` sets it for a model that lists no `reasoning.levels`. A pinned
`reasoning.effort` wins over Codex's: with a level pinned, `none` does not keep thinking off.

A `thinking` in the `body` of the model or its provider keeps what you wrote: the router only adds the `display`, if
you set none and the type takes one. Under a name of Codex's own (`harnesses.codex.models`), Codex asks for a summary
only when you set `model_reasoning_summary`.

`codex exec --output-schema` reaches your model too. Claude takes a
[subset of JSON Schema](https://platform.claude.com/docs/en/build-with-claude/structured-outputs/schema-rules#unsupported-features),
so there a schema with `minimum`, `oneOf` and the like is a 400 that says so. A `chat` provider that refuses a
schema is asked again without it ([Translation](/reference/translation/)).

## Choose a model

```jsonc partial
{ "harnesses": { "codex": { "model": "big" } } }
```

`model` is the model Codex starts on when you pass no `-m`. Without it, `defaultModel` is used
([The default model](/models/#the-default-model)).

Codex also asks for models on its own, from its picker. `models` maps such a name to one of yours,
as it does for Claude Code:

```jsonc partial
{ "harnesses": { "codex": { "models": { "gpt-5.5": "big" } } } }
```

A name that is not listed is looked up as it is.

## The model picker

`/model` lists your models first, then those of Codex's own that something answers. Each of yours has:

- its context window (`context`, else 128,000 tokens), so Codex compacts before the model is full;
- the effort levels of its `reasoning.levels`, or the pinned `effort` alone. With neither, a name Codex knows (like
  `codex/<model>`) keeps Codex's levels, a `messages` model is asked for no effort, and any other offers `medium`.

A name of Codex's own that one of yours answers (through `models`, or by its upstream id) gets that model's window
and levels, but never more than Codex gives it: in `native` mode Codex's own model answers it. A `codex/<model>` of
your ChatGPT plan that the plain name already picks is listed once, under that name.

A name in this list that a `messages`, `chat` or `gemini` provider answers has Codex's `tool_search` turned off,
so the model is given your MCP tools directly, and with a ChatGPT sign-in your app connectors' tools too. Without
that, under `gpt-5.5` it would have none. Codex's models from `gpt-5.6` on run in code mode, reach those tools
through `exec` and are left as they are. A session started in `native` mode and switched to `on`, and a model
picked by an upstream id such as `-m openai/gpt-5.5`, can still have none under `gpt-5.5`
([translation](/reference/translation/)).

`mmate codex` writes the list to `codex-models.json` in its state folder and names it with
[`-c model_catalog_json`](https://learn.chatgpt.com/codex/model-catalogs), with Codex's own models taken from
`codex debug models --bundled`. It is read when Codex starts, so a model you add shows in the next session. It
replaces a `model_catalog_json` of your `config.toml`; one you pass on the command line wins. In `native` mode
it is not set, and Codex lists what it would alone.

Codex saves a pick in `~/.codex/config.toml`. `mmate codex` still starts on `codex.model` or `defaultModel`,
but Codex without mmate (and `native` or `off` mode) starts on the saved name and cannot reach one of yours:
pick one of Codex's there.

## Native: Codex on its own login

```sh
mmate mode native --harness codex      # every Codex session
mmate mode native --session ID         # one session
```

In `native` mode the router sends the model Codex asked for to Codex's own login, through the
router so the audit log still sees it: to your ChatGPT plan (`codex/<model>`) when you signed in
with `codex login`, or to the OpenAI API with the key `codex login --with-api-key` stored. Nothing is
mapped, and a `models` entry that moves `codex/<name>` to another provider, which `native` mode
followed before, is skipped too. A session with no Codex login, or a ChatGPT login whose model list
lacks the name, is refused with a message, never answered by one of your models. A new `mmate codex`
in this mode adds no `model=`, so Codex starts on the model it would have chosen alone.
`mmate mode off` skips the router altogether. It takes effect from the next request, so a running
session can switch.

## When your model fails

A model that fails goes to its [`fallback`](/guides/fallback/) list. With nothing left there it is an error in Codex,
unless you let Codex's own login answer instead:

```jsonc partial
{ "harnesses": { "codex": { "models": { "gpt-5.5": "big" }, "fallbackToNative": true } } }
```

`gpt-5.5` then goes to `big`, and to your ChatGPT plan (or the OpenAI API key of `codex login --with-api-key`) when
`big` cannot answer. It is off by default because it spends that plan or key unasked.

- It is only for the names in `models`, since another name has no model of Codex's behind it. Start on one with
  `mmate codex -m gpt-5.5`, or pick it with `/model`: a session on `codex.model` or `defaultModel` gets none.
- It steps in when the model, or the last of its `fallback` list, answers a 5xx, cannot be reached or does not
  start to answer in time, and on a 404 from a model with no list. A 429 stays an error, and so does a reply that
  fails after it started.
- After a 5xx, no connection or a timeout, requests go straight to Codex's login for
  [a short while](/guides/fallback/#a-model-that-just-failed-is-skipped).
- With no `codex login`, or a ChatGPT login whose model list lacks the name, your model's error stays, and
  `mmate doctor` says which names have nothing to fall back to. An API-key login has no list: the name goes to the
  OpenAI API, and Codex gets its answer, error or not.
- The conversation goes along without the reasoning of a model on a `messages`, `chat` or `gemini` API, which OpenAI
  cannot read, and such a model gets none of OpenAI's when it answers again.
- Between OpenAI and a Responses provider, reasoning goes as it is, since one's cannot be told from the other's. When
  it is refused (`invalid_encrypted_content`), the request is sent again without any reasoning. Codex keeps what was
  refused in the conversation, so every later turn is sent twice in the same way.

`mmate logs` shows the failed request and the one that answered in its place.

## Your ChatGPT plan

When `codex login` has been run, its models are listed as `codex/<model>`, for Codex and every
other harness ([Credentials and logins](/models/subscriptions/#chatgpt-through-codex)).
`"sources": { "codex": false }` turns that off.
