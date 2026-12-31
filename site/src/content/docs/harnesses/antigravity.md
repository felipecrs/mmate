---
title: Antigravity CLI
description: Run Google's Antigravity CLI (agy) on the models of your router, in its API-key mode.
sidebar:
  order: 4
---

```sh
mmate agy                    # agy on harnesses.agy.model, else defaultModel
mmate agy --model big        # on a model you name
mmate agy -p "what is this repository?"
```

After `mmate install shims`, typing `agy` does the same, and `MMATE_BYPASS=1 agy` runs
the real harness without mmate.

mmate uses `agy`'s API-key mode ([Using a Gemini API key](https://antigravity.google/docs/install/#using-a-gemini-api-key)): `agy` takes
a Gemini API key and base URL from `GEMINI_API_KEY` and `GOOGLE_GEMINI_BASE_URL`, which `mmate agy` points at the
router. No Google account is used, and Antigravity's subscription models are not models of the router.

For each start, mmate writes `agy-settings.json` in [the state folder](/reference/environment/#files), with the Gemini
API as the model provider and a custom model for each of yours, and passes it with `--settings`. Nothing is written to
`~/.gemini`. A `--settings` of your own is merged into it; its model provider and the models that have the same names
are mmate's.

- `/model` lists every mmate model next to Antigravity's own Gemini ones. One whose name has `?`, `#`, `\` or `%`
  is left out, with a warning, since `agy` cannot ask for it.
- A model's `context` and `vision` become its token limit and image support. A PDF goes to a model of any API, as
  [any other request's does](/reference/translation/).
- `--effort` sets the [reasoning level](/guides/reasoning-effort/), mapped to the model's own.
- `agy` runs with `--no-server`, so it never joins a shared `agy` server, which has its own settings and may be signed
  in to Google. `mmate agy --server` is refused.
- Web search does not work: `agy`'s `search_web` has Google run the search, which the router refuses. The model gets
  that error and carries on.
- Subcommands that ask no model (`agy login`, `agy mcp`, `agy plugin`, `agy update` and the like) run as they are.
- Commands that `agy` runs inherit its environment: `GEMINI_API_KEY=mmate` and the router's `GOOGLE_GEMINI_BASE_URL`.
  A program among them that calls the Gemini API goes to your router too.

## Choose a model

```jsonc partial
{ "harnesses": { "agy": { "model": "big", "models": { "gemini-3.1-flash-lite": "small" } } } }
```

Without `model`, `agy` starts on `defaultModel` ([The default model](/models/#the-default-model)).

`agy` also asks for Gemini models of its own, such as `gemini-3.1-flash-lite` for a subagent. They go to the model
`models` names for them, else to `model`, even when a provider of yours has a model with that id.

## Native mode

`mmate mode native --harness agy` runs `agy` untouched, with your Google sign-in and Antigravity's own models. The
router sees none of it, so it is not in the audit log.
