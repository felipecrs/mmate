---
title: How it works
description: "The router, the shim and the handover: what runs, how a request is routed, and how mmate starts and stops."
sidebar:
  order: 1
---

mmate is one program that does three jobs: the command line, the shim a tool launches, and the
router.

```mermaid
flowchart LR
    subgraph tools["Your tools"]
        CC["Claude Code"]
        CX["Codex"]
        CP["Copilot CLI"]
        VS["VS Code"]
    end
    CC --> R
    CX --> R
    CP --> R
    VS --> R
    R["router<br/>127.0.0.1:8789"]
    R -->|"model in config"| P["Provider<br/>own format and key"]
    R -->|"anything else"| A["Anthropic or OpenAI<br/>client's own login"]
```

## The router

The router is an HTTP server on `127.0.0.1`. It has a front for each API a tool speaks (Anthropic
Messages, OpenAI Responses) and a few routes of its own ([HTTP endpoints](/reference/endpoints/)).
For each request it:

1. finds the model: a handle, an alias, or a Claude id that a `picker` or `delegate` entry maps to
   a handle;
2. applies the model's settings: the output limit, vision, the reasoning level, dropped fields;
3. translates the request to the provider's wire format and sends it with the provider's key, its
   headers and its user agent;
4. translates the reply back, streaming as it arrives, and writes one audit line;
5. on a 429, a 402, a 5xx or a failed connection, tries the model's `fallback` list.

A request for a model that is not in your config goes to Anthropic unchanged, with the client's own
login. mmate stores no credentials of that login.

## The shim

The same binary is the shim. For Claude Desktop, `install` replaces the Claude Code binary Desktop
launches with a copy of mmate, and keeps the original beside it. When Desktop starts a session, the
shim:

1. finds the router, or starts one;
2. registers the session with it, and holds that connection open;
3. starts the original with the router's address and the context window the session should use;
4. passes signals on, and exits with the original's status.

If the config cannot be loaded or the router cannot start, it exits 78 with the reason. For
`codex` and `copilot`, `mmate shim add` makes a launcher with the tool's own name that does the same.

## One router, many sessions

The first session starts a shared router (`serve --on-demand`), detached. Later sessions reuse it.
Each session holds one registration connection, and the router exits ten seconds after the last one
closes. A session that crashes unregisters itself, because the kernel closes its socket. If the
router is lost mid-session, the next shim starts another.

## Replacing the program while it runs

A new `mmate` on disk takes over the same port within two seconds. The running router notices the
new file, starts it with the listening socket handed over, and exits once the successor answers, so
no session restarts and no request is refused. Edits to the config file are picked up the same
way, within a couple of seconds.

## The VS Code side

VS Code has no shim. The extension runs `mmate attach`, which starts or finds the router, prints
its address and stays registered until VS Code closes its input. The router does the heavy parts of
completions and next edit suggestions, so the extension stays small ([VS Code](/tools/vscode/)).

## Harnesses

A harness is a coding tool pointed at the router. Providers and models are shared by every harness,
and each has its own section under `harnesses` in the config.

```
src/harness/<name>/   how the harness is pointed at the router (install, doctor), its settings and routing
src/translate/        wire formats: Anthropic Messages <-> OpenAI chat completions and Responses
src/upstream.rs       what a provider is sent for a request (shared by the router and `probe`)
src/router.rs         the HTTP server: a front per harness API, audit log, streaming
```

Adding one means a module that implements `harness::Harness`, its settings type in
`config::Harnesses`, and a front in the router for the API it speaks.
