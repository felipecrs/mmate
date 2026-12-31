---
title: Claude Code
description: Run the claude CLI, Claude Desktop's Code tab and the Claude Code extension for VS Code on your own models, with everything else still on your Claude login.
sidebar:
  order: 1
---

mmate starts Claude Code pointed at the router. A request for one of your models goes to that
model's provider; a request for a Claude model goes to Anthropic with your own login, unchanged.
Anthropic [does not support](https://code.claude.com/docs/en/llm-gateway) this for non-Claude
models, so a Claude Code update can break it, and `mmate doctor` tells you when it has.

```mermaid
flowchart LR
    D["claude, Claude Desktop<br/>or its VS Code extension"] --> S["the mmate shim"]
    S -->|"starts, with the router as its proxy"| C["the real Claude Code"]
    C --> R["router<br/>127.0.0.1:8789"]
    R -->|"one of your models"| P["Its provider"]
    R -->|"a Claude model"| A["api.anthropic.com<br/>your login"]
```

## Choose a model

In a terminal, name it:

```sh
mmate claude --model big
```

Without `--model`, `mmate claude` starts on Claude Code's own model, which `harnesses.claude.models`
(below) can map to yours; `harnesses.claude.model` names another to start on. In a
running session, `/model big` switches to another of your models, and `/model sonnet` to
whatever `sonnet` is mapped to (below).

The `/model` picker lists the models you named in `models` after Claude's own, so you can pick `big` instead of
typing it. In the picker, `Enter` also saves your pick as Claude Code's default, which a `claude` started without mmate
cannot answer: press `s` to use it for this session only. The models a provider or a source lists are not added, nor a name Claude Code reads as an alias, such as
`haiku`. To choose the rows yourself, set
[`modelPicker`](https://code.claude.com/docs/en/settings-reference#modelpicker) in your user settings or in
`--settings`: yours replaces mmate's (`{ "options": [] }` keeps only Claude's). With a `--settings` file of your
own, mmate adds no rows, because it does not rewrite your file.

```jsonc partial
{ "harnesses": { "claude": { "model": "big" } } }
```

The [VS Code extension](#claude-code-extension-for-vs-code)'s model menu lists your models too.

Claude Desktop's model picker lists Claude models only. `harnesses.claude.models` maps a Claude model to
one of yours, so choosing it in the picker runs your model:

```jsonc partial
{ "harnesses": { "claude": { "models": { "claude-opus-5-6": "big", "haiku": "fast" } } } }
```

The keys are of two kinds:

- **A Claude model id**, such as `claude-opus-5-6`: an entry Desktop's picker already lists.
  Choosing Opus 5.6 in Desktop then runs `big`. The session still names the Claude id, and
  the router maps it on each request, so `mmate mode native` moves it back to Claude without a
  restart.
- **An alias**, `haiku`, `sonnet`, `opus` or `fable`: every Claude model of that family that has no entry of
  its own, so a newer Sonnet follows `sonnet`. It covers subagents, background tasks and
  `/model sonnet`. Aliases you leave out stay on Claude. Claude Code keeps its own model names
  throughout: it never sees yours, and the band shows where each request went.

`mmate models` lists these mappings in a section of their own.

To plan on Claude and write code with your model, map `sonnet` and use [`opusplan`](/guides/tag-team/).

## Profiles

A profile opens Claude Code on one of your models with one short command:

```jsonc partial
{ "profiles": { "uncensored": { "model": "big", "args": ["--dangerously-skip-permissions"], "models": { "haiku": "fast" } } } }
```

```sh
mmate run uncensored
```

Everything after the name goes to Claude Code (`mmate run uncensored -p "fix the test"`), and `mmate run` lists your
profiles. `mmate run` adds `--model` for the profile's `model` (unless you name one) and its `args` before yours.

- The profile's model answers every Claude model the session asks for, including the ones Claude Code picks by itself:
  subagents, agent definitions that name a full Claude id, background requests and web search (which fails on a model
  that is not on the `messages` API, see [Web search](#web-search)). `models` lists the
  exceptions, by alias (`haiku`, `sonnet`, `opus`, `fable`) or Claude model id. Names of your models stay as asked, so `/model`
  can still switch to another of them. A name that starts with `claude-` counts as a Claude id even when it is a key of
  `models`, unless `profiles.<name>.models` lists it.
- It does not fall back to your Claude subscription: the saved [mode](#mode-on-native-or-off) is not read,
  `fallbackToNative` does not apply, and with `MMATE_BYPASS` or `MMATE_MODE=off` it refuses to start. A session you
  switch to `native` with `mmate mode native --session ID` sends Claude models to Claude again, until you switch back
  or resume it with `mmate run`, which starts it in mode `on`.
- `autoMode`, `claimCheck` and `stuck` work as configured, so a `stuck.model` that is a Claude id goes where it would
  without a profile. `onUsageLimit` only matters for requests that do go to Claude.
- The router learns the profile from two headers, `x-mmate-profile` and `x-mmate-profile-since` (when the session
  started), which `mmate run` adds to `ANTHROPIC_CUSTOM_HEADERS` beside the headers you set yourself. The router takes
  both off, so no provider sees them. A request naming a profile the router does not know fails instead of going to
  Claude. A session started from inside one inherits the headers, unless a settings file or `~/.claude.json` sets
  `ANTHROPIC_CUSTOM_HEADERS`
  ([ADR 0038](https://github.com/felipecrs/mmate/blob/master/docs/adr/0038-profiles-are-a-header-not-alias-variables.md)).

With a Claude Code subcommand after the name:

- `agents` gives the profile to the sessions you dispatch from it.
- `remote-control` (or `rc`) takes the profile from its environment, which the sessions it starts inherit. mmate passes
  it no `--settings`: given one, even yours, Claude Code leaves out its own, which turns on auto-compact and auto mode
  for sessions started from a project. None of the profile's `args` are passed: put Remote Control's options after it.
- `stop`, `kill`, `logs` and `rm` run as typed.
- `attach`, `respawn`, `daemon`, `self-hosted-runner`, `self-hosted-agent-proxy` and `ultrareview` are refused: the
  profile cannot apply to them, so run them with `mmate claude`.

`mmate run` refuses to start, with the reason, when the profile would not hold. In this list, a settings file includes
Claude Code's global config, `~/.claude.json` (`.claude.json` in `CLAUDE_CONFIG_DIR` when that is set), whose `env`
Claude Code applies too, below the other settings files.

- A settings file or your `--settings` sets `ANTHROPIC_BASE_URL`, or a setting or your shell switches Claude Code to a
  cloud provider (`CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX` and the like).
- Managed settings set `ANTHROPIC_CUSTOM_HEADERS`.
- You run `remote-control`, and your user settings, `~/.claude.json`, the launch folder's settings or your `--settings`
  set `ANTHROPIC_CUSTOM_HEADERS`: the sessions it starts would take that value instead of the profile's header. Set
  those headers in your shell. The settings of a folder you pick on claude.ai, or of a `--spawn worktree` checkout, are
  not checked.
- The running router does not know profiles, as an older source build does not: run `mmate restart`.
- You pass `--settings` yourself and the two cannot be combined. Claude Code takes only one, and mmate does not rewrite
  a file of yours, because the `/path` [permission rules](https://code.claude.com/docs/en/permissions) in it are relative
  to its folder. So this happens when your `--settings` file sets `ANTHROPIC_CUSTOM_HEADERS`, or a settings file sets it
  and you pass any `--settings` that does not. Put those headers in a `--settings` given as JSON (`remote-control`
  takes only a file, so see above for it).

## Claude Desktop's Code tab

```sh
mmate install desktop
```

Claude Desktop launches a Claude Code binary it downloaded. `install` moves that binary aside to
`claude.real` (`claude.exe.real` on Windows) and puts a copy of mmate in its place: the shim. The
shim finds or starts the router, registers the session, and starts the original with the router as
its HTTP proxy ([Remote Control](#remote-control)). `mmate uninstall desktop` puts the original back.

### Windows: Claude Desktop from the Microsoft Store

The Store build runs Claude Code and everything it starts (bash, git, python, hooks) in the package's context, which gives them a private
copy of AppData. A Windows bug there leaks kernel memory, until the next restart, each time one of them opens a path through a link under
`%LOCALAPPDATA%` or `%APPDATA%`: uv's Python, nvm's Node and pnpm's globals all do. When Claude Desktop from the Store started the shim, the
shim starts Claude Code outside that context, as a child of Explorer. With a stand-in Claude Code in a copy of the shim, the opens that
leaked one block each inside leaked none outside, and the same held in a real Desktop session (one session, not hours of use)
([ADR 0030](https://github.com/felipecrs/mmate/blob/master/docs/adr/0030-claude-code-starts-outside-the-store-package.md),
[anthropics/claude-code#96870](https://github.com/anthropics/claude-code/issues/96870)).

- It applies only when the shim's parent process is an app of a Store package, which Windows tells. A Desktop from the exe installer has no
  package and no private copy: nothing changes there.

- Claude Code then sees the real `%LOCALAPPDATA%` and `%APPDATA%`, as in a terminal. Files that sessions wrote there before are in
  `Packages\Claude_…\LocalCache` and are not seen any more; the tools write them again. Nothing is deleted.
- A setting that points to something the package keeps its own copy of (a `CLAUDE_CONFIG_DIR` under `%APPDATA%` that sessions have used,
  say) would show Claude Code an empty folder. The shim then starts it as Desktop does, and says why on stderr. A path both views see
  (a per-user Git for Windows under `%LOCALAPPDATA%\Programs`) does not count.
- If the shim is ended abruptly (Desktop kills it), Claude Code and what it started end with it. When Claude Code ends by itself, what it
  left running (a server, an app a tool opened) keeps running, as before.
- Desktop's own processes (its git polling, the MCP servers it runs for chat) are not Claude Code: they stay in the package and still
  leak. `mmate mode off` leaves Claude Code alone too.
- `harnesses.claude.breakaway` is `true` by default; `false` starts Claude Code as Desktop does. When the shim cannot do it (no Explorer
  of your user, say) it starts Claude Code as before and says why on stderr.

```jsonc partial
{ "harnesses": { "claude": { "breakaway": false } } }
```

### When Desktop updates Claude Code

- Restarting Desktop keeps the shim: `install` records it in Desktop's own download check, so
  Desktop no longer downloads Claude Code over it
  ([ADR 0011](https://github.com/felipecrs/mmate/blob/master/docs/adr/0011-desktop-payload-records-the-shim.md)).
- A new Claude Code version arrives in a new folder, without the shim. Sessions then run on Claude
  without mmate. `mmate doctor` and `mmate status` name the binary and say to run
  `mmate install desktop`, and the band in such a session says so, with a Repair button. The band
  can only say it when it can run `mmate`: it tries `MMATE_BIN`, which the shim set and this
  session lacks, then the `PATH` Claude Desktop started with. When Desktop's `PATH` has no `mmate`,
  the band stays empty, and `doctor` and `status` are the ones that tell you.
- On macOS, `install` and `uninstall` sign `claude.app` again after the swap. The bundle's seal
  covers the files in it, and macOS 27 kills anything run from a bundle whose seal does not
  match. Desktop may log a signature warning for the swapped copy on every launch; it falls
  back to the install and the session runs.
- On macOS the signature is ad hoc, with a designated requirement of the app's identifier
  (`com.anthropic.claude-code`) instead of a hash of its files. macOS keeps a privacy grant (Documents,
  Chrome's data, Full Disk Access) against that requirement, so a grant stays valid through every
  reinstall and Desktop update
  ([ADR 0029](https://github.com/felipecrs/mmate/blob/master/docs/adr/0029-a-macos-grant-follows-the-identifier-not-the-hash.md)).
  Grants made before this are kept against the old hash: after updating mmate, run `tccutil reset All
  com.anthropic.claude-code` once (`sudo` for the ones in the system database) and allow them again.
- `install` is safe to repeat. When a running session still uses an old copy, it is moved aside to
  `.old` and removed once no session runs it: Windows can rename a running program but not replace
  it.

## Claude Code extension for VS Code

```sh
mmate install claude-vscode
```

This is [Anthropic's extension](https://code.claude.com/docs/en/vs-code), not mmate's [VS Code
extension](/harnesses/vscode/), which puts your models in VS Code's own chat.

Anthropic's extension runs the Claude Code it ships with, not the one on your `PATH`. `install` puts
the shim in that binary's place, in `.vscode`, `.vscode-insiders` and the VS Code Server folders
under your home, and keeps the original beside it. It also installs mmate's VS Code extension when
`code` is on your `PATH`, which [keeps the router running](#after-an-extension-update). Then start a
new chat. The extension keeps all its features, its model menu lists your models, and none of its
settings is changed, so a `claudeProcessWrapper` of your own still applies
([ADR 0053](https://github.com/felipecrs/mmate/blob/master/docs/adr/0053-the-shim-goes-inside-the-claude-code-extension.md)).

For mmate's extension, `install` does change VS Code: it lists the extension in
`enable-proposed-api` of `argv.json`. If you did not have it, it also starts with inline completions
and next edit suggestions off, so it sends nothing as you type: it writes
`mmate.completions.mode` and `mmate.nextEdit.mode` as `off` in your settings, where you have not set
them. Set them to `with-copilot` to turn them on.

- When mmate cannot start, the chat shows why and no session starts. [`mmate mode`](#mode-on-native-or-off)
  applies as in a terminal.
- With `claudeCode.useTerminal` on, the extension opens a terminal and runs the `claude` on your
  `PATH` instead. `mmate install shims` makes [that one](#the-claude-cli) run through mmate.
- `mmate uninstall claude-vscode` puts the originals back. It leaves mmate's VS Code extension,
  which `mmate uninstall vscode` removes.
- For an extensions folder elsewhere (`--extensions-dir`, portable mode), name it:
  `mmate install claude-vscode --extensions-dir DIR`.
- Remote-SSH, WSL and dev containers run the extension on the other side: install mmate there.

### After an extension update

An update arrives in a new folder, without the shim. A running router puts it there within a few
seconds, and you use the new version only after VS Code restarts its extensions.

mmate's VS Code extension is what keeps a router running: it starts one when VS Code starts, with no
chat open, and holds it until VS Code closes. These start none:

- the extension disabled, or a window of another [VS Code
  profile](https://code.visualstudio.com/docs/configure/profiles) than the default, where `install`
  puts it;
- its `mmate.mode` setting at `standalone`, or `mmate.url` naming a router.

Then, or without the extension, an update installed while no router runs stays on your Claude
subscription until something starts one.

`mmate doctor` and `mmate status` fail when the extension is missing, and name a version that has no
shim.

## The `claude` CLI

`mmate claude` runs the Claude Code on your `PATH` (or Desktop's, if there is none) through the
router. To have plain `claude` do the same:

```sh
mmate install shims
```

It writes shims named `claude`, `codex`, `copilot` and `agy` in a folder of mmate's own, and prints the
line that puts that folder first on your `PATH`. `MMATE_BYPASS=1 claude` runs the real harness without
mmate.

On Windows each shim is a program (`claude.exe`, a copy of mmate that hands over to the installed one), so cmd.exe,
PowerShell, Git Bash and programs that start `claude` all find it, and get your arguments to the harness as your shell
passed them. An older mmate wrote `.cmd` files, which Git Bash and programs passed over: run `mmate install shims`
once ([ADR 0042](https://github.com/felipecrs/mmate/blob/master/docs/adr/0042-the-windows-path-shim-is-a-program.md)).
A harness from npm is a `.cmd` too, so mmate starts what that file runs, and a prompt with line breaks works. One from
pnpm or yarn still cannot take a line break.

## Remote Control

Remote Control, which steers a session from claude.ai/code or the Claude app, works in a session that runs through
mmate. Claude Code refuses it when `ANTHROPIC_BASE_URL` is anything but `api.anthropic.com`, so the router is not the
base URL. mmate starts Claude Code with `ANTHROPIC_BASE_URL=http://api.anthropic.com` and the router as its
`HTTP_PROXY`: model requests reach the router, and Claude Code's HTTPS traffic (sign-in, Remote Control) passes through
it as a tunnel the router does not read, so Claude Code still checks Anthropic's own certificate
([ADR 0031](https://github.com/felipecrs/mmate/blob/master/docs/adr/0031-the-router-is-a-proxy-not-a-base-url.md)).

- Turn it on as you always do (`/remote-control`, Desktop's switch). Sessions that were running before the update keep
  the old setup until you start them again.
- Its own traffic passes through the router unread, so the audit log does not show it.
- The programs a session starts (pip, `curl`) inherit `HTTP_PROXY` and `HTTPS_PROXY`: the router passes their requests
  and tunnels their HTTPS on, through a proxy of your own if you have one, and `NO_PROXY` keeps loopback out of it. One
  that outlives the session loses its network once the router exits, a few seconds after the last session ends. They
  also inherit `ANTHROPIC_BASE_URL=http://api.anthropic.com`: Python, Go, `curl` and Node 24 or later
  (mmate sets `NODE_USE_ENV_PROXY`) send a request that reads it through the router. A program that does not use
  `HTTP_PROXY` (Java, Ruby) would send its own `ANTHROPIC_API_KEY` in clear text to Anthropic's port 80.
- A proxy of your own in the environment (`HTTPS_PROXY`, `HTTP_PROXY` or `ALL_PROXY`, the first of them, as Claude Code
  takes it, and `NO_PROXY`) keeps working: the router reads it when it starts and sends Claude Code's HTTPS, and what
  it sends to your providers, through it. It does so for a plain `http://` proxy, with the user and password of its URL
  if it has them. With a SOCKS proxy, or one that Claude Code reaches over TLS (`https://`), the router cannot open
  a tunnel: mmate keeps the router as the base URL, as before, says so on stderr, and Remote Control is not available
  in that session. Kerberos and NTLM proxies are not supported, as Claude Code does not support them. The router is
  shared, so it uses the variables of whatever started it first.
- A proxy in the `env` block of one of Claude Code's settings files (yours, the project's, `--settings`, or the managed
  file), or of its global config `~/.claude.json`, is applied by Claude Code over everything mmate sets, so Claude Code
  would send the request around the router, login token included, in clear text to port 80 of Anthropic, which refuses
  it. mmate looks for those files before it starts Claude Code. If one has `HTTP_PROXY`, `HTTPS_PROXY` or `NO_PROXY`, it keeps the router as the base URL, as
  before, says so on stderr, and Remote Control is not available in that session. Set the proxy in the environment
  instead to have both. This is checked when Claude Code starts, not when a file is saved into a running session or a
  folder is entered with `/cd`. Managed settings that come from the Windows registry, a macOS configuration profile,
  the claude.ai console or a Windows policy that WSL inherits are not looked at: do not put a proxy there.

## Mode: on, native or off

`mmate mode` sets where a session's requests go, for every harness, one harness or one session:

| Mode | What happens |
|------|--------------|
| `on` | The default. Mapped aliases and Claude ids run on your models. |
| `native` | They run on the Claude models they name, on your subscription, through the router, so the audit log still sees them. Your own models still answer when asked for by name. |
| `off` | The shim leaves Claude Code alone at launch: no router at all. |

`mmate mode native --session ID` sets it for one session, from its next request,
`mmate mode native --harness claude` for every Claude Code session, and `--clear` returns it to the
default. A session can choose for itself: `mmate mode native --session "$CLAUDE_CODE_SESSION_ID"`.
The band has the same switch. [Codex](/harnesses/codex/) has a native route too.

Switching mid-session between Claude and another model can fail on thinking-block signatures.

## Context window

The shim starts Claude Code with `CLAUDE_CODE_MAX_CONTEXT_TOKENS` and
`CLAUDE_CODE_AUTO_COMPACT_WINDOW` set to the smallest `context` among the models a session's whole
conversation can land on: the one it started on, the models mapped to `sonnet`, `opus` and `fable`, and the
[`onUsageLimit`](/guides/usage-limit/) and [`stuck`](/guides/stuck/) models (only when they are under
400,000 tokens or another model already sets a limit, so they never widen Claude Code's own). Not
`haiku`'s: Claude Code gives it only short requests of its own. In a [profile](#profiles) session, `sonnet`, `opus` and `fable`
are the profile's models and `onUsageLimit` does not count. Claude Code ignores the first
variable for Claude ids, so the auto-compact window is what bounds the session.

Only a session that starts on `on` gets the limit. In `native` and `off` Claude's own models answer, so
Claude Code keeps its own window, and a session started from another session takes back the limits its
parent was given (not ones you set yourself). The window is fixed when the session starts: switching a
running session to `native` does not widen it, so start a new session to get the full window. A model
of yours takes its window from the same model of its provider when discovery or opencode lists it (Anthropic,
OpenRouter and Gemini report it). One nobody knows is assumed to have 128,000 tokens (`mmate models`
shows it as `~128000`): set `context` on it if it has more.

## Web search

Claude Code's `WebSearch` is a request of its own, whose only tool is Anthropic's search. By default it goes to the
model that asked for the search, or to Claude Haiku: a flag Anthropic sets from its servers decides which. A model on a
`chat`, `responses` or `gemini` API cannot run it, so the search fails ([why](/reference/translation/#web-search)).

To be sure where it goes, name the model that searches with
[`CLAUDE_CODE_WEB_SEARCH_MODEL`](https://code.claude.com/docs/en/env-vars) (Claude Code 2.1.349 and later), in your
shell or in `settings.json`:

```json
{ "env": { "CLAUDE_CODE_WEB_SEARCH_MODEL": "haiku" } }
```

- A Claude name (`haiku`, `sonnet`, a full id), the default Haiku included, goes to Claude and spends your Claude
  account. When `claude.models` maps that family, or in a [`mmate run`](#profiles) session, it goes to your model
  instead, which has to be able to search.
- A name of your own [models](/models/), on a `messages` provider that runs the search, goes to that provider, in a
  profile session too.
- `inherit` keeps the search on the model that asked for it, never on the default Haiku. Use it when that model can
  search.

Claude Code ignores a model that your
[`availableModels`](https://code.claude.com/docs/en/model-config#restrict-model-selection) setting blocks.

## The band

The band is a Claude Code plugin that comes inside the mmate program: a line above the prompt in
sessions that run through mmate. `mmate setup` installs it, from the files in your copy of mmate (nothing is
downloaded), and `mmate install` updates it with mmate. On its own:

```sh
mmate install plugin
```

`/plugin install mmate --marketplace felipecrs/mmate` installs the latest from GitHub instead, which
may be newer than your mmate. In Claude Desktop, where `/plugin` does not run, use `mmate install plugin`.

It shows the session's route (the model and its provider), the effort level the provider receives,
the tokens kept off Claude, the speed, the context window and the setup's health. It has the
session's route switch, Reload models, and under Settings the route for new sessions, the opencode
switch, Check models and Copy status.

A session started without mmate on purpose (route `off`, `MMATE_BYPASS`, or plain `claude` without
the shims) shows no band. It warns only when Claude Desktop's own Claude Code runs without the shim
([When Desktop updates Claude Code](#when-desktop-updates-claude-code)).

## Safeguards

- A failing provider is an error. `harnesses.claude.fallbackToNative: true` answers a failed alias
  request from Claude instead, which spends your Claude subscription unasked. It steps in when the
  model, or the last of its `fallback` list, answers a 5xx, cannot be reached or does not start to
  answer in time, and on a 404 from a model with no list. A 429 stays an error, and so does a reply that
  fails after it started. After a failure, requests go straight to Claude for
  [a short while](/guides/fallback/#a-model-that-just-failed-is-skipped).
- If the config cannot be loaded or the router cannot start, the shim exits 78 with the reason and
  the fix. It never runs Claude Code on your subscription behind your back.
- So does anything that would take Claude Code around mmate: an `ANTHROPIC_BASE_URL` or a cloud provider switch
  (`CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX` and the like, set to `1`, `true`, `yes` or `on`) in the `env` of
  a settings file, of `~/.claude.json` or of `--settings`, which Claude Code applies over what mmate sets. A cloud switch
  in your shell counts too; a base URL there is simply replaced. The message says where it is set.
  - `mmate claude` and the shim accept two base URLs: the router's own address, and `http://api.anthropic.com` unless a
    [proxy](#remote-control) keeps the router as the base URL. `mmate run` accepts none.
  - A settings file that `--setting-sources` leaves out does not count. `~/.claude.json` and `--settings` always do.
  - For `mmate claude` and the shim, what Claude Code ignores does not count. A Claude Desktop session takes no base
    URL from these settings, and no cloud switch from a project's files. Under a host that sets
    `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST`, it takes neither from any of them. Managed settings always count.
  - They also run a command that asks no model (`--version`, `mcp list`, `plugin list`, `auth status`, `update`, `logs`
    and the like), unless `--bg` or `--background` is there.
  - A settings file that Claude Code reads and mmate cannot stops the launch too.
  - `mmate doctor` reports what `mmate claude` would refuse in the folder and shell you run it in, not what `mmate run`
    or a Claude Desktop session would.
  - To use such a setting on purpose, run without mmate: `mmate mode off`, `MMATE_MODE=off` or `MMATE_BYPASS=1`.
- `mmate doctor --quiet` is the check to script: silent when the setup works, exit 1 when not.

For Auto mode, see [Auto mode](/guides/auto-mode/).
