---
title: Security model
description: What the router listens on, which keys it holds, what each provider receives, and what is never sent.
sidebar:
  order: 2
---

mmate sits between your tools and your models, so it sees every prompt and every key it forwards.
This page says what it does with them.

## What it listens on

The router binds to `127.0.0.1` and no other address. Other machines cannot reach it. Another
program on your machine, running as any user, can: the router has no login of its own, because it
holds only keys you gave it for models you chose. Do not set `listen.host` to an address other
machines can reach.

## What it keeps

- **Keys you store** with `mmate login` or `mmate credentials set`, and keys copied from opencode,
  are in `credentials.json` in your user's state folder. They are in plain text, in a file only you can
  read (mode 600 on Linux and macOS, your profile's permissions on Windows), as opencode keeps its
  own.
- **Subscription tokens** (`claude-code`, `codex`) are read from the tool's own file each time. mmate
  does not copy them.
- **Environment variables** named by `apiKeyEnv` are read when a request needs them.
- **The audit log** (`audit.jsonl`) holds one line per request: the model, status, timings, token
  counts and the session. It does not hold the conversation.
- **Debug dumps** hold the whole request, conversation included, and exist only after `mmate debug
  on`. `mmate debug off` deletes them.

## What a provider receives

- Its own key, and none of the client's: a client's `authorization`, `x-api-key` and `cookie` are
  never passed on, and `forwardHeaders` refuses them.
- `user-agent: mmate/<version>`, never the client's, unless you set it.
- The request body, without `safeguards` and `metadata`, which carry the working directory, git
  state and account ids.

A request for a model that is not in your config goes to Anthropic with the client's own login,
unchanged.

## Failing closed

If the config cannot be loaded or the router cannot start, a shim exits 78 instead of starting Claude
Code on your subscription behind your back. `fallbackToClaude` is off by default for the same reason:
answering from Claude spends the subscription.

## The VS Code extension

The extension sends the router the text around your cursor, the open files most like it and your
recent edits, to build a completion or a next edit. The router sends them to the model you
configured for it. Nothing goes to an mmate server, because there is none.

## Reporting a problem

Report a vulnerability through [GitHub's private reporting](https://github.com/felipecrs/mmate/security/advisories/new)
and not in a public issue.
