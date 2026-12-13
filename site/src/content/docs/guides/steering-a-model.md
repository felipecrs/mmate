---
title: Steering a model
description: Tell a model that handles Claude Code's tools less well how to work with them, and measure whether it helped.
sidebar:
  order: 3
---

Claude Code's prompt and tools are written for Claude. Other models call them correctly: in mmate's
tool call benchmark, seven non-Claude models made no call that broke a tool's schema. Some look around first,
though: they run `ls` or `Glob` where you named the command, and Claude would run it. That costs a turn.

`instructions` adds text at the end of the system prompt of every request that carries tools. It is off
until you set it, on a provider or on one model:

```jsonc
{
  "providers": {
    "openrouter": {
      "api": "chat",
      "baseUrl": "https://openrouter.ai/api/v1",
      "auth": { "credential": "openrouter" },
      "models": {
        "deepseek/deepseek-v4.1-flash": {
          "instructions": "Act directly. When the user names the file, the change or the command, make that tool call now instead of exploring first. Read a file only when you need its contents, and always before you edit it."
        }
      }
    }
  }
}
```

- A model's `instructions` replaces its provider's. An empty string turns the provider's off for that model.
- A request without tools (a title, a summary, a completion), or with `tool_choice` set to `none`, is sent
  as it came. So is what Codex sends a provider that speaks `responses`, which goes through as it is.
- Only Claude Code's request was measured. VS Code sends no system prompt, so there the text is all of it.
- A lower temperature is a plain `"body": { "temperature": 0.2 }` on the model or provider.

## Does it help?

It depends on the model. Passes out of the 48 original cases of the [tool call benchmark](https://github.com/felipecrs/mmate/tree/master/bench/toolcalls)
(the text was written after seeing their failures) and the 15 `heldout` cases written after it:

| Model | 48 without | 48 with | 15 without | 15 with |
|---|---|---|---|---|
| DeepSeek V4.1 Flash | 39 | 42 | 9.3 | 10.3 |
| MiniMax M3 | 40.8 | 44.5 | 12.3 | 13 |
| GLM-5.3-Flash | 45.5 | 46.5 | 12.3 | 13.5 |

The two that looked first gain a few cases; GLM-5.3-Flash was already fine and moved by a case. DeepSeek
V4.1 Flash's three runs equal its best run without the text, so its gain is likely, not certain. A
temperature of 0.2 helped MiniMax M3 (44 of 48) and did nothing for DeepSeek V4.1 Flash. One run of the
benchmark moves by a case or two, MiniMax M3 by four, so test your own model before you keep a setting.

## Measure your own model

```powershell
$env:BENCH_MODELS = "provider/openrouter/deepseek/deepseek-v4.1-flash"
$env:BENCH_FORCE = "1"       # ask again even where an answer is recorded
$env:BENCH_VARIANT = "as-is" # keeps this setting's answers apart
mise run bench-toolcalls     # three times
```

Then put the setting in your config, change `BENCH_VARIANT` to `with`, and run it three times more. Compare
the passes. The records do not know what is in your config, which is why the variant name and
`BENCH_FORCE` matter: without them the second run only reads back the first. The
[benchmark's README](https://github.com/felipecrs/mmate/tree/master/bench/toolcalls) says how it works. A run of 48 cases
costs, by token counts at OpenRouter's prices, a few cents for a cheap model and about 40 cents for the
dearest one we ran.

The [configuration reference](/reference/configuration/) lists the key. The decision and its evidence are
[ADR 0024](https://github.com/felipecrs/mmate/blob/master/docs/adr/0024-a-model-can-be-told-how-to-use-the-tools.md).
