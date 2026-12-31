---
title: Translation
description: "What happens to what Claude Code sends when your model speaks another API: carried, emulated, left out and logged, or refused."
sidebar:
  order: 5
---

Claude Code speaks the Anthropic Messages API. A provider on the `chat`, `responses` or `gemini` API gets a
translated request, and no feature is dropped silently. Each has one of four fates, which
`mmate check` prints for the APIs of the models it checks.

| What Claude Code sends | `chat` | `responses` | `gemini` |
|------------------------|--------|-------------|----------|
| Text, images, tool calls and results | Carried | Carried | Carried |
| A JSON schema for the reply | Carried; left out and logged if the provider refuses it | Carried | Carried |
| One tool call at a time | Same | Carried | Left out and logged |
| Images inside a tool result | Emulated: sent in a user message after the result | Same | Carried, which Gemini 3 and later take |
| Images given by `file_id` | Left out and logged | Same | Same |
| Images given by URL | Carried | Carried | Carried when the URL ends in `.png`, `.jpg`, `.jpeg` or `.webp`, else left out and logged |
| Thinking history | Emulated: sent as reasoning text, with no signature | Carried: encrypted reasoning travels in the thinking block's signature; another model's thinking is left out and logged | Carried as [thought signatures](#gemini); another model's thinking is left out and logged |
| `cache_control` markers | Carried with `cacheControl: true`, else left out and logged | Left out and logged | Same |
| `top_k` | Left out and logged | Left out and logged | Carried |
| Server tools (web search and the like) | Left out and logged; refused when that leaves no tool | Same | Same |
| `temperature`, `top_p`, `stop_sequences` | Carried | Left out and logged | Carried |
| `redacted_thinking` and Anthropic's own server-side results | Skipped: they only record work Anthropic did | Same | Same |
| PDFs (`document` blocks) | Carried as a `file` part | Carried as `input_file` | Carried as `inlineData` |
| Text documents and search results | Emulated: sent as text, with title and source | Same | Same |
| Any other block type | Refused | Refused | Refused |

- **`cache_control` markers** on a `chat` provider with `cacheControl: true` go on text, images, tool
  results, tool definitions and the request's own field. A marker on a tool call, on an empty result, or
  on a tool that is left out (a server tool, or one withdrawn) has no place there, and is logged.
- **A tool name over 64 characters** is more than Chat Completions takes. A `chat` provider gets it shortened
  with a hash, and its calls come back under the full name.
- **Left out and logged** features are never all that a request asks for. The audit line has them
  under `dropped`. The exception is a JSON schema or the one-tool-call limit a `chat` provider refuses
  with a 400 (DeepSeek takes no schema): the request is sent again without it, as the reply is more
  use than the error.
- **Refused** is a 400 that names what it refuses, and nothing is sent to the provider.
- **Reasoning another provider or account signed** (you switched in the middle of a conversation) gets a 400 from a
  `responses` provider (`encrypted content`) or a `gemini` one (`thought signature`). mmate sends the request again
  without it and logs `another model's thinking` under `dropped`.
- **A provider that takes no files** ([Ollama](https://docs.ollama.com/api/openai-compatibility), for one)
  answers a PDF with an error, and the PDF is sent again with every turn. So when a request with one is
  refused (400, 413, 415 or 422, or OpenRouter's 404 `No endpoints found that support file input`), mmate
  sends it again with a note where the PDF was, logs `documents`
  under `dropped` and the refusal's status, type, code and parameter under `refusal`, not its message.
  The refusal may not say why, so any refusal counts: a PDF too large for a provider is left out the same
  way. Nor does it say which PDF, so one a provider cannot take hides every PDF in the conversation, on
  every turn. The model knows a file was there and can say it cannot read it. The PDF is tried first every
  time, so each turn of such a conversation is sent twice, or up to six times when it also asks for a JSON
  schema and one tool call at a time. A provider that takes the file and ignores it cannot be told apart
  from one that reads it.
- **The VS Code extension** sends a refused PDF again as a note too, for a `messages` provider and without a router,
  and leaves out earlier thinking a provider refuses. Both are logged in its output channel.
- **A conversation too long for the model** keeps its PDFs when the refusal is worded as
  OpenAI, Gemini, llama.cpp, xAI, Moonshot, MiniMax, Novita,
  Alibaba, Groq or Amazon Bedrock word it, or as z.ai's "Prompt exceeds max length": it reaches the harness as it is,
  and Claude Code compacts the conversation. So does Anthropic's "exceed context limit", on which Claude Code asks for
  less output. Anthropic's "prompt is too long: N tokens > M" is the exception: Claude Code keeps the PDFs in the
  summary request then, so mmate leaves them out as above. A program on
  [`/v1/chat/completions`](/harnesses/chat-completions/) also gets GitHub Copilot's, LM Studio's, LiteLLM's and z.ai's
  other wordings as they are, which Claude Code only shows.
- **A PDF given by URL** goes to a `responses` or `gemini` provider as its URL. Chat Completions takes
  [no file URL](https://developers.openai.com/api/docs/guides/file-inputs), so a `chat` model gets the URL
  as text (`URL documents`). One given by `file_id` is in Anthropic's file store, out of reach:
  `file documents`.
- **Citations** asked of a document or a search result are not something a translated reply carries, and
  are logged as `citations`.
- **Server tools** are those with a `type` of Anthropic's or OpenAI's (`web_search`, `web_fetch`,
  `bash`, `memory` and so on), as none has a translation. A request with nothing but the advisor is
  answered without it.
- Emulation is stateless: what it needs travels in a block the client sends back, never in memory
  of the router.

## Back to Claude

A conversation can move to Claude after another model answered part of it, by hand or with `fallbackToNative`.
Claude refuses thinking it did not sign, so for `api.anthropic.com`, and for a `messages` model whose id names
Claude, mmate leaves out thinking with no signature or with one its chat, Responses and Gemini translators wrote,
and logs `another model's thinking` under `dropped`. A call id such as `functions.Read:0`
goes with `_` in place of the characters Anthropic refuses. Claude's own blocks go as they are.

## Gemini

Gemini 3 and later return a
[thought signature](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures) with a tool
call, and refuse the next request of the same turn without it. mmate keeps it in the signature of a thinking block.
Codex sends it back unchanged; Claude Code does for the turn in progress, the only one Google checks.

A tool call of the turn in progress with no signature (you switched models with `/model` in the middle of a task, or a
chat program, whose API has no field for one) is sent with `skip_thought_signature_validator`, the value Google
documents for that. The audit line says `thought signatures`. Google warns that the model may reason worse from such a
turn.

`temperature`, `top_p` and `top_k` are sent, but
[Gemini 3.6 and later ignore them](https://ai.google.dev/api/generate-content).

## Codex and other Responses clients

Their requests are translated for a `chat`, `messages` or `gemini` model. A `responses` model gets them passed
through, [with your config applied](/harnesses/codex/).

- **A developer or system message after the model has answered** goes where it was said, as a user message.
  Added to the system prompt, it would make Claude refuse its own earlier thinking.
- **A JSON reply with no schema** (`text.format` of type `json_object`) is emulated: the system prompt asks
  for one JSON object. A `json_schema` is carried.
- **Codex's tools** are carried wherever it puts them: in `tools`, or, under its newest GPT model names
  (`gpt-5.6-*`, `gpt-6*` and a few others), in an `additional_tools` input item. A tool in a group (`namespace`)
  is offered as `group__tool`, such as `mcp__vault__secret_word`, and the call goes back to Codex under its group.
  A name over 64 characters, the limit of Chat Completions, is shortened.
  What a group says of itself is added to the system prompt. The agents Codex spawns get
  their task, and send their answers, as text.
- **A `custom` tool** takes free text: `exec`, the shell under those GPT names, and `apply_patch`. The model
  gets a function with one string argument, `input`, and the tool's grammar in its description. No translated API
  can hold a model to a grammar, so the log says `tool grammar`.
- **A tool that cannot be carried** is logged, and the request is refused when that would leave the model
  no tool.
- **An output that does not follow its call** goes as user text marked as a tool's (`<tool_output>`): context Codex
  files as a tool's output, what a script reports later (`notify`), or the output of a `local_shell_call`.
  No translated API takes a result without its call.
- **`tool_search` is not carried**, and is logged as `other tools`. Codex puts MCP tools behind it. Its models
  from `gpt-5.6` on run in code mode and reach them through `exec` as well, but under `gpt-5.5` a model reaches
  them no other way. So [`mmate codex`](/harnesses/codex/#the-model-picker) turns `tool_search` off for each name
  in its catalog that runs outside code mode and that a `messages`, `chat` or `gemini` provider answers. Codex
  then declares your MCP tools and its other deferred tools to the model, all of them with every request. With a
  ChatGPT sign-in those include the tools of your app connectors, so that provider is sent them too.
- **A translated model can still have no MCP tools under `gpt-5.5`** in three cases: Codex reaches the router
  without `mmate codex`; the session started in `native` mode, which gets no catalog, and was switched to `on`;
  or you picked the model by an upstream id that Codex reads as `gpt-5.5`, such as `-m openai/gpt-5.5`, which is
  not in the catalog (pick it by its name in your config instead).
- **Whatever else is not translated** is logged by name: fields such as `client_metadata` (Codex sends it
  with every request), `verbosity` or `previous_response_id`; past items such as `tool_search_call`;
  content such as `input_file`, an image given by `file_id` or an image's `detail`; and `reasoning` that
  another provider encrypted.
- **A reasoning summary** is whatever thinking the provider returns. Claude 4.6 and later are asked for it on a
  `messages` provider ([Codex](/harnesses/codex/)). The log says `reasoning summary` where one cannot be: an
  earlier Claude or an id with no version, 4.6 sent a `temperature` under 1, a `top_p` under 0.95 or a `top_k`, and a
  config that turns thinking off or hides it.
- **An image a tool returns** (Codex's `view_image`) reaches the model as an image, as in the table above.

## Antigravity CLI and other Gemini requests

Requests to the router's [Gemini routes](/reference/endpoints/) are translated for every model, a `gemini` one
included.

- **Thinking** goes back in the `thoughtSignature` of the part after it, and `agy` returns it unchanged: Claude gets
  its own signed thinking again, before the same text or call, and Gemini its own thought signature. `agy` joins the
  text of a turn, so thinking between two pieces of text, which Claude writes only with server tools, moves ahead of
  them. Thinking of another model is left out and logged.
- **Reasoning:** `thinkingLevel` (`agy --effort`) is mapped to the model's levels, and a `thinkingBudget` of 0 turns
  reasoning off. Either is logged as dropped when the model has no way to take it, and so is a positive
  `thinkingBudget`.
- **Output limit:** `agy` asks for 65,536 tokens. A model with no `maxOutput` is asked for 32,000, and one with a
  smaller `maxOutput` for that.
- **Tools Google runs** (`googleSearch` and the like) are left out and logged, and the request is refused when that
  would leave the model no tool. `agy`'s own web search is such a request.
- **Refused:** `cachedContent`, audio and video, a file only Google can read, more than one candidate, log
  probabilities, and `allowedFunctionNames` that names no declared tool.
- **Left out and logged:** `safetySettings`, `labels`, `serviceTier`, `store`, `seed`, the penalties,
  `mediaResolution`, a `responseSchema` without a JSON `responseMimeType` and unknown fields.
- **Errors** are sent in Google's form. A reply that breaks off, or calls a tool with arguments that are not JSON,
  ends with an error, since `agy` takes a stream that only stops for a whole answer.

## Web search

Anthropic and OpenAI run web search on their own servers, and a translated request cannot carry it.

- **Claude Code's `WebSearch` fails** when its search reaches a `chat`, `responses` or `gemini` model, with the reason
  in the tool result. Claude Code asks for a search in a request of its own, whose only tool is Anthropic's.
  Without that tool the model answers from memory and Claude Code takes the answer for search results.
  To search, [name the model that searches](/harnesses/claude-code/#web-search), or use a search tool of your own
  (an MCP server). A `fallback` list does not help: the refusal does not move to the next model, and a
  fallback on another API refuses the search in place of the first model's error.
- **Codex's `web_search`** goes with its own tools, so it is left out and logged. A request with no
  other tool is refused, on a `chat`, `messages` or `gemini` model.
- **A chat program's `web_search_options`** is left out and logged when the request has tools of its
  own, and refused when it has none, for a model that is not on a `chat` provider. A `chat` provider
  gets the request as it is.

Web search is not emulated yet.
