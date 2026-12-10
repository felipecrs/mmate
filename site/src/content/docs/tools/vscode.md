---
title: VS Code
description: Your models in VS Code's chat, as inline completions and as next edit suggestions, and the settings that point Copilot Chat at them.
sidebar:
  order: 4
---

mmate has a VS Code extension, `mmate.vsix`. It needs the `mmate` program, which starts the router
when none runs.

```sh
mmate install vscode
```

This downloads the `mmate.vsix` of your mmate's version, installs it in `code` and
`code-insiders`, and lists it in `enable-proposed-api` of VS Code's `argv.json`. Restart VS Code
once. Without the proposed APIs everything but next edit suggestions works. `--vsix FILE` installs a
file you already have.

## Chat

Every model of your router is in the chat's model picker, in the `mmate` group, with tool calls,
images and thinking. Each is named by its `name`, then the model: `GLM-5 · custom/big`, so two
models of one name never look the same. Each model answers as its family (`claude-haiku-5.5`,
`gpt-5.4`), derived from its upstream id or set with `family`, so Copilot Chat gives it that family's
prompts and tools.

## Inline completions

Ghost text from an mmate model, next to Copilot's or instead of it. The setting
`mmate.completions.mode` is `off`, `with-copilot` or `instead-of-copilot`.

The router does the work. `POST /__complete` takes the text around the cursor and the open files
most like it, builds the prompt, trims the answer to what belongs at the cursor and caches it. The
extension only sends the context and shows the result.

The model is the `completions` role (below). Without one, mmate chooses a small, fast model (a
haiku, mini or flash). The setting `mmate.completions.model` sets it for one VS Code.

## Next edit suggestions

After you change something, the lines you are likely to change next: finish the same change further
down, or update a use of what you renamed. They show as VS Code's inline edits
(`mmate.nextEdit.mode`, same values as above). The extension tracks your recent edits, and
`POST /__edit` has a model rewrite the window and works out the lines that changed. The model is the
`nextEdit` role, or the setting `mmate.nextEdit.model`. This needs the proposed APIs.

## Roles

Copilot Chat has model settings for its Ask agent, implementation, and the Explore, search and
execution subagents. mmate fills each, and its own completions and next edits, from one list of
roles. A role left out gets mmate's choice: the default model for `chat` and `implement`, a small,
fast model for the others.

```jsonc partial
{
  "tools": {
    "vscode": {
      "roles": { "chat": "custom/big", "implement": "custom/big", "explore": "custom/fast", "search": "custom/fast",
                 "execution": "custom/fast", "completions": "custom/fast", "nextEdit": "custom/fast" }
    }
  }
}
```

The extension's settings panel shows what each Copilot Chat setting should point at and sets them
all in one go (the command `mmate.useRecommended`).

### For a dotfiles repository

```sh
mmate vscode settings            # print what the extension would write
mmate vscode settings --json     # an object to merge into settings.json
mmate vscode settings --apply    # write it into settings.json, keeping comments
```

`--apply` keeps the comments of your `settings.json` and the other entries of
`modelCapabilityOverrides`. `--file PATH` writes to another file.

## How the extension runs mmate

The extension holds one `mmate attach` command open while VS Code runs. mmate starts or finds the
router, prints its address and stays registered with it until the command's input closes, which
VS Code ending does by itself, so the router leaves on its own.

`mmate` is found on the `PATH`, or by the path `mmate install` recorded when the `PATH` only has a
version manager's shim. The setting `mmate.binary` names it by hand. The command `mmate.showLog`
opens the extension's log.

## Agent harnesses

VS Code runs chat sessions in what it calls agent harnesses. The Copilot harness runs the Copilot
SDK in VS Code's Agent Host, a process of its own, and the Local harness runs in the extension host.
The Local harness is deprecated and VS Code will remove it by February 2027
([VS Code docs](https://code.visualstudio.com/docs/agents/run/agent-harnesses)).

- The Agent Host does not read Copilot CLI's `providers.json`: nothing in VS Code's bundled code
  does. It has BYOK handling of its own (`chat.agentHost.byokModels.enabled`), not the file
  [Copilot CLI](/tools/copilot-cli/) uses.
- VS Code's BYOK covers chat and utility tasks. Inline suggestions still use GitHub's models, which
  is why mmate's completions and next edit suggestions come from the extension.
- The Copilot CLI you start in VS Code's terminal is the same program as anywhere else, so
  `mmate install shims` covers it.
