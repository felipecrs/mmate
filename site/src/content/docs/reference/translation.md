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
| A JSON schema for the reply, one tool call at a time | Carried; left out and logged if the provider refuses it | Carried |
| Images inside a tool result | Emulated: sent in a user message after the result | Same |
| Thinking history | Emulated: sent as reasoning text, with no signature | Carried: encrypted reasoning travels in the thinking block's signature |
| `cache_control` markers | Carried with `cacheControl: true`, else left out and logged | Left out and logged |
| `top_k` | Left out and logged | Left out and logged |
| Server tools (web search and the like) | Left out and logged; refused when that leaves no tool | Same |
| `temperature`, `top_p`, `stop_sequences` | Carried | Left out and logged |
| `redacted_thinking` and Anthropic's own server-side results | Skipped: they only record work Anthropic did | Same |
| Documents, search results, any other block type | Refused | Refused |

- **Left out and logged** features are never all that a request asks for. The audit line has them
  under `dropped`. The exception is a JSON schema or the one-tool-call limit a `chat` provider refuses
  with a 400 (DeepSeek takes no schema): the request is sent again without it, as the reply is more
  use than the error.
- **Refused** is a 400 that names what it refuses, and nothing is sent to the provider. A conversation
  with a PDF stops on a `chat` provider instead of losing the PDF. Use a model on the `messages` API
  for it.
- **Server tools** are those with a `type` of Anthropic's or OpenAI's (`web_search`, `web_fetch`,
  `bash`, `memory` and so on), as none has a translation. A request with nothing but the advisor is
  answered without it.
- Emulation is stateless: what it needs travels in a block the client sends back, never in memory
  of the router.

## Web search

Anthropic and OpenAI run web search on their own servers, and a translated request cannot carry it.

- **Claude Code's `WebSearch` fails** on a `chat` or `responses` model, with the reason in the tool
  result. Claude Code asks for a search in a request of its own, whose only tool is Anthropic's.
  Without that tool the model answers from memory and Claude Code takes the answer for search results.
  To search, use a model on the `messages` API whose provider runs it, or a search tool of your own
  (an MCP server). A `fallback` list does not help: the refusal does not move to the next model, and a
  fallback on another API refuses the search in place of the first model's error.
- **Codex's `web_search`** goes with its function tools, so it is left out and logged. A request with
  no function tool is refused, on a `chat` or `messages` model.
- **A chat program's `web_search_options`** is left out and logged when the request has tools of its
  own, and refused when it has none, for a model that is not on a `chat` provider. A `chat` provider
  gets the request as it is.

Documents and web search are not emulated yet.
