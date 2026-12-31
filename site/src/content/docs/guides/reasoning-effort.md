---
title: Reasoning effort
description: Map Claude Code's effort levels onto the levels a model accepts, and measure what each level does.
sidebar:
  order: 2
---

Claude Code has five effort levels: `low`, `medium`, `high`, `xhigh` and `max`, and VS Code's model
picker shows an effort menu for a model with `reasoning` levels, as [Copilot CLI](/harnesses/copilot-cli/) does for most of them. Most providers grade effort on one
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
| `param` | A dotted path in the request body. Default `output_config.effort` for the `messages` API, `reasoning_effort` for `chat`, `reasoning.effort` for `responses` and `generationConfig.thinkingConfig.thinkingLevel` for `gemini`. |
| `effort` | Pins the effort of every request, whatever it asks for (see below). |

With no `levels` and no `map`, Claude Code's names are sent as they are. With no `off`, a request
that asks for no thinking simply leaves the level out.

## Pin the effort

Some slots take a model name and nothing else: VS Code's `chat.utilityModel` and
`chat.utilitySmallModel`, opencode's build agent, Auto mode's judge. Whatever effort the request
carries is what runs, and a slot with no picker carries none. A model with `effort` is sent that effort
on every request, so a second entry for the same upstream model is "this model, always at low effort"
or "never thinking", and a model of its own in every picker:

```jsonc partial
"big-low": { "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5 low",
  "reasoning": { "levels": ["low", "medium", "high"], "effort": "low" } },
"big-off": { "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5 off",
  "reasoning": { "off": "none", "effort": "off" } }
```

- `effort` is a level of the model's own or one of Claude Code's (translated through `levels` and
  `map`), or `off`, which sends what `off` says and needs `off` to be set.
- It wins over the level a request carries, and the effort menu is not shown for the model.
- A provider with no way to switch thinking off ignores `off`: pin `low` for it instead. Sweep the
  levels of the base model with [`mmate debug effort`](#measure-it), since a pinned entry sends one.

## For `chat` providers

The router translates Claude Code's requests to chat completions (system blocks, text, images, tool
use and results, thinking history, and streaming with usage that follows `finish_reason`) and the
replies back, and sets the model's effort parameter from Claude Code's level. Existing translators
were not used because they drop images and thinking history, cap tools at 128 and lose the trailing
usage chunk.

The reasoning of `responses` models travels in the thinking block's signature, so it survives the
next turn.

## Measure it

`mmate probe MODEL` measures each level your provider accepts (three requests each, at temperature 0). A
server can take a level's name and think no harder for it. When a level is ignored or out of order, or
`off` does not work, the probe says so and suggests the `levels`, `map` and `off` to use.

To read the numbers yourself:

```sh
mmate debug effort --model big --level low --level high --samples 3
mmate debug effort --model big --values low,high,minimal
```

The first sends the same task at each level as Claude Code would, so `->` shows what the model got. The
second sends each value as it is in the model's reasoning parameter, to find which names a provider honors.
Both go straight to the providers and print the median output and reasoning per cell. `-` means the field
was left out. 429s are retried. They read your config, so nothing about a provider lives in this repository.

Requests are sent at temperature 0, since temperature changes how much a model thinks. A model that
refuses it, or a config that drops it, is sent none, and the row says so. `--temperature default` leaves it
out too.
