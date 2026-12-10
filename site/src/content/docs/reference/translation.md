---
title: Translation
description: "What happens to what Claude Code sends when your model speaks another API: carried, emulated, left out and logged, or refused."
sidebar:
  order: 5
---

Claude Code speaks the Anthropic Messages API. A provider on the `chat` or `responses` API gets a
translated request, and no feature is dropped silently. Each has one of four fates, which
`mmate check` prints for the APIs of the models it checks.

| What Claude Code sends | `chat` | `responses` |
|------------------------|--------|-------------|
| Text, images, tool calls and results | Carried | Carried |
| Images inside a tool result | Emulated: sent in a user message after the result | Same |
| Thinking history | Emulated: sent as reasoning text, with no signature | Carried: encrypted reasoning travels in the thinking block's signature |
| `cache_control` markers | Carried with `cacheControl: true`, else left out and logged | Left out and logged |
| `top_k` | Left out and logged | Left out and logged |
| Server tools (web search and the like) | Left out and logged | Left out and logged |
| `temperature`, `top_p`, `stop_sequences` | Carried | Left out and logged |
| `redacted_thinking` and Anthropic's own server-side results | Skipped: they only record work Anthropic did | Same |
| Documents, search results, any other block type | Refused | Refused |

- **Left out and logged** features only change speed or cost, never the meaning of the request. The
  audit line has them under `dropped`.
- **Refused** is a 400 that names the block, and nothing is sent to the provider. A conversation with
  a PDF stops on a `chat` provider instead of losing the PDF. Use a model on the `messages` API for it.
- Emulation is stateless: what it needs travels in a block the client sends back, never in memory
  of the router.

Documents and web search are not emulated yet.
