---
title: The dashboard
description: "Run mmate with no command: the one place to see which model answers which session, choose models, connect harnesses and fix what is wrong, in any terminal."
sidebar:
  order: 1
---

```sh
mmate
```

The dashboard is mmate's main interface. In a terminal, `mmate` with no command opens it: the place to
see what is going on and to change it, instead of editing files or remembering commands. VS Code's
**mmate: Open Dashboard** opens it in an editor tab.

![The Live tab: requests, tokens, the models in use and the newest requests.](../../../assets/screenshots/1-live.png)

It is not a plugin. It reads the audit log, the config and the
route files that mmate already writes, so it works for every harness (Claude Code, Codex, Copilot CLI,
Antigravity CLI, VS Code) and needs neither a running router nor the Claude Code band. It never starts the router or
keeps it alive. In a pipe or a script, `mmate` prints the help instead.

## What each tab shows

| Tab | What it is for |
|-----|----------------|
| **1 Live** | Requests, how many went to your models, tokens, what that saved against Claude's list price, a graph of the window, the models in use and the newest requests. `m` switches every harness between `on`, `native` and `off`. |
| **2 Sessions** | One row per session: its harness, the model it goes to now, how many requests and tokens, when it was last seen and its route. The side panel shows the model the client asked for against the one that answered, and every model the session used. `o`, `n` and `x` send the session to your models, to its own vendor or off; `c` makes it follow its harness again. |
| **3 Models** | Every model with where it comes from, its key, its use in the window and the last check. `d` makes it the default model, `H`, `S`, `O` and `F` send Claude Code's `haiku`, `sonnet`, `opus` and `fable` to it, `c` sends it a one-token request, `C` checks the models in use, `r` reloads the providers' model lists and `/` filters by any word. |
| **4 Providers** | Every provider with its API, its base URL, whether its key is stored (never the key itself) and how many models it lists, then the stored keys that no provider uses. `a` adds a provider, `e` edits it, `s` stores or replaces its key, `S` forgets the key, `x` removes the provider and `r` reloads the model lists. |
| **5 Log** | Every request in the window. `e` shows only the failures and `Enter` opens the whole audit line. |
| **6 Setup** | Where mmate is connected: Claude Desktop, the Claude Code plugin, the VS Code extension, the Claude Code extension, the shims on the `PATH` and the Antigravity subagent, each with what its check found. `i` installs the selected one, `u` removes it, `a` on the VS Code row writes the recommended VS Code settings, and `r` checks again. |
| **7 Health** | The checks of `mmate doctor`. `r` runs the full check. |

`w` changes the window of requests that is counted (5 minutes, 15 minutes, 1 hour, 6 hours, 24 hours).
`?` lists the keys and `q` leaves.

Changes are written at once: `d`, `H`, `S`, `O` and `F` on the Models tab, and everything on the Providers
tab, edit `config.jsonc` with its comments kept, and refuse a change that would leave a config that
does not load. A running router reads the config again within seconds. Route changes are the files
`mmate mode` writes.

![The Sessions tab: one row per session with its harness, model and route.](../../../assets/screenshots/2-sessions.png)

![The Models tab: every model, its key and the last check.](../../../assets/screenshots/3-models.png)

![The Providers tab: each provider with its API, base URL, key and models.](../../../assets/screenshots/4-providers.png)

![The Setup tab: each connection and what its check found.](../../../assets/screenshots/6-setup.png)

## Providers and keys

The Providers tab is where a provider and its key are set up, so neither needs `mmate auth add` or a
hand edit of `config.jsonc`. Both still work and see the same files.

1. Press `a` and choose what to start from: OpenRouter, Ollama, an OpenAI-compatible endpoint, an
   Anthropic-compatible endpoint, or nothing (Custom, where you also choose the `responses` API).
   A preset only fills fields in. Each can be changed.
2. Fill the form. `Tab` and `Shift-Tab` move between fields, `Enter` moves on and, on the last field,
   saves, and `Esc` cancels. The cursor starts on the first field that needs you: for OpenRouter that
   is the key. `←` and `→` change the API.
3. The provider is written into `config.jsonc` and its models are asked for at once. If the list cannot
   be read, the provider's panel says why (a 401 means the key is wrong).

![The form that adds a provider: the key is typed or pasted and shows only as dots.](../../../assets/screenshots/4-providers-add.png)

The **credential** is the name the key is stored under: the provider points at it with
`"auth": { "credential": "openrouter" }`, and two providers can share one. Leave it empty for a
provider that needs no key, such as Ollama. The **key** is typed or pasted, drawn only as one dot for
each character, and kept in [the OS keychain](/models/subscriptions/#keep-keys-in-the-os-keychain)
(or `credentials.json` in [the state folder](/reference/environment/#files), where there is none),
never in the config. It is drawn nowhere else, and no message, error or log of the dashboard carries it.
`s` on a provider stores a key, or replaces the one stored; an empty key in the edit form keeps the
stored one. `S` forgets a key, and asks first. `x` removes a provider and asks first, and offers to
forget its key when no other provider uses it.

A change the config would refuse is not written, and the form stays open with the reason: a provider
whose name is taken, a base URL that is not `http://` or `https://`, a key with a space in it, a key
typed over the name of one already stored (press `s` on a provider to replace a key). Removing a
provider that a model of yours still names is refused too, and the question lists those models. The
key is stored only after the config change is accepted.

Providers that opencode or the Codex login bring are listed, and are changed there.

Paste into a field as in any terminal. Where the terminal marks a paste, it goes only to the field that
has the cursor. A Windows console does not mark it and sends typed keys, which a field takes the same
way; with no form open, a run of 12 or more characters at once is ignored with a message, so pasted
text never answers a question or opens a form.

## Sessions that name no session

Claude Code and Codex name their session in every request. A client that does not appears as one row
for its harness, with `(copilot)` for a name. Its route can only be set for the whole harness, with `m`
on the Live tab or `mmate mode --harness copilot`.

The audit log records the harness that sent each request (`harness`), as far as the request says.
Lines from before that was added are told apart by their path and session.

## Colors

The dashboard uses 24-bit color where the terminal has it, 256 colors elsewhere, and none when
`NO_COLOR` is set. It needs a window of at least 64 columns by 16 rows.
