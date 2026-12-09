# Security model

## What mmate does

mmate is a router on `127.0.0.1`. Coding tools (Claude Code, Codex, GitHub Copilot CLI, VS Code) send
their model requests to it, and it forwards each to the provider of the model named, translated to
that provider's format and sent with that provider's key. A request for a model that is not in
the config goes to Anthropic or OpenAI with the client's own login, unchanged.

mmate sees every prompt and every key it forwards. This page says what it does with them.

## What it listens on

The router binds to `127.0.0.1` and no other address, on port 8789 by default. Other machines
cannot reach it.

Any program on your machine can: the router has no login of its own, because it holds only keys you
gave it for models you chose. A program that can talk to the port can spend those keys, the same
way a program that can read `credentials.json` can. Both need to run as you, or as an administrator.
Do not set `listen.host` to an address other machines can reach.

## What it keeps

| What | Where | Notes |
|------|-------|-------|
| Keys from `mmate login` and `credentials set`, and keys copied from opencode | `credentials.json` in the state folder | Plain text, in a file only you can read (mode 600 on Linux and macOS, your profile's permissions on Windows). |
| Subscription tokens (`claude-code`, `codex`) | The tool's own file | Read each time, never copied. |
| The audit log | `audit.jsonl` | The model, status, timings, token counts and session id. Never the conversation. `"auditLog": ""` turns it off. |
| Debug dumps | `dumps/` | The whole request, conversation included. Only after `mmate debug on`. `mmate debug off` deletes them. |

## What a provider receives

- Its own key. A client's `authorization`, `x-api-key` and `cookie` are never passed on.
- `user-agent: mmate/<version>`, unless you set one.
- The request body without `safeguards` and `metadata`, which carry the working directory, git
  state and account ids.

## Failing closed

If the config cannot be loaded or the router cannot start, the shim a tool is launched through exits
78 with the reason, instead of starting Claude Code on your subscription behind your back.
`fallbackToClaude` is off by default for the same reason. `mmate mode off` is the one deliberate
bypass.

## The shim

`mmate install claude` replaces a binary that Claude Desktop launches with a copy of mmate, and
keeps the original beside it. This is the same change you could make by hand. Desktop checks its
own downloads and may put the original back, which `mmate install` then handles. `mmate uninstall`
restores it.

## The VS Code extension

It sends the router the text around your cursor, the open files most like it and your recent edits,
to build a completion or a next edit. The router sends them to the model you configured for it.
There is no mmate server: nothing goes to the author. The extension's processes are started hidden,
and it holds one `mmate attach` command, nothing else.

## Reporting a vulnerability

Report it privately through
[GitHub's security advisories](https://github.com/felipecrs/mmate/security/advisories/new). Do not
open a public issue for it. Include the version (`mmate --version`), what you did and what happened.
