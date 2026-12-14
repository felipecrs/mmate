---
title: Steering a model
description: Tell a model that handles Claude Code's tools less well how to work with them, make a slow one think less, and measure whether it helped.
sidebar:
  order: 3
---

Claude Code's prompt and tools are written for Claude. Other models call them correctly: in mmate's
tool call benchmark, seven non-Claude models made no call that broke a tool's schema. Some look around first,
though: DeepSeek V4.1 Flash ran `ls` or `Glob` where the command was named on 8 of 48 cases, Claude Haiku 5.5 on 2.
That costs a turn.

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
- A request without tools (a title, a summary and a completion usually carry none), or with `tool_choice` set
  to `none`, is sent as it came. So is what Codex sends a provider that speaks `responses`, which goes through as it is.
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
On the 15 cases the text never saw, both gain about a case (DeepSeek V4.1 Flash 11, 10, 10 against 8 to 10; MiniMax
M3 13, 13 against 11 to 15): inside the noise or just above it. Treat the text as something to try, not a fix.

On whole tasks it made no difference. Six small projects with failing tests, run through Claude Code itself, four
runs each: DeepSeek V4.1 Flash finished all 24 both ways in 8.4 turns without the text and 8.1 with it; MiniMax
M3 finished all 24 both ways in 8.3 and 8.2 turns. The tasks are small and the models finish either way, so this
says the text does no harm and saves little, not that it never matters.

## A model that thinks a lot: lower its effort

GLM-5.3 always reasons, and unless told otherwise it does at its highest level, which is most of the time a
turn takes. Lowering the effort cut the mean time of the same six whole tasks by half, and the median by a quarter:

| GLM-5.3 on OpenRouter | Tasks done | Turns | Seconds (mean, median) | Output tokens |
|---|---|---|---|---|
| Default | 12 of 12 | 7.3 | 16, 12 | 1,159 |
| `reasoning.effort` `low` | 12 of 12 | 6.8 | 8, 9 | 440 |

```jsonc
{
  "providers": {
    "openrouter": {
      "api": "chat",
      "baseUrl": "https://openrouter.ai/api/v1",
      "auth": { "credential": "openrouter" },
      "models": { "z-ai/glm-5.3": { "body": { "reasoning": { "effort": "low" } } } }
    }
  }
}
```

That is OpenRouter's own `reasoning` parameter, merged into every request of the model. It makes the model
think less, which is a trade; [a slow model](/guides/speed/) lists what makes one wait less without that. A model's `reasoning`
setting maps Claude Code's effort levels onto the model's own instead; the
[reasoning effort guide](/guides/reasoning-effort/) has it. Twelve runs of six easy tasks is little: a model
that thinks less can solve a harder task worse, and nobody measured that here. Try it on your own work.

## Measure your own model

From a checkout of the repository, with Rust, node and Claude Code on the `PATH`:

```powershell
$env:BENCH_MODELS = "provider/openrouter/deepseek/deepseek-v4.1-flash"
$env:BENCH_MAX_REQUESTS = "63"    # every case; the default stops at 60
$env:BENCH_VARIANT = "as-is-1"    # a new name for each run keeps its answers apart
mise run bench-toolcalls
```

Run it three times without the setting (`as-is-1` to `as-is-3`), put the setting in your config, run it three
times more (`with-1` to `with-3`), and compare the passes of the `all` row. A run asks for 63 answers. By token
counts at OpenRouter's prices that is a few cents for a cheap model and about 50 cents for the dearest one we ran.
The records do not know what is in your config, which is why each run needs its own name. The
[benchmark's README](https://github.com/felipecrs/mmate/tree/master/bench/toolcalls) says how it works.

The [configuration reference](/reference/configuration/) lists the key. The decision and its evidence are
[ADR 0024](https://github.com/felipecrs/mmate/blob/master/docs/adr/0024-a-model-can-be-told-how-to-use-the-tools.md).
