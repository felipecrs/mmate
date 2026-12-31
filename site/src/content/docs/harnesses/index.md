---
title: What each harness gets
description: "The five harnesses mmate serves, side by side: what each gets from your models, and what it does not have yet."
sidebar:
  order: 0
---

All five harnesses use the same providers, models, keys and fallbacks. What differs is what each
harness itself can do with them.

| | [Claude Code](/harnesses/claude-code/) | [Codex](/harnesses/codex/) | [Copilot CLI](/harnesses/copilot-cli/) | [Antigravity CLI](/harnesses/antigravity/) | [VS Code](/harnesses/vscode/) |
|-|-|-|-|-|-|
| Runs on your models | Yes | Yes | Yes | Yes | Yes, in chat |
| Maps the harness's own model names to yours | Yes: `claude.models` (aliases and ids) | Yes: `codex.models` | No: you choose a model | Yes: `agy.models`, else `agy.model` | Yes: `vscode.roles` per job |
| Starting model | `claude.model`, else Claude's own | `codex.model`, else `defaultModel` | `copilot.model`, else `defaultModel` | `agy.model`, else `defaultModel` | `vscode.roles.chat` |
| [Fallback models](/guides/fallback/) | Yes | Yes, except on a Responses-API model | Yes | Yes | Yes |
| Native: the harness's own vendor, through the router | Yes: Anthropic with your Claude login | Yes: the ChatGPT plan or the OpenAI API key of `codex login` | Not yet | No: `agy` runs untouched, on its Google sign-in | Not yet |
| `fallbackToNative` | Yes | Yes, for the names in `codex.models` | Not yet | No | Not yet |
| Reasoning effort mapped to the model's levels | Yes ([guide](/guides/reasoning-effort/)) | Yes, from the model picker's effort menu | Yes, from `/model` or `--reasoning-effort` | Yes, from `--effort` | Yes, from the model picker's effort menu |
| Auto mode check on your model | Yes ([Auto mode](/guides/auto-mode/)) | n/a | n/a | n/a | n/a |
| Context window handled for it | Yes: compaction is set from the models' windows | Yes: sent in its model catalog | Yes: sent in its providers file | Yes: sent in its settings | Yes: sent to the model picker |
| Inline completions, next edit suggestions | n/a | n/a | n/a | n/a | Yes |
| [Mode](/reference/cli/) `on`, `native`, `off` | All three | All three | `on` and `off` | All three; `native` is its own Google sign-in | `on` only |

A session in `native` mode on a harness with no native route does not start: it stops with the
reason (exit 78) and what to run instead, and never answers from one of your models.

Any other program that speaks [Chat Completions](/harnesses/chat-completions/) can use your models too.

This table is the checklist for "all five are first-class". A "Not yet" is a gap to close, not a
decision.
