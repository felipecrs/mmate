---
title: Troubleshooting
description: Check the setup, see what the router did, and capture the exact request a provider rejects.
sidebar:
  order: 4
---

Start with the check:

```sh
mmate doctor
```

It checks the config, the router, the shim in each Claude Desktop and Claude Code extension binary, the band, the extension and
the shims. Each failing line ends with the command that repairs it, and a harness you do not have is
a note, not a failure. `mmate doctor --models` also sends each model a short request.
`mmate doctor --quiet` is for scripts: silent when the setup works, exit 1 when not. With `--models` it still
prints a throttled model, and exits 0.

## What is it doing

```sh
mmate status            # requests per model over the last hour, the route, and what the last doctor found
mmate status --minutes 10 --model big
mmate logs -n 50        # the last requests
mmate check             # a short request to each model the config points at, with the reason for a failure
mmate probe big         # what is odd about a model, and the config that fixes it
```

`mmate status` is quick: it asks the router and does not check the setup again. It has a TOK/S
column: the median tokens per second while the model writes, after the first token. The band in
Claude Code shows that number and the wait for the first token.

The audit log is JSON lines, one per model request, at `audit.jsonl` in [the state
folder](/reference/environment/#files). `"auditLog": ""` turns it off.

## A provider rejects the request

```sh
mmate debug on
# repeat the request
mmate logs
```

The audit line of that request has a `dump` path: a file with the URL, the headers without
credentials, the whole body sent to the provider and the reply. The conversation is in it. `mmate debug off`
stops saving dumps, and `mmate debug clear` deletes them. The last 200 are kept, and no restart is
needed. The same files can be [replayed on another model](/guides/replay/).

## Common causes

| What you see | Cause and fix |
|--------------|---------------|
| The shim exits 78 | The config does not load or the router cannot start. The message says why and what to run. |
| `no config at <path>` | Run `mmate setup`, or point `--config` or `MMATE_CONFIG` at your file. |
| A model fails with 401, or the key "is not set" | The key comes from `auth.env`, and the router was started without that variable (Claude Desktop and VS Code do not pass your shell's). Store it with `mmate auth add NAME` and use `"auth": { "credential": "NAME" }`. |
| `no model "x"; did you mean y?` | A typo in a `--model`, `/model` or setting. `mmate models` lists the names. |
| A Claude Desktop session runs without mmate | Desktop downloaded a new Claude Code. Run `mmate install desktop`, then start a new session. |
| The Claude Code extension's chat runs without mmate | It updated while no router ran. Run `mmate install claude-vscode`, then start a new chat. It also installs mmate's VS Code extension, which [keeps a router running](/harnesses/claude-code/#after-an-extension-update). |
| On Windows, `claude` in Git Bash or from a program runs without mmate | The shim is a `.cmd` from an older mmate. Run `mmate install shims`. |
| `mmate install` says another program holds the file | Close Claude Desktop, or wait for your antivirus, and run it again. |
| The port is in use by another program | Set `"listen": { "port": N }` in the config. |
| An opencode model is missing | `mmate refresh` reads opencode and every provider again. `mmate models` lists what the router has. |
| A config edit has no effect | A file that does not load is ignored and the previous config keeps serving; `mmate doctor` shows the error. `listen.host`, `listen.port` and `auditLog` are read at start: `mmate restart`. |
| A model answers wrongly after a switch from Claude | Switching mid-session can fail on thinking-block signatures. Start a new session. |
