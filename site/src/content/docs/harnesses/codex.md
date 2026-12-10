---
title: Codex
description: Run the Codex CLI on any model of your router, not only OpenAI's.
sidebar:
  order: 2
---

```sh
mmate codex                    # Codex on harnesses.codex.model, else defaultModel
mmate codex -m custom/big      # on a model you name
```

Everything after `mmate codex` goes to Codex untouched. After `mmate install shims`, typing
`codex` does the same ([The `claude` CLI](/harnesses/claude-code/#the-claude-cli) has the details), and
`MMATE_BYPASS=1 codex` runs the real harness without mmate.

Codex speaks OpenAI Responses to the router. A model whose provider speaks Responses gets the
request as it is; any other model's request is translated, and the reply comes back as Responses
events, thinking included. Codex only reaches the router for mmate's models: a model the router
does not have gets a 404, never a pass-through to OpenAI.

## Choose a model

```jsonc partial
{ "harnesses": { "codex": { "model": "custom/big" } } }
```

`model` is the model Codex starts on when you pass no `-m`. Without it, `defaultModel` is used
([The default model](/models/#the-default-model)).

Codex also asks for models on its own, from its picker. `models` maps such a name to one of yours,
as it does for Claude Code:

```jsonc partial
{ "harnesses": { "codex": { "models": { "gpt-5.5": "custom/big" } } } }
```

A name that is not listed is looked up as it is.

## Your ChatGPT plan

When `codex login` has been run, its models are listed as `codex/<model>`, for Codex and every
other harness ([Credentials and logins](/models/subscriptions/#chatgpt-through-codex)).
`"sources": { "codex": false }` turns that off.
