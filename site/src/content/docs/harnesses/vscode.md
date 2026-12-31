---
title: VS Code
description: Your models in VS Code's chat, as inline completions and as next edit suggestions, and the settings that point Copilot Chat at them.
sidebar:
  order: 5
---

mmate has a VS Code extension, `mmate.vsix`. It needs the `mmate` program, which starts the router
when none runs.

```sh
mmate install vscode
```

This downloads the `mmate.vsix` of your mmate's version, installs it in `code` and
`code-insiders`, and lists it in `enable-proposed-api` of VS Code's `argv.json`. Restart VS Code
once. Without it, next edit suggestions, VS Code's completion model menu and chat thinking are off;
chat and inline completions work. `--vsix FILE` installs a file you already have.
[`mmate install claude-vscode`](/harnesses/claude-code/#claude-code-extension-for-vs-code), for
Anthropic's extension, installs it too, with inline completions and next edit suggestions off if you
did not have it.

The extension's commands are in the command palette under `mmate:`. The status bar item shows the
completion model (`mmate completions off` when inline completions are off and next edits still run,
`mmate off` when both are off) and turns yellow when the router cannot be reached or three
completions or next edits in a row failed. Click it for a menu of the commands below.

## Chat

Every model of your router is in the chat's model picker, in the `mmate` group, with tool calls,
images and thinking. Each is named by its `name`, then the model: `GLM-5 · big`, so two
models of one name never look the same. Each model answers as its family (`claude-haiku-5.5`,
`gpt-5.4`), derived from its upstream id or set with `family`, so Copilot Chat gives it that family's
prompts and tools.

A model with [reasoning](/guides/reasoning-effort/) levels gets an effort menu in its model picker
entry: its own levels, and `off` when its `reasoning.off` says how to stop thinking. What you pick
reaches the provider through the router, mapped like Claude Code's effort levels.

An answer can be as long as the model allows: the extension asks for its
[`maxOutput`](/models/custom/#limits-and-vision) (16,000 tokens where the config sets none, and never
more than half the context window). A model that reaches it ends the turn with an error, and a tool
call it was writing then does not run. An extension that asks the model through VS Code can set its
own limit with `max_tokens` in `modelOptions`.

An image a tool returns, such as a screenshot, reaches a model that sees images. A model with
`vision: false` and an [`imageModel`](/models/custom/#limits-and-vision) counts as one: the router hands
a request whose current turn has an image to that model (without the router, a note takes the image's
place). With no `imageModel`, Copilot Chat leaves the image out and says so to the model.

VS Code marks nothing for [Anthropic's prompt cache](https://platform.claude.com/docs/en/build-with-claude/prompt-caching),
so chats are marked for it, with the router or without: on a `messages` provider, or a `chat` provider with
[`cacheControl`](/models/custom/#prompt-caching-and-sessions). Writing the cache costs a quarter more than plain input
and pays off from the next turn within five minutes. Completions and next edit suggestions are not marked. A
`body.cache_control` on the provider or model decides instead.

## Inline completions

Ghost text from an mmate model, next to Copilot's or instead of it. The setting
`mmate.completions.mode` is `off`, `with-copilot` or `instead-of-copilot`.

The router does the work. `POST /__complete` takes the text around the cursor and the open files
most like it, builds the prompt, trims the answer to what belongs at the cursor and caches it. The
extension only sends the context and shows the result.

The model is the `completions` role (below). Without one, mmate chooses a small, fast model (a
haiku, mini or flash). **Choose Completion Model** sets `mmate.completions.model`, which wins over the
role in this VS Code; empty, the extension follows the role.

## Next edit suggestions

After you change something, the lines you are likely to change next: finish the same change further
down, or update a use of what you renamed. They show as VS Code's inline edits
(`mmate.nextEdit.mode`, same values as above). The extension tracks your recent edits, and
`POST /__edit` has a model rewrite the window and works out the lines that changed. The model is the
`nextEdit` role; **Choose Next Edit Model** sets `mmate.nextEdit.model`, which wins over it. Next edit
suggestions need mmate in `argv.json` (see the top of this page).

## Files left out

Inline completions and next edit suggestions leave out files that hold secrets: `.env`, `.tfvars` and
`.tfvars.json` files, private keys, certificates and everything under `.ssh/`, credential files such as
`.npmrc`, `credentials.json` or the `auth.json` of Codex and opencode, the settings of VS Code and Claude
Code, `mcp.json`, `.mcp.json`, `.claude.json`, `launch.json` and `.code-workspace` files. They get no
suggestions, and neither their text nor your edits to them go to a model with a request for another file.

The setting `mmate.exclude` lists the globs, matched against a file's full path, ignoring case. One that
does not start with `**/`, `/` or a drive letter, such as `*.tfstate` or `secrets/**`, matches in any
folder. Your entries add to the defaults, and `false` turns a default off:

```jsonc partial
{
  "mmate.exclude": {
    "*.tfstate": true,
    "**/{.env*,*.env}": false
  }
}
```

It comes from the user settings of your default profile, so a repository cannot turn a default off.
Chat is not covered: a file you attach to it, or that an agent reads, is sent.

## Roles

Copilot Chat has model settings for its Ask agent, implementation, the Explore, search and
execution subagents, and its utility features. mmate fills each, and its own completions and next edits, from one list of
roles. A role left out gets mmate's choice: the default model for `chat` and `implement`, a small,
fast model for the others.

```jsonc partial
{
  "harnesses": {
    "vscode": {
      "roles": { "chat": "big", "implement": "big", "explore": "fast", "search": "fast",
                 "execution": "fast", "utility": "fast", "completions": "fast", "nextEdit": "fast" }
    }
  }
}
```

### Utility features

Since VS Code 1.150, Copilot Chat's utility features (the commit message button in Source Control,
tool-argument extraction, background classifiers) never use the chat model or any other
language model provider's model. They call Copilot's own endpoints, so without a Copilot token
they stop without an error and nothing reaches mmate. The `utility` role fills the two settings
that point them at a model of yours:

```jsonc partial
{
  "chat.utilityModel": "mmate/fast",
  "chat.utilitySmallModel": "mmate/fast"
}
```

These two read `<vendor>/<id>`, where the id is the model's handle in the config. The
`<name> (mmate)` form the other model settings use is ignored, with only a warning in the Copilot
Chat log. **Use Recommended Models** and `mmate vscode settings --apply` write both, and `mmate
doctor` names a setting that is missing, in the wrong form, or points at a model that is gone.

**Use Recommended Models** writes the setting for each job, as the router computes it. To look at or
change the models per job, open the dashboard: **Open Dashboard** runs `mmate` in an editor tab (the
Models tab sets the default model and the Claude Code slots, `mmate.completions.model` and
`mmate.nextEdit.model` set the models of the ghost text). The recommendation for completions and next
edits is to leave their settings empty, so a later change to the roles reaches them.

### For a dotfiles repository

```sh
mmate vscode settings            # print what the extension would write
mmate vscode settings --json     # an object to merge into settings.json
mmate vscode settings --apply    # write it into settings.json, keeping comments
```

`--apply` keeps the comments of your `settings.json` and the other entries of
`modelCapabilityOverrides`. `--file PATH` writes to another file. The output leaves out
`mmate.completions.model` and `mmate.nextEdit.model` when they would only repeat the role.

## The Agents window

The extension declares support for VS Code's Agents window (`capabilities.agentsWindow`), so it runs
there without turning it on by hand. The Agents window lists a language model provider's models when
`chat.agentHost.byokModels.enabled` is on, which **Use Recommended Models** sets. Its Claude harness
does not read `ANTHROPIC_BASE_URL` from `~/.claude/settings.json`
([microsoft/vscode#334169](https://github.com/microsoft/vscode/issues/334169)), so models reach it
through VS Code's own BYOK path, not by pointing Claude at the router.

## With no router, and in the browser

The extension works without the mmate program. Its core is the same Rust code the router runs, built for
WebAssembly: it reads the providers and models from the setting `mmate.config` (the format of
`config.jsonc`, comments allowed), builds the request for a model's API, and sends it with `fetch`. It also
runs in VS Code for the Web (vscode.dev, github.dev), where no process can run.

```jsonc partial
// settings.json
"mmate.config": "{ \"providers\": { \"openrouter\": { \"api\": \"chat\", \"baseUrl\": \"https://openrouter.ai/api/v1\", \"auth\": { \"env\": \"OPENROUTER_API_KEY\" } } }, \"models\": { \"big\": { \"provider\": \"openrouter\", \"id\": \"z-ai/glm-5\" } } }"
```

**Store a Provider's Key** keeps each key in VS Code's secret storage (on the desktop the environment
works too), and **Edit Models and Providers** opens the setting. `mmate.mode` picks the source:
`auto` (the default) uses the mmate router when one answers or can be started and the core when not,
`router` only the router, `standalone` only the core. When `auto` goes to the core, the `mmate` output
channel (**Show Log**) says why the router was passed over.

A repository's `.vscode/settings.json` cannot set `mmate.binary`, `mmate.url` or `mmate.config`, so it
cannot make the extension run its program, call its server or send it a key. `mmate.binary` and
`mmate.url` come from your user settings, but in a remote window (SSH, WSL, a container) only from the
remote settings. `mmate.config` comes from the user settings of your default profile.

The router has more than the core can reach: opencode's models, the ChatGPT login, the discovery of each
provider's model list, and the dashboard's view of every request. In a browser the page itself calls the
provider, so only providers that allow cross-origin requests work there (OpenAI-style APIs and
OpenRouter do; Anthropic does with the `anthropic-dangerous-direct-browser-access` header the
extension adds). Requests that do not go through the router do not show in the dashboard.

## How the extension runs mmate

The extension holds one `mmate attach` command open while VS Code runs. mmate starts or finds the
router, prints its address and stays registered with it until the command's input closes, which
VS Code ending does by itself, so the router leaves on its own.

`mmate` is found on the `PATH`, or by the path `mmate install` recorded when the `PATH` only has a
version manager's shim. The setting `mmate.binary` names it by hand. **Show Log** opens the
extension's log, with every failed completion and next edit, and **Reload Models** reads the router's
models again.

## Agent harnesses

VS Code runs chat sessions in what it calls agent harnesses. The Copilot harness runs the Copilot
SDK in VS Code's Agent Host, a process of its own, and the Local harness runs in the extension host.
The Local harness is deprecated and VS Code will remove it by February 2027
([VS Code docs](https://code.visualstudio.com/docs/agents/run/agent-harnesses)).

- The Agent Host does not read Copilot CLI's `providers.json`: nothing in VS Code's bundled code
  does. It has BYOK handling of its own (`chat.agentHost.byokModels.enabled`), not the file
  [Copilot CLI](/harnesses/copilot-cli/) uses.
- VS Code's BYOK covers chat and utility tasks. Inline suggestions still use GitHub's models, which
  is why mmate's completions and next edit suggestions come from the extension.
- The Copilot CLI you start in VS Code's terminal is the same program as anywhere else, so
  `mmate install shims` covers it.
