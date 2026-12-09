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

mmate uses Copilot's own way to bring models, a `providers.json`. It writes
`copilot-providers.json` in [the state folder](/reference/environment/#files), with one provider
that speaks the Anthropic API to the router and a model for every model of your config, and starts
`copilot` with `COPILOT_PROVIDERS_CONFIG` pointing at it. The file is rewritten whenever your config
changes, and you never edit it.

- `/model` lists every mmate model, named like `GLM-5 (openrouter)`, next to GitHub's own.
- `--model` takes a handle or its alias: `mmate copilot --model big` runs `custom/big`. A model
  that is not yours, one that GitHub hosts, is left alone.
- With no `--model`, Copilot starts on `harnesses.copilot.model` or the first model.
- A model's `context`, `maxOutput` and `vision` become Copilot's token limits and image support.

```jsonc
{ "harnesses": { "copilot": { "model": "custom/big" } } }
```

`modelId` (rarely needed) is the well-known model Copilot configures its agent for (tools, prompts,
limits), whatever model answers. It is a Claude model id by default, since Copilot talks to mmate in
the Anthropic API.

While you run Copilot under mmate, the models of your own `~/.copilot/providers.json` are not
loaded, because Copilot reads one file. Run `MMATE_BYPASS=1 copilot` for them. `mmate install
copilot` installs the shim, and `mmate uninstall copilot` removes it.

Copilot CLI sessions that VS Code starts in its terminal go through the same shim. VS Code's own
chat sessions do not use it: see [VS Code](/tools/vscode/#agent-harnesses).
