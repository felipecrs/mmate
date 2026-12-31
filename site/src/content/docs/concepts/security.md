---
title: Security model
description: What the router listens on, which keys it holds, what each provider receives, and what is never sent.
sidebar:
  order: 2
---

mmate sits between your harnesses and your models, so it sees every prompt and every key it forwards.
This page says what it does with them.

## What it listens on

The router listens on `127.0.0.1`, port 8789 by default. `listen.host` must be a loopback address:
mmate refuses any other. Other machines cannot reach the router.

Any program on your machine can: the router has no login of its own, because it holds only keys you
gave it for models you chose. A program that can talk to the port can spend those keys, the same
way a program that can read `credentials.json` can. Reading the file needs a program that runs as you or as an
administrator; the port is open to every program and every user of the computer.
The router is also the HTTP proxy of a Claude Code session, so a program that talks to the port can have it
connect to any host and port too, as it could by connecting itself. With a proxy of your own in the router's
environment (`HTTPS_PROXY`), it connects through that proxy, with the user and password in its URL.

A web page that points its own domain name at `127.0.0.1` (DNS rebinding) is refused. To your browser
the router would then be that page's own site, but its requests still name the page's domain, and a
request that names another host gets a 403. The router answers to `localhost`, to loopback addresses
and, through the proxy only, to `api.anthropic.com` (Claude Code), on any port.

`listen.allowedHosts` adds names to those, for a program that reaches this machine under another one,
such as a container. It is empty by default. List only a name whose DNS you trust: whoever controls it
can point a web page at the router under that name.

