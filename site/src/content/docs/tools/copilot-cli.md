---
title: GitHub Copilot CLI
description: Run the GitHub Copilot CLI on the models of your router.
sidebar:
  order: 3
---

```sh
mmate copilot          # Copilot CLI, on harnesses.copilot.model or the first model
mmate shim add         # so that typing `copilot` does the same
```

mmate starts `copilot` with its `COPILOT_PROVIDER_*` variables pointed at the router, as the
Anthropic API.

```jsonc
{ "harnesses": { "copilot": { "model": "custom/big" } } }
```

- `model` is the handle Copilot starts on when you pass no `--model`. Without it, the first model
  is used.
- `modelId` (rarely needed) is the well-known model Copilot configures its agent for (tools, prompts, limits),
  whatever model answers. It is a Claude model id by default, since Copilot talks to mmate in the
  Anthropic API.

`MMATE_BYPASS=1 copilot ...` runs the real tool without mmate. `mmate install copilot` installs the
shim; `mmate uninstall copilot` removes it.

Copilot CLI sessions that VS Code starts are covered by the same shim.
