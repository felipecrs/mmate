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
VS Code) and needs neither a running router nor the Claude Code band. It never starts the router or
keeps it alive. In a pipe or a script, `mmate` prints the help instead.

## What each tab shows

| Tab | What it is for |
|-----|----------------|
| **1 Live** | Requests, how many went to your models, tokens, what that saved against Claude's list price, a graph of the window, the models in use and the newest requests. `m` switches every harness between `on`, `native` and `off`. |
| **2 Sessions** | One row per session: its harness, the model it goes to now, how many requests and tokens, when it was last seen and its route. The side panel shows the model the client asked for against the one that answered, and every model the session used. `o`, `n` and `x` send the session to your models, to its own vendor or off; `c` makes it follow its harness again. |
| **3 Models** | Every model with where it comes from, its key, its use in the window and the last check. `d` makes it the default model, `H`, `S` and `O` send Claude Code's `haiku`, `sonnet` and `opus` to it, `c` sends it a one-token request, `C` checks the models in use, `r` reloads the providers' model lists and `/` filters by any word. |
| **4 Log** | Every request in the window. `e` shows only the failures and `Enter` opens the whole audit line. |
| **5 Setup** | Where mmate is connected: Claude Desktop, the Claude Code plugin, the VS Code extension and the shims on the `PATH`, each with what its check found. `i` installs the selected one, `u` removes it, `a` on the VS Code row writes the recommended VS Code settings, and `r` checks again. |
| **6 Health** | The checks of `mmate doctor`. `r` runs the full check. |

`w` changes the window of requests that is counted (5 minutes, 15 minutes, 1 hour, 6 hours, 24 hours).
`?` lists the keys and `q` leaves.

Changes are written at once: `d`, `H`, `S` and `O` edit `config.jsonc` with its comments kept, and
refuse a change that would leave a config that does not load. A running router reads the config again
within seconds. Route changes are the files `mmate mode` writes.

![The Sessions tab: one row per session with its harness, model and route.](../../../assets/screenshots/2-sessions.png)

![The Models tab: every model, its key and the last check.](../../../assets/screenshots/3-models.png)

![The Setup tab: each connection and what its check found.](../../../assets/screenshots/5-setup.png)

## Sessions that name no session

Claude Code and Codex name their session in every request. A client that does not appears as one row
for its harness, with `(copilot)` for a name. Its route can only be set for the whole harness, with `m`
on the Live tab or `mmate mode --harness copilot`.

The audit log records the harness that sent each request (`harness`), as far as the request says.
Lines from before that was added are told apart by their path and session.

## Colors

The dashboard uses 24-bit color where the terminal has it, 256 colors elsewhere, and none when
`NO_COLOR` is set. It needs a window of at least 64 columns by 16 rows.
