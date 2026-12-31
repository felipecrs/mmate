---
title: Environment and files
description: The environment variables mmate reads and sets, and where it keeps its config and state.
sidebar:
  order: 4
---

## Files

| What | Path (every system; `~` is `%USERPROFILE%` on Windows) |
|------|------|
| Config | `~/.config/mmate/config.jsonc` |
| State folder | `~/.local/state/mmate/` |

The state folder holds:

| File | What it is |
|------|------------|
| `audit.jsonl` | One JSON line per model request. |
| `credentials.json` | Keys stored with `mmate auth`, and copied from opencode while its models are on. For a key [in the OS keychain](/models/subscriptions/#keep-keys-in-the-os-keychain), only its name. |
| `opencode-models.json` | The models read from opencode. |
| `bin` | The path `install` recorded for `mmate`, for harnesses that cannot find it on the `PATH`. |
| `shims/` | The shims made by `mmate install shims`. |
| `codex-models.json` | The model catalog `mmate codex` hands to Codex. Rewritten on each start outside `native` mode. |
| `copilot-providers.json` | The providers file `mmate copilot` hands to Copilot CLI. Rewritten on each start. |
| `agy-settings.json` | The settings `mmate agy` hands to Antigravity CLI. Rewritten on each start outside `native` mode. |
| `mode`, `mode.<harness>`, `modes/<session>` | The global, per-harness and per-session mode (`mmate mode`). Session files untouched for 30 days are deleted when the router starts. |
| `provider-models.json` | What each provider's model list said at the last `mmate refresh`. |
| `dumps/` | Requests saved by `mmate debug on`. |
| `uninstalled` | Set by `uninstall` and cleared by `install`: the setup is deliberately not in place. |

mmate does not use `%APPDATA%` or `%LOCALAPPDATA%` on Windows: a program from the Microsoft Store
(Claude Desktop is one) sees its own private copy of those folders, so its shim would read another
config and other credentials than your terminal does. Folders under your home are the same for every
program.

## Variables mmate reads

| Variable | Meaning |
|----------|---------|
| `MMATE_CONFIG` | The config file. Same as `--config`. |
| `MMATE_STATE` | The state folder. |
| `MMATE_KEYCHAIN` | `off` leaves stored keys in the file unless you ran `mmate auth keychain on`: for a test or a script that must not touch your [keychain](/models/subscriptions/#keep-keys-in-the-os-keychain). The router takes it from whatever started it. |
| `MMATE_MODE` | The mode for sessions started here: `on`, `native` or `off`. It wins over `mmate mode`. `off` makes every shim run its harness without mmate. |
| `MMATE_BYPASS` | Any value but empty or `0` runs the real `claude`, `codex`, `copilot` or `agy` without mmate. |
| `MMATE_REAL_CLAUDE`, `MMATE_REAL_CODEX`, `MMATE_REAL_COPILOT`, `MMATE_REAL_AGY` | The path of the real harness, when it is not on the `PATH` or the first one there is the wrong one. Where mmate runs one for itself ([`setup`, `doctor` and the like](/reference/cli/#set-up), login renewals), a relative path starts at your home folder. |
| `MMATE_URL` | Where the router sends its own [auto mode](/guides/auto-mode/) classifier requests; without it, the `listen` address. A shim sets it (below). |
| `MMATE_VSIX` | The `mmate.vsix` that `mmate install vscode` installs, instead of the release's. Same as `--vsix`. |
| `CODEX_HOME` | Codex's folder (default `~/.codex`): mmate reads the ChatGPT login from `auth.json` and the model list from `models_cache.json` there. |
| `CLAUDE_CONFIG_DIR` | Claude Code's folder (default `~/.claude`): mmate reads Claude Code's login from `.credentials.json` there, and looks in `settings.json` and `.claude.json` there for a proxy ([Remote Control](/harnesses/claude-code/#remote-control)) and for settings that would take Claude Code around mmate ([Safeguards](/harnesses/claude-code/#safeguards)). |
| `NO_COLOR`, `COLORTERM` | [The dashboard](/guides/dashboard/) draws without color when `NO_COLOR` is set, and in 24-bit color when `COLORTERM` is `truecolor` or `24bit` (always on Windows), else in 256 colors. |
| `SHELL`, `PROMPT` | Which shell to write the `PATH` line for (`setup`, `install shims`, `doctor`). |

Every `${VAR}` in a provider's settings is read from the router's environment
([Configuration](/reference/configuration/)).

## Variables mmate sets

For the harness it starts:

| Variable | Meaning |
|----------|---------|
| `MMATE_URL` | The router's address, for Claude Code sessions that run through mmate (not with route `off`). The band shows its strip only when it is set; without it, the band stays empty unless Claude Desktop's own Claude Code runs without the shim. |
| `MMATE_BIN` | The path of `mmate`, for Claude Code, Codex, Copilot CLI and `agy`, so the band can run it without the `PATH`. Set only once `mmate install` (or `setup`) recorded it in the state folder's `bin`. When the recorded one is older than the mmate launching the harness, that one is named instead (Claude Desktop's shim then sets none). |
| `ANTHROPIC_BASE_URL`, `HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, `NODE_USE_ENV_PROXY` | For Claude Code: `http://api.anthropic.com`, the router twice, loopback and `1`. Claude Code refuses Remote Control for any other base URL ([Remote Control](/harnesses/claude-code/#remote-control)). A proxy of yours in these variables (`HTTPS_PROXY`, then `HTTP_PROXY`, then `ALL_PROXY`) is the router's to use. With a proxy in one of Claude Code's settings files, or a SOCKS or TLS one in these variables, only `ANTHROPIC_BASE_URL` is set, to the router. |
| `ANTHROPIC_CUSTOM_HEADERS` | For `mmate run`: your headers plus `x-mmate-profile: <name>` and `x-mmate-profile-since: <time>`, in a `--settings` file in mmate's state folder (deleted after a month), so no settings file replaces it; with a `--settings` of your own, in that JSON or in the environment; for `remote-control`, in the environment only, so `mmate run` refuses it when an `env` block sets the variable ([Profiles](/harnesses/claude-code/#profiles)). The router removes both from each request. |
| `COPILOT_PROVIDERS_CONFIG` | The `copilot-providers.json` mmate wrote, for Copilot CLI. |
| `GEMINI_API_KEY`, `GOOGLE_GEMINI_BASE_URL` | For `agy`: `mmate` and the router. The router ignores the key. `AGY_ADC_AUTH`, `GOOGLE_API_KEY`, `GOOGLE_GENAI_USE_VERTEXAI` and `GOOGLE_GENAI_USE_ENTERPRISE` are removed, as each would take `agy` elsewhere. |
| `CLAUDE_CODE_MAX_CONTEXT_TOKENS`, `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | The smallest `context` among the session's model, the models mapped to `sonnet`, `opus` and `fable` and the `onUsageLimit` and `stuck.model` models ([Context window](/harnesses/claude-code/#context-window)). |
