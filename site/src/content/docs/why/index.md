---
title: Why mmate
description: Why a router in front of your coding tools beats configuring each one, and when a tool's own setting is enough.
sidebar:
  order: 1
---

A coding tool is built around the provider that makes it. Claude Code talks to Anthropic, Codex to
OpenAI, Copilot to GitHub. The model you would rather use is often somewhere else, and each tool
has its own way, or none, of reaching it.

## What gets in the way

- **Wire formats differ.** Claude Code speaks Anthropic Messages, Codex speaks OpenAI Responses,
  and most gateways speak OpenAI chat completions. Pointing one at the other fails on the first
  request, or works until the first tool call.
- **A tool takes one endpoint.** You can set `ANTHROPIC_BASE_URL`, but then every request goes
  there, including the ones you wanted on your Claude plan.
- **Logins are not keys.** A ChatGPT plan or a Claude plan is a sign-in, not an API key, and a tool
  that wants a key cannot use it.
- **Each tool needs its own setup.** The models you add to Claude Code are not in Codex, Copilot or
  VS Code, so the same keys and base URLs get pasted four times.
- **A rate limit stops the session.** One 429 from one provider ends the turn.

## What mmate does

mmate is one router that every tool is pointed at.

```mermaid
flowchart LR
    CC["Claude Code"] --> R
    CX["Codex"] --> R
    CP["Copilot CLI"] --> R
    VS["VS Code"] --> R
    R["mmate router<br/>127.0.0.1"] -->|"your model"| P["Its provider,<br/>in its own format"]
    R -->|"anything else"| A["Anthropic or OpenAI,<br/>unchanged"]
```

Requests for a model you configured go to that model's endpoint, translated to the format it
speaks, with the key it needs. Every other request goes where it always went, with your login
untouched. The models are defined once, and each tool sees them.

## When a tool's own setting is enough

If you use one tool and one endpoint that speaks its format, set that tool's base URL and skip
mmate. mmate pays off when you:

- want more than one model in a session, picked per task or per subagent;
- use a model through a sign-in, such as ChatGPT or Claude, that a tool cannot use directly;
- reach a provider that speaks another format than the tool does;
- use several tools and want the models, keys and fallbacks in one place;
- want VS Code's inline completions and next edit suggestions on a model of your choice.

[Alternatives](/why/alternatives/) compares mmate with the other ways to do this.