Nor can a web page use it by calling `127.0.0.1` directly. A browser marks a page's request with an
`Origin` or a `Sec-Fetch-Site` header, and the router answers it with a 403 on every route, a page
served by `localhost` included. A browser extension or a desktop app, whose origin is its own
(`chrome-extension://…`, a Tauri app's `http://tauri.localhost`), is served, whatever
permissions an extension has.

## What it keeps

| What | Where | Notes |
|------|-------|-------|
| Keys you store with the dashboard, `mmate auth add` or `mmate auth login console` | [The OS keychain](/models/subscriptions/#keep-keys-in-the-os-keychain), or `credentials.json` in [the state folder](/reference/environment/#files) where there is none | In the file they are plain text, readable only by you (mode 600 on Linux and macOS, your profile's permissions on Windows), as opencode keeps its own. |
| opencode's keys, while `sources.opencode` is on | The same places, as `opencode:<provider>` | Copied each time the router reads opencode. Turning opencode off stops the copying; `mmate auth remove` deletes what was copied. |
| Claude and Codex login tokens (`claude-code`, `codex`) | The harness's own file | Read each time, never copied. |
| A key from `auth.env` | The router's environment | Read when a request needs it. |
| The audit log | `audit.jsonl` | The model, status, timings, token counts and session id. Never the conversation. `"auditLog": ""` turns it off. |
| Debug dumps | `dumps/` | The whole request and its reply, conversation included, Claude's own too, without credentials. Only after `mmate debug on`; `mmate debug clear` deletes them. |
| Claim check verdicts | `claims.jsonl`, beside the audit log | Time, session id and whether the reply was flagged. A flagged one adds the quoted claim and the reason; a failed check adds the kind of failure, such as a timeout or `http 429`. Only while [`claimCheck`](/guides/claim-check/) is set. |

In the keychain, stored keys are encrypted with your login and are not in a file that a backup, a
sync folder or a program reading your files would pick up. It does **not** keep them from
a program that runs as you and asks the keychain: Windows Credential Manager, an unlocked Secret
Service and the macOS `security` tool that mmate uses all answer it without a prompt.

## What a provider receives

- Its own key, and none of the harness's: a harness's `authorization`, `x-api-key` and `cookie` headers
  are never passed on, and `forwardHeaders` refuses them.
- `user-agent: mmate/<version>`, unless you set one (opencode's providers get opencode's).
- The request body without `safeguards` and `metadata`, which carry the working directory, git
  state and account ids, unless its `drop` keeps them. A provider that is not sent `safeguards`
  [cannot approve its own tool calls](/guides/auto-mode/#who-reviews) in Auto mode.

With [`claimCheck`](/guides/claim-check/) set, the model you name there also receives your messages, the
agent's tool calls with their output, and its final reply, after every turn, Claude's own turns included. For a
flagged reply it also gets lines from anywhere in that conversation, the reports of finished background tasks and
other sessions among them.

Claude Code's requests for a Claude model go to Anthropic with your own login, unchanged. Claude
Code's HTTPS (sign-in, Remote Control) passes through the router as a tunnel it does not read, and the
plain-HTTP requests of a session's programs for other hosts are passed on to them. Nothing else is passed
through ([How it works](/concepts/how-it-works/#the-router), [Remote Control](/harnesses/claude-code/#remote-control)).

## Tool calls a model writes as text

Some open models write a tool call into their reply instead of calling the tool. Where the router translates a reply,
it makes such text the call when it is a complete one, the last thing in a finished reply and outside code blocks, so
your harness runs it like any other call, under the same permissions. A reply that ends by quoting a call outside a
code block would run it too ([ADR 0018](https://github.com/felipecrs/mmate/blob/master/docs/adr/0018-translation-never-drops-silently.md)).

## Failing closed

If the config cannot be loaded or the router cannot start, the shim exits 78 with the reason instead
of starting Claude Code on your subscription behind your back. `harnesses.claude.fallbackToNative` is
off by default for the same reason: answering from Claude spends the subscription. So is
`harnesses.codex.fallbackToNative`, which spends the ChatGPT plan or the OpenAI API key. `mmate mode off`
is the one deliberate bypass.

It does the same when something would take the session around mmate: a cloud provider switch or a base URL in the `env`
of a settings file, `~/.claude.json` or `--settings`, or a cloud switch in your shell
([Safeguards](/harnesses/claude-code/#safeguards)).

## The shim in Claude Desktop and VS Code

`mmate install desktop` replaces the Claude Code binary that Claude Desktop launches with a copy of
mmate, keeps the original beside it, and records the copy's size in Desktop's `.payload` file so
Desktop does not download Claude Code over it ([ADR 0011](https://github.com/felipecrs/mmate/blob/master/docs/adr/0011-desktop-payload-records-the-shim.md)).
This is the same change you could make by hand. `mmate uninstall desktop` puts both back.

`mmate install claude-vscode` does the same to the binary inside Anthropic's Claude Code extension
for VS Code, and the router repeats it in each version an update adds
([ADR 0053](https://github.com/felipecrs/mmate/blob/master/docs/adr/0053-the-shim-goes-inside-the-claude-code-extension.md)).
It also installs mmate's VS Code extension, so that a router runs while VS Code does. If you did not
have that extension, what would send your code as you type starts off.
`mmate uninstall claude-vscode` puts the originals back and stops the router from repeating it.

## The VS Code extension

The extension sends the router the text around your cursor, the open files most like it and your
recent edits, to build a completion or a next edit. The router sends them to the model you chose for
that. Files that hold secrets, and VS Code's settings, are [left out](/harnesses/vscode/#files-left-out):
`.env` files, private keys, credential files and the rest of `mmate.exclude`.

The list is by file name, so a key pasted into any other file is sent like the rest of it. Chat sends
what you attach and what an agent reads or its tools return, screenshots included, whatever the list says.

There is no mmate server: nothing goes to the author. The extension starts its processes hidden and
holds one `mmate attach` command, nothing else.

## Reporting a problem

Report a vulnerability through [GitHub's private reporting](https://github.com/felipecrs/mmate/security/advisories/new),
not in a public issue. Include the version (`mmate --version`), what you did and what happened.
