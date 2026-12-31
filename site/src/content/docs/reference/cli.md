---
title: Command line
description: Every mmate command, with what it does.
sidebar:
  order: 2
---

```
mmate [--config PATH] <command> [args]
```

`--config` goes before the command. Everything after `claude`, `codex`, `copilot` or `agy` is passed to
that harness untouched. `mmate <command> --help` lists a command's options.

With no command, in a terminal, `mmate` opens [the dashboard](/guides/dashboard/). In a pipe or a
script it prints this list.

## Set up

| Command | What it does |
|---------|--------------|
| `setup [--yes] [--dry-run]` | Shows its plan (Claude Desktop, the Claude Code extension, the band, the VS Code extension, the shims, the config), asks, then does it. Writes a config if there is none, with a commented example model; when opencode is installed, that config turns opencode's models on, so its keys are copied into mmate's credentials file. Ends with what to do next. Safe to run again. |
| `install [desktop\|plugin\|vscode\|claude-vscode\|shims\|antigravity]...` | Point harnesses at the router. `desktop`: the shim in Claude Desktop's Claude Code. `plugin`: the band. `vscode`: mmate's extension. `claude-vscode`: [the shim in Anthropic's Claude Code extension](/harnesses/claude-code/#claude-code-extension-for-vs-code), and mmate's extension, its completions off if you did not have it. `shims`: shims named `claude`, `codex`, `copilot` and `agy`, then the line that puts them on your `PATH`. `antigravity`: [a tool that hands a task to Antigravity CLI](/guides/antigravity-subagent/), when the config turns it on. With no name, all of them. `--binary PATH` (with `desktop`), `--from DIR` (with `plugin`), `--vsix FILE` (with `vscode`) and `--extensions-dir DIR` (with `claude-vscode`) name the file or folder to use. |
| `uninstall [desktop\|plugin\|vscode\|claude-vscode\|shims\|antigravity]...` | Undo that. `claude-vscode` leaves mmate's VS Code extension, which `vscode` removes. |
| `auth list \| add NAME \| remove NAME \| login console \| keychain [on\|off]` | Stored credentials. `add` reads the key from the terminal or `--key`; `list` shows each name, its organization, the last four characters of its key and where it is kept; `login console` signs in to Anthropic Console and stores the key it creates; `keychain` says, or changes, [whether keys are kept in the OS keychain](/models/subscriptions/#keep-keys-in-the-os-keychain), as they are by default where there is one. [The dashboard](/guides/dashboard/#providers-and-keys) stores, replaces and forgets keys as well, without the key passing through a command line. |
| `opencode on\|off\|status` | Use the models and keys of your installed opencode, stop, or say whether it is on. |
| `vscode settings [--json \| --apply [--file PATH]]` | The VS Code settings that point it at your models: print them, or write them into `settings.json`, keeping its comments ([VS Code](/harnesses/vscode/#for-a-dotfiles-repository)). |

`setup`, `install`, `uninstall`, `doctor` and the dashboard look up and run `claude` and `code` from
your home folder, so a version that only a project pins with [mise](https://mise.jdx.dev) or names with
a relative `PATH` entry is not used. A relative `--from`, `--vsix` or `MMATE_VSIX` still starts at the
folder you are in. `mmate claude`, `codex`, `copilot` and `agy`, and the shims, still start the one your folder
finds. So which shims get written, the shim checks and the `codex`, `copilot` and `agy` lines of `doctor`
go by that folder too.

## Run

| Command | What it does |
|---------|--------------|
| `claude [ARGS...]` | Claude Code through the router: the one on the `PATH`, or Desktop's if none. Starts on Claude Code's own model, or `harnesses.claude.model`, when ARGS name no model. |
| `run [PROFILE [ARGS...]]` | Claude Code on one of your [profiles](/harnesses/claude-code/#profiles), in mode `on` whatever the saved mode. With no name, lists them. ARGS go to Claude Code. |
| `codex [ARGS...]` | Codex through the router, on `harnesses.codex.model`, else `defaultModel`. |
| `copilot [ARGS...]` | GitHub Copilot CLI through the router, on `harnesses.copilot.model`, else `defaultModel`. |
| `agy [ARGS...]` | [Antigravity CLI](/harnesses/antigravity/) through the router, on `harnesses.agy.model`, else `defaultModel`. |

## The router

| Command | What it does |
|---------|--------------|
| `start`, `stop`, `restart` | Start the shared router if it is not running, stop it, or both. |
| `serve` | Run the router in the foreground. |
| `mode [on\|native\|off] [--harness NAME] [--session ID] [--clear]` | Show or set where requests go: `on` (your models), `native` (the harness's own vendor, through the router) or `off` (no router). For every harness, one harness or one session. |
| `refresh [--json]` | Read opencode and every provider's model list again, now. Through the running router when there is one; otherwise into the files the next start uses. |

## Inspect

| Command | What it does |
|---------|--------------|
| `models [--json]` | Every model: its provider, upstream id, context window and whether its key is there. Then the Claude Code mappings. |
| `check [MODEL]... [--all] [--json]` | A short request to each model the config points at, or to the models named (short names work), with the latency or the reason it failed. A model that answers 429 (rate limited) or 402 (out of quota), with no [`fallback`](/guides/fallback/) answering for it, is shown as `throttled`, not failed: the request reached it (with `--json`, `ok` is true and `error` says why). One whose fallback answers shows `ok`. A throttled fallback never hides a broken model, and a broken fallback still fails a throttled model. `--all` checks every model. |
| `probe [MODEL]... [--quick] [--context TOKENS] [--json]` | Find what is odd about a model: a few dozen small requests shaped like Claude Code's, with the config that fixes each finding, tried before it is offered. See [An odd model](/guides/odd-model/). `--quick` leaves out the long prompts. Exit 1 when a check failed. |
| `compare MODEL --with API=BASEURL... [--quick] [--context TOKENS] [--effort SAMPLES]` | The probe through each API a gateway serves the model with, in one table: a row per check, a column per API, how thinking is reported, how fast the stream was, and with `--effort` the tokens each reasoning level wrote. See [An odd model](/guides/odd-model/#compare-the-apis-of-a-gateway). |
| `status [--json] [--minutes N] [--session ID] [--model ID]` | Requests per model over the last N minutes (default 60), with tokens per second, the route, and the problems the last `doctor` found. |
| `doctor [--models] [--quiet] [--json]` | Check the setup and say how to repair each problem. `--models` also checks each model; `--quiet` prints nothing when all is well. A throttled model is still printed, with exit 0. |
| `logs [-n N] [-f] [--json]` | The last N requests (default 20), as a table or as JSON lines. `-f` follows. |
| `debug on\|off\|clear` | Save every request sent to a provider, Claude included, and its reply under `dumps/` in the state folder, stop saving, or delete the dumps. |
| `debug replay --model MODEL... [--judge MODEL] [--session ID] [--dumps DIR] [--steps N]` | Ask other models the saved requests of a session and compare the next step each would take ([Replay a session](/guides/replay/)). |
| `debug effort` | Measure how each effort level, or raw value with `--values`, changes a model's output ([Reasoning effort](/guides/reasoning-effort/#measure-it)). |
| `debug classifier [MODEL] [--cases N\|all] [--jobs N]` | Try a model as the Auto mode judge on cases with known answers ([Auto mode](/guides/auto-mode/#try-a-model-as-the-judge)). |

`mmate --version` prints the version.

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Done. |
| 1 | The command failed, or `status`, `doctor` or `check` found a problem. The message says why. |
| 2 | The command line is wrong: an unknown command or option. |
| 78 | A shim, or `mmate run`, could not start the harness under mmate: the config does not load, the router cannot start, the environment or Claude Code's settings would take a profile past mmate, or a profile cannot apply to the subcommand. |
| 127 | A shim could not start the harness at all (the original is missing). |

Any other code is the harness's own, passed through by a shim.
