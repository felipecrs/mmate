---
title: Claude Code
description: Run Claude Desktop's Code tab and the claude CLI on your own models, with everything else still on your Claude login.
sidebar:
  order: 1
---

mmate points Claude Code at the router. Anthropic [does not support](https://code.claude.com/docs/en/llm-gateway)
routing Claude Code to non-Claude models through a gateway, and mmate does it anyway: a Claude Code
update can break it, and `mmate doctor` tells you when that has happened. A request for one of your models goes to that model, and any
other request goes to Anthropic with your login, unchanged.

```mermaid
flowchart LR
    D["Claude Desktop"] --> S["claude (the mmate shim)"]
    S -->|"starts, with ANTHROPIC_BASE_URL"| C["claude.real<br/>Claude Code"]
    C --> R["router<br/>127.0.0.1:8789"]
    R -->|"a model in your config"| P["Its provider"]
    R -->|"anything else"| A["api.anthropic.com<br/>your login"]
```

## Claude Desktop's Code tab

```sh
mmate install claude
```

Claude Desktop launches a Claude Code binary it downloaded. `install` moves that binary to
`claude.real` (`claude.exe.real` on Windows) in the same folder, and puts a copy of mmate there in
its place: the shim. The shim finds or starts the router, registers the session with it, and
starts the original with `ANTHROPIC_BASE_URL` pointed at the router.

- Your models appear in Desktop's picker through [`picker`](#the-picker): Desktop lists Claude
  models only, so a picker entry runs your model under a Claude id.
- When Desktop downloads a new Claude Code, it unpacks it in a new folder. Run `mmate install`
  again. `install` is safe to repeat. When Desktop has put a fresh original back where the shim
  was, the copy an earlier install kept is moved aside to `.old` and removed once no session runs
  it. On Windows a running program can be renamed but not replaced, which is why it is moved.
- `mmate uninstall claude` puts the original back.

If the config cannot be loaded or the router cannot start, the shim exits 78 with the reason and the
fix. It never runs Claude Code on your subscription behind your back. `mmate mode off` (or
`MMATE_MODE=off`) is the one deliberate bypass.

## The `claude` CLI

```sh
mmate claude          # Claude Code on the PATH, its requests going through the router
mmate shim add        # so that typing `claude` does the same
```

`mmate shim add` prints a folder: put it first on your `PATH`, once. `MMATE_BYPASS=1 claude` runs
the real tool without mmate.

## The picker

Desktop's model picker lists Claude models only. A `picker` entry maps one of those ids to a
handle:

```jsonc
{ "harnesses": { "claude": { "picker": { "claude-haiku-4-5-20251001": "custom/big" } } } }
```

Picking Haiku in Desktop then runs `big`. The id stays a Claude id in the session, and the router
maps it per request, so `mmate mode claude --session ID` moves a running session to Claude from its
next request, without touching the picker.

## Subagents and background tasks

Claude Code's Agent tool and background tasks ask for `haiku`, `sonnet` or `opus`. `delegate`
says which of your models answers each:

```jsonc
{ "harnesses": { "claude": { "delegate": { "haiku": "fast", "sonnet": "big" } } } }
```

The shim gives Claude Code `ANTHROPIC_DEFAULT_{HAIKU,SONNET,OPUS}_MODEL=mmate-{haiku,sonnet,opus}`
for the aliases you configure (unless you set them), and the router resolves those ids per request.
A session that spawns a subagent with `model: "haiku"` runs it on your model. Aliases you did not
configure stay on Claude.

## Modes

`mmate mode [models|claude|off] [--session ID | --clear]` says where the delegate models run:

| Mode | What happens |
|------|--------------|
| `models` | The default. `delegate` and `picker` send requests to your models. |
| `claude` | The delegate ids go to the `native` Claude ids, and picker entries to Anthropic unchanged. |
| `off` | The shim leaves Claude Code alone at launch. Also `MMATE_MODE=off`. |

A session file overrides the global one and takes effect on the next request, so a session can
choose for itself: `mmate mode claude --session "$CLAUDE_CODE_SESSION_ID"`. The band's Settings row
sets it for sessions that start later.

Switching mid-session between Claude and another model can fail on thinking-block signatures.

## Context window

The shim starts Claude Code with `CLAUDE_CODE_MAX_CONTEXT_TOKENS` and
`CLAUDE_CODE_AUTO_COMPACT_WINDOW` set to the smallest `context` among the models the session can
reach: its picked model, every `picker` entry and every configured `delegate` alias. Claude Code
ignores the first variable for ids it recognizes, so the auto-compact window is what bounds the
session. A session on a model with a bigger window therefore compacts early, including while it
runs on Claude after a switch.

## The status band

This repository is also a Claude Code plugin: a band above the prompt in Claude Desktop's Code tab,
shown only in sessions routed through mmate (the shim sets `MMATE_URL`).

```
/plugin install mmate --marketplace felipecrs/mmate
```

From a shell: `claude plugin install mmate --marketplace felipecrs/mmate`, or `mmate install
plugin`. In the desktop app, where `/plugin` does not run: click + next to the prompt box, then
Plugins, Add marketplace with `felipecrs/mmate`, then Add plugin.

The band shows the session's route (the model and its provider), the effort level the provider
receives, the tokens kept off Claude, the speed (tokens per second, and the wait for the first
token), the context window and the setup's health. It has the session's mode switch, a copyable
plain-text status and a per-model test.

## Safeguards

- A failing provider is an error. `harnesses.claude.fallbackToClaude: true` opts into answering
  from Claude instead, which spends your Claude subscription unasked.
- `mmate doctor` checks the shim in every Desktop binary, that Claude Code still reads the
  variables mmate sets, and every model. `mmate health` is the quick check to script: silent when
  the setup works, and the repair when not.
- A Desktop update replaces the shim: run `mmate install` afterwards.

For Auto mode, see [Auto mode](/guides/auto-mode/).
