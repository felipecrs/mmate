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
| Images given by `file_id` | Left out and logged | Same |
| Thinking history | Emulated: sent as reasoning text, with no signature | Carried: encrypted reasoning travels in the thinking block's signature |
| `cache_control` markers | Carried with `cacheControl: true`, else left out and logged | Left out and logged |
| `top_k` | Left out and logged | Left out and logged |
| Server tools (web search and the like) | Left out and logged; refused when that leaves no tool | Same |
| `temperature`, `top_p`, `stop_sequences` | Carried | Left out and logged |
| `redacted_thinking` and Anthropic's own server-side results | Skipped: they only record work Anthropic did | Same |
| Documents, search results, any other block type | Refused | Refused |

- **`cache_control` markers** on a `chat` provider with `cacheControl: true` go on text, images, tool
  results, tool definitions and the request's own field. A marker on a tool call, on an empty result, or
  on a tool that is left out (a server tool, or one withdrawn) has no place there, and is logged.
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

## Codex and other Responses clients

Their requests are translated for a `chat` or `messages` model; a `responses` model gets them as they are.

- **A JSON reply with no schema** (`text.format` of type `json_object`) is emulated: the system prompt asks
  for one JSON object. A `json_schema` is carried.
- **Codex's tools** are carried wherever it puts them: in `tools`, or, under its newest GPT model names
  (`gpt-5.6-*`, `gpt-6*` and a few others), in an `additional_tools` input item. A tool in a group (`namespace`)
  is offered as `group__tool`, such as `mcp__vault__secret_word`, and the call goes back to Codex under its group.
  A name over 64 characters, the limit of Chat Completions, is shortened.
  What a group says of itself is added to the system prompt. The agents Codex spawns get
  their task, and send their answers, as text.
- **A `custom` tool** takes free text: `exec`, the shell under those GPT names, and `apply_patch`. The model
  gets a function with one string argument, `input`, and the tool's grammar in its description. Neither API
  can hold a model to a grammar, so the log says `tool grammar`.
- **A tool that cannot be carried** is logged, and the request is refused when that would leave the model
  no tool.
- **An output that does not follow its call** goes as user text marked as a tool's (`<tool_output>`): context Codex
  files as a tool's output, what a script reports later (`notify`), or the output of a `local_shell_call`.
  Neither API takes a result without its call.
- **`tool_search` is not carried**, and is logged as `other tools`. Under `gpt-5.5` Codex reaches MCP tools
  only through it, so a translated model has none of them there. Set Codex's own `model` to a name of yours,
  such as `big`, and it sends them. Mapping `gpt-5.5` with `harnesses.codex.models` does not change what
  Codex sends.
- **Whatever else is not translated** is logged by name: fields such as `client_metadata` (Codex sends it
  with every request), `verbosity` or `previous_response_id`; past items such as `tool_search_call`;
  content such as `input_file`, an image given by `file_id` or an image's `detail`; and `reasoning` that
  another provider encrypted.
- **A reasoning summary** is whatever thinking the provider returns. Claude 4.7 and later return none on a
  `messages` provider unless asked for it, which mmate does not do.
- **An image a tool returns** (Codex's `view_image`) reaches the model as an image, as in the table above.

## Web search

Anthropic and OpenAI run web search on their own servers, and a translated request cannot carry it.

- **Claude Code's `WebSearch` fails** on a `chat` or `responses` model, with the reason in the tool
  result. Claude Code asks for a search in a request of its own, whose only tool is Anthropic's.
  Without that tool the model answers from memory and Claude Code takes the answer for search results.
  To search, use a model on the `messages` API whose provider runs it, or a search tool of your own
  (an MCP server). A `fallback` list does not help: the refusal does not move to the next model, and a
  fallback on another API refuses the search in place of the first model's error.
- **Codex's `web_search`** goes with its own tools, so it is left out and logged. A request with no
  other tool is refused, on a `chat` or `messages` model.
- **A chat program's `web_search_options`** is left out and logged when the request has tools of its
  own, and refused when it has none, for a model that is not on a `chat` provider. A `chat` provider
  gets the request as it is.

Documents and web search are not emulated yet.
