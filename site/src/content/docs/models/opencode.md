---
title: opencode's models
description: Use the models and credentials of your installed opencode in every harness mmate serves, with no setup of their own.
sidebar:
  order: 4
---

If you use [opencode](https://opencode.ai), you already told it where your models are and which
keys to use. mmate reads that.

```sh
mmate opencode on
```

This sets `sources.opencode` in your config, and the band in Claude Code has the same switch.
`mmate opencode off` undoes it, and only edits that key. `mmate opencode status` says whether it is on.

## What you get

Every model of your opencode (v1.x and v2) as `opencode/<provider>/<model>`, with the credentials
opencode already has, your own models from opencode's config, and a ChatGPT plan you signed in
with, through the Codex backend.

Every ten minutes, and when you run `mmate refresh` or press Reload models in the band,
the router starts `opencode serve` for a few seconds, reads its models and
credentials, and stops it. opencode runs in your home folder, so no project's plugins or config
load. Requests then go straight from mmate to each model's own endpoint:

- the Anthropic Messages API as it is, with no translation;
- OpenAI chat completions and OpenAI Responses, translated;
- the user agent (`opencode/<version>`), session headers and cache key that opencode itself sends.
  Providers you define yourself keep mmate's user agent.

While `sources.opencode` is on, opencode's keys are copied into
[the OS keychain](/models/subscriptions/#keep-keys-in-the-os-keychain) (or mmate's
`credentials.json`, where there is none) as `opencode:<provider>`, so the router can send them
without opencode running. Turning opencode off
stops the copying but leaves what was copied: `mmate auth list` shows it and `mmate auth remove`
deletes it. With opencode v2, an OAuth token about to end is renewed by asking opencode for a short
answer.

When `opencode` is not on the `PATH`, name it (a relative path starts at your home folder):

```jsonc
{ "sources": { "opencode": { "command": "/path/to/opencode" } } }
```

## What of opencode's plugins is reproduced

opencode plugins can add headers and change the base URL of a request. The ones opencode ships are
reproduced:

- the ChatGPT backend's: `originator`, `session-id`, the Codex base URL, and no output limit;
- GitHub Copilot's: `Openai-Intent`, `X-GitHub-Api-Version`, `X-Interaction-Type`,
  `X-Interaction-Id`, `x-initiator` set to `agent` for a tool-result turn, and
  `Copilot-Vision-Request` on images.

Plugins you wrote yourself run inside opencode and mmate does not run them: put what they add in
the provider's `headers` instead.

## Left out

Google and Azure models, v1 providers that sign in with OAuth, and the `chat.params` and
`chat.headers` hooks of opencode plugins (JavaScript). The
[`opencode-sync`](https://github.com/felipecrs/mmate/blob/master/.claude/skills/opencode-sync/SKILL.md)
skill says what mmate mirrors and how to port a newer opencode.
