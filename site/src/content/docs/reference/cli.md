---
title: Command line
description: Every mmate command, with what it does.
sidebar:
  order: 2
---

```
mmate <command> [--config path]
```

## Set up

| Command | What it does |
|---------|--------------|
| `setup` | First-time setup in one go: a config, opencode's models, the shims of every tool found, and a check of the result. Safe to run again. |
| `install [HARNESS] [--target PATH]` | Point a harness at the router. With no name, every one: `claude`, `codex`, `copilot`, `plugin`, `vscode`. `claude` replaces the Claude Code binary Desktop launches with a shim. |
| `uninstall [HARNESS] [--target PATH]` | Undo that. |
| `shim add\|remove\|list [claude\|codex\|copilot]` | Launchers so that typing `claude`, `codex` or `copilot` runs it under mmate. Put the folder it prints first on the `PATH`. |
| `opencode [on\|off\|status]` | Use the models and credentials of your installed opencode, or stop. |
| `login [--name NAME] [--manual] [--no-browser]` | Sign in to Anthropic Console with OAuth and store the API key it mints. |
| `logout [--name NAME]` | Forget a stored credential. |
| `credentials [set] [--name NAME] [--key KEY]` | List stored credentials (names and organizations, not the keys), or store one from a key you already have: `--key`, or paste it on stdin. |

## Run a tool

| Command | What it does |
|---------|--------------|
| `claude [ARGS...]` | Run Claude Code under mmate: the one on the `PATH`, or Desktop's if none. |
| `codex [ARGS...]` | Run Codex under mmate, on `harnesses.codex.model` or the first model. |
| `copilot [ARGS...]` | Run GitHub Copilot CLI under mmate, on `harnesses.copilot.model` or the first model. |
| `mode [models\|claude\|off] [--session ID \| --clear]` | Show or set where Claude Code's delegate models run. |

## The router

| Command | What it does |
|---------|--------------|
| `serve [--on-demand]` | Run the router in the foreground. `--on-demand`, which the shim passes, exits with the last session and hands the listener to a new binary on disk. |
| `up` | Make sure the router runs, starting it if not, and print its address. |
| `attach` | Like `up`, then stay registered until stdin closes. For editors. |
| `refresh` | Read opencode's models and credentials now. |
| `vscode settings [--json] [--apply] [--file PATH]` | The VS Code settings that point it at your models: print them, or write them into `settings.json`, keeping its comments. |

## Look and check

| Command | What it does |
|---------|--------------|
| `models` | The configured models, and what each tool maps to them. |
| `check [HANDLE] [--json]` | A one-token request to every model, or just `HANDLE`, with its latency. |
| `status [--json] [--minutes N] [--session ID] [--model ID]` | Requests per model over the last N minutes (default 60), with tokens per second, and what needs repair. |
| `logs [-n N]` | The last N audit lines (default 20). |
| `debug [on\|off]` | Save every request sent to a provider under `dumps/` in the state folder. |
| `doctor` | Check every tool, the config and every model. |
| `health` | For agent hooks: silent when the setup works, otherwise what to run to repair it. |
| `probe effort [--model HANDLE]... [--level L]... [--samples N] [--parallel N] [--max-tokens N] [--prompt TEXT\|--prompt-file F]` | Measure how each effort level changes output, straight against the providers. |

`mmate --version` prints the version.

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Done. |
| 1 | The command failed. The message says why. |
| 78 | A shim could not start the tool under mmate: the config does not load or the router cannot start. |
| 127 | A shim could not start the tool at all (the original is missing). |

Any other code is the tool's own, passed through by a shim.
