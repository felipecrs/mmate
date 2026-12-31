---
title: How it works
description: "The router, the shim and the handover: what runs, how a request is routed, and how mmate starts and stops."
sidebar:
  order: 1
---

mmate is one program that does three jobs: the command line, the shim a harness is launched through,
and the router.

```mermaid
flowchart LR
    subgraph harnesses["Your harnesses"]
        CC["Claude Code"]
        CX["Codex"]
        CP["Copilot CLI"]
        AG["Antigravity CLI"]
        VS["VS Code"]
    end
    CC --> R
    CX --> R
    CP --> R
    AG --> R
    VS --> R
    R["router<br/>127.0.0.1:8789"]
    R -->|"one of your models"| P["Its provider<br/>in its API, with its key"]
    R -->|"Claude Code asking for Claude"| A["Anthropic<br/>your own login"]
```

## The router

The router is an HTTP server on `127.0.0.1`. It answers the APIs the harnesses speak (Anthropic
Messages for Claude Code and Copilot CLI, OpenAI Responses for Codex, Google's Gemini API for `agy`) and a few routes of its own
([HTTP endpoints](/reference/endpoints/)). For each request it:

1. finds the model: a model name such as `big`, a short name such as `big`, or a Claude
   name that `harnesses.claude.models` maps to one of your models;
2. applies the model's settings: the output limit, vision, the reasoning level, dropped fields;
3. translates the request to the provider's API and sends it with the provider's key and headers;
4. translates the reply back, streaming as it arrives, and writes one audit line;
5. on a 429, a 402, a 5xx or a failed connection, tries the model's `fallback` list. A gateway's failure
   under an odd status (424, 425, 423, 421, 499) is told as a 503, so the harness retries it.

A model the router does not have is not sent anywhere else, with one exception: Claude Code's
requests for a Claude model (`claude-…`) go to Anthropic unchanged, with your own Claude login.
Any other unknown name is answered with a 404 that names the closest model, so a typo never ends up
on your subscription. Codex, Copilot CLI and `agy` have no such pass-through: a model of theirs that the
router does not have gets the 404, except that `agy`'s Gemini models are answered by yours.

## The shim

The same program is the shim. For Claude Desktop, `mmate install desktop` replaces the Claude Code
binary Desktop launches with a copy of mmate and keeps the original beside it, and
`mmate install claude-vscode` does the same in Anthropic's VS Code extension. The shims that
`mmate install shims` writes for `claude`, `codex`, `copilot` and `agy` do the same job on your `PATH`.
When a session starts, the shim:

1. finds the router, or starts one;
2. registers the session with it, and holds that connection open;
3. starts the real harness pointed at the router, on the model you chose, with the context window the
   session should use;
4. passes signals on, and exits with the harness's status.

If the config cannot be loaded or the router cannot start, it exits 78 with the reason. It never
runs Claude Code on your subscription behind your back.

## One router, many sessions

The first session starts a shared router in the background. Later sessions reuse it. Each session
holds one registration connection, and the router exits ten seconds after the last one closes. A
session that crashes unregisters itself, because the system closes its socket. If the router is lost
mid-session, the next shim starts another. `mmate start`, `stop` and `restart` handle it by hand.

## Replacing the program while it runs

A new `mmate` on disk takes over the same port within two seconds. The running router notices the
new file, starts it with the listening socket handed over, and exits once the new one answers, so
no session restarts and no request is refused. Edits to the config are picked up the same way.

## The VS Code side

VS Code has no shim. The extension runs `mmate attach`, which starts or finds the router, prints
its address and stays registered until VS Code closes. The router does the heavy parts of
completions and next edit suggestions, so the extension stays small ([VS Code](/harnesses/vscode/)).
