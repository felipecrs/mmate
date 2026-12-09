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

It checks every tool, the config and every model, and says what to run to repair what it finds.
`mmate health` is the same for a script or an agent hook: silent when the setup works, and the repair
when not.

## What is it doing

```sh
mmate status            # requests per model over the last hour, and what needs repair
mmate status --minutes 10 --model custom/big
mmate logs -n 50        # the last audit lines
mmate check             # a one-token request to every model, with latency
```

`mmate status` has a TOK/S column: the median tokens per second while the model writes, after the
first token. The Claude Code band has a speed column with that number and the wait for the first
token.

The audit log is JSON lines, one per model request, at `audit.jsonl` in [the state
folder](/reference/environment/). `"auditLog": ""` turns it off.

## A provider rejects the request

```sh
mmate debug on
# repeat the request
mmate logs
```

The audit line of that request has a `dump` path: a file with the URL, the headers without
credentials and the whole body sent to the provider. The conversation is in it, so `mmate debug
off` deletes the dumps. The last 30 are kept, and no restart is needed.

## Common causes

| What you see | Cause and fix |
|--------------|---------------|
| The shim exits 78 | The config does not load or the router cannot start. The message says why and what to run. |
| Claude Desktop runs without mmate after an update | Desktop unpacked a new Claude Code. Run `mmate install claude`. |
| `mmate install` says another program holds the file | Close Claude Desktop, or wait for your antivirus, and run it again. |
| A model is missing | `mmate refresh` rereads opencode. `mmate models` lists what the router has. |
| A config edit has no effect | A file that does not parse is ignored and the previous config keeps serving. `mmate doctor` shows the error. `listen` and `auditLog` are read once, at start. |
| A model answers wrongly after a switch from Claude | Switching mid-session can fail on thinking-block signatures. Start a new session. |
