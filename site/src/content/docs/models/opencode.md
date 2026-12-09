---
title: opencode's models
description: Use the models and credentials of your installed opencode in every tool mmate serves, with no setup of their own.
sidebar:
  order: 2
---

If you use [opencode](https://opencode.ai), you already told it where your models are and which
keys to use. mmate reads that.

```sh
mmate opencode on
```

Or press Settings, then "opencode's models" in the Claude Code band. `mmate opencode off` undoes
it, and only edits the `"opencode"` key of your config. `mmate opencode status` says whether it is
on.

## What you get

Every model of your opencode (v1.x and v2) as `oc/<provider>/<model>`, with the credentials
opencode already has, your own models from opencode's config, and a ChatGPT plan you signed in
with, through the Codex backend.

Every ten minutes, and when you press Refresh in the band, run `mmate refresh` or `POST
/__refresh`, the router starts `opencode serve` for a few seconds, reads its models and
credentials, and stops it. Requests then go straight from mmate to each model's own endpoint:

- Anthropic Messages as it is, with no conversion;
- OpenAI chat completions and OpenAI Responses, translated;
- the user agent (`opencode/<version>`), session headers and cache key that opencode itself sends.
  Providers you define yourself keep mmate's user agent.

opencode's keys are copied into mmate's credential store as `opencode:<provider>`. With opencode
v2, an OAuth token about to end is renewed by asking opencode for a one-token answer.

When `opencode` is not on the `PATH`, name it:

```jsonc
{ "opencode": { "command": "/path/to/opencode" } }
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
