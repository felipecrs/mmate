---
title: Why mmate
description: Why a router in front of your coding harnesses beats configuring each one, and when a harness's own setting is enough.
sidebar:
  order: 1
---

A coding harness is built around the company that makes it. Claude Code talks to Anthropic, Codex to
OpenAI, Copilot to GitHub. The model you would rather use is often somewhere else, and each harness
has its own way, or none, of reaching it.

## What gets in the way

- **APIs differ.** Claude Code speaks the Anthropic Messages API, Codex speaks OpenAI Responses,
  and most gateways speak OpenAI chat completions. Pointing one at another fails on the first
  request, or works until the first tool call.
- **A harness takes one endpoint.** You can set `ANTHROPIC_BASE_URL`, but then every request goes
  there, including the ones you wanted on your Claude plan.
- **A login is not a key.** A ChatGPT plan is a sign-in, and a harness that wants a key cannot use
  it.
- **Each harness needs its own setup.** The models you add to Claude Code are not in Codex, Copilot or
  VS Code, so the same keys and base URLs get pasted four times.
- **A rate limit stops the session.** One 429 from one provider ends the turn.

## What mmate does

Every harness is pointed at one router on your machine. A request for one of your models goes to that
model's provider, translated to the API it speaks, with the key it needs. The models are defined
once, and each harness lists them. [How it works](/concepts/how-it-works/) shows the path of a request.

## What each harness gets

| | Your models | Subagents and background tasks | Inline completions | Next edit suggestions | Fallback models |
|-|-|-|-|-|-|
| [Claude Code](/harnesses/claude-code/) (CLI and Desktop) | Yes | Yes (`harnesses.claude.models`) | n/a | n/a | Yes |
| [Codex](/harnesses/codex/) | Yes | n/a | n/a | n/a | Yes |
| [GitHub Copilot CLI](/harnesses/copilot-cli/) | Yes | n/a | n/a | n/a | Yes |
| [VS Code](/harnesses/vscode/) | Yes, in chat | Copilot Chat's agent roles | Yes | Yes | Yes |

## When a harness's own setting is enough

If you use one harness and one endpoint that speaks its API, set that harness's base URL and skip mmate.
mmate pays off when you:

- want more than one model in a session, chosen per task or per subagent;
- use a model through a sign-in, such as ChatGPT, that a harness cannot use directly;
- reach a provider that speaks another API than the harness does;
- use several harnesses and want the models, keys and fallbacks in one place;
- want VS Code's inline completions and next edit suggestions on a model you choose.

Anthropic [does not support](https://code.claude.com/docs/en/llm-gateway) routing Claude Code to
non-Claude models through a gateway. mmate does it anyway, so a Claude Code update can break it.

[Alternatives](/why/alternatives/) compares mmate with the other ways to do this.
