---
title: GitHub Copilot CLI
description: Run the GitHub Copilot CLI on the models of your router.
sidebar:
  order: 3
---

```sh
mmate copilot                       # Copilot on harnesses.copilot.model, else defaultModel
mmate copilot --model big    # on a model you name
```

After `mmate install shims`, typing `copilot` does the same, and `MMATE_BYPASS=1 copilot` runs
the real harness without mmate.

mmate uses Copilot's own way to bring models, a `providers.json`. It writes
`copilot-providers.json` in [the state folder](/reference/environment/#files), with one provider
that speaks the Anthropic Messages API to the router and an entry for each of your models, and
starts `copilot` with `COPILOT_PROVIDERS_CONFIG` pointing at it. The file is rewritten on each start,
and you never edit it.

- `/model` lists every mmate model next to GitHub's own, named like `GLM-5 · big`: the
  model's `name`, then the model.
- `--model` takes a model or its short name: `mmate copilot --model big` runs `big`. A model
  GitHub hosts is left alone and goes to GitHub as usual. The router has no pass-through: a model
  it does not have gets a 404.
- A model's `context`, `maxOutput` and `vision` become Copilot's token limits and image support. A model with
  `vision: false` and an [`imageModel`](/models/custom/#limits-and-vision) counts as one that takes images: the router
  hands them to that model.
- A model's [`reasoning.levels`](/guides/reasoning-effort/) become the efforts Copilot offers for it, in `/model`
  and `--reasoning-effort`. Only `low`, `medium`, `high`, `xhigh` and `max` are listed: Copilot would send
  `minimal` as `high`, and `none` turns thinking off without naming an effort. A model with a pinned `effort`
  offers no choice.
- Neither does a Claude before 4.6, which has
  [no adaptive thinking](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration),
  or one with no version number, whether its id or its `family` says so. On a `messages` provider only a Claude 4.6
  or later offers one, so give an id that does not read as one, such as `databricks-claude-opus-4-8`, a `family`
  (`claude-opus-4.8`).
- With nothing chosen, Copilot picks a level itself for a model it knows, and sends it: `medium` for `gpt-5.4`,
  `gpt-5.5` and `claude-opus-4.6`, and `low` for `gemini-3-pro` with levels `low` and `high`, although
  [Gemini's own default is `high`](https://ai.google.dev/gemini-api/docs/thinking). Choose a level, or pin one
  with `reasoning.effort`.
- Claude 4.6 to 4.8 with `levels`, on a `messages` provider under an id Copilot does not know
  (`us.anthropic.claude-sonnet-4-6`), are asked for adaptive thinking on every request, which turns their thinking
  on.

## Choose a model

```jsonc partial
{ "harnesses": { "copilot": { "model": "big" } } }
```

Without `model`, Copilot starts on `defaultModel` ([The default model](/models/#the-default-model)).

Copilot configures its agent (tools, prompts, limits) for a well-known model, the family. mmate
derives each model's family from its upstream id, so `z-ai/glm-5` is `glm-5`. A model's `family`
overrides that guess, and `harnesses.copilot.family` sets one family for every model that sets none.

## Your own providers.json

While Copilot runs under mmate, the models of your own `~/.copilot/providers.json` are not loaded,
because Copilot reads one file. `MMATE_BYPASS=1 copilot` runs it with them.

Copilot CLI sessions that VS Code starts in its terminal go through the same shim. VS Code's own
chat does not: see [VS Code](/harnesses/vscode/#agent-harnesses).
