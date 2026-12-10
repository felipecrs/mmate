---
title: Reasoning effort
description: Map Claude Code's effort levels onto the levels a model accepts, and measure what each level does.
sidebar:
  order: 2
---

Claude Code has five effort levels: `low`, `medium`, `high`, `xhigh` and `max`, and VS Code's model
picker shows an effort menu for a model with `reasoning` levels. Most providers grade effort on one
API only, and with levels of their own. A model's `reasoning` says how to translate.

```jsonc partial
"big": { "provider": "openrouter", "id": "z-ai/glm-5",
  "reasoning": { "levels": ["low", "medium", "high"] } }
```

| Key | Meaning |
|-----|---------|
| `levels` | What the model accepts, lowest reasoning first. A level that names one of them is sent as it is; Claude Code's other levels are spread over them by position. |
| `map` | Overrides for single levels: `{"high": "medium"}`. |
| `off` | What switches thinking off: a value for the same parameter, or `{param, value}`. |
| `param` | A dotted path in the request body. Default `output_config.effort` for the `messages` API, `reasoning_effort` for `chat` and `reasoning.effort` for `responses`. |

With no `levels` and no `map`, Claude Code's names are sent as they are. With no `off`, a request
that asks for no thinking simply leaves the level out.

## For `chat` providers

The router translates Claude Code's requests to chat completions (system blocks, text, images, tool
use and results, thinking history, and streaming with usage that follows `finish_reason`) and the
replies back, and sets the model's effort parameter from Claude Code's level. Existing translators
were not used because they drop images and thinking history, cap tools at 128 and lose the trailing
usage chunk.

The reasoning of `responses` models travels in the thinking block's signature, so it survives the
next turn.

## Measure it

```sh
mmate debug effort --model big --level low --level high --samples 3
```

sends the same task at each level, as Claude Code would (so `->` shows what the model got),
straight to the providers, and prints the median output and reasoning per cell. `-` means the
field was left out. 429s are retried. It reads your config, so nothing about a provider
lives in this repository.
