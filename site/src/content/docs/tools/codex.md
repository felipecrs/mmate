---
title: Codex
description: Run the Codex CLI on any model of your router, not only OpenAI's.
sidebar:
  order: 2
---

Codex speaks OpenAI Responses to the router, at `/v1/responses`. A model whose provider speaks
Responses gets the request as it is. Any other model is reached through the Anthropic path and
answered in Responses events, thinking included.

```sh
mmate codex            # Codex, on harnesses.codex.model or the first model
mmate shim add         # so that typing `codex` does the same
```

`MMATE_BYPASS=1 codex ...` runs the real tool without mmate.

## Pick the model

```jsonc
{ "harnesses": { "codex": { "model": "custom/big" } } }
```

`model` is the handle Codex starts on when you pass no `-m`. Without it, the first model of
`mmate models` is used.

## Your ChatGPT plan

When `codex login` has been run, its models are listed as `codex/<model>` with no further config
([Subscriptions and keys](/models/subscriptions/#chatgpt-through-codex)). `harnesses.codex.login:
false` turns that off.

## Install

`mmate install codex` installs the shim; `mmate uninstall codex` removes it.
