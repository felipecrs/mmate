# ADR 0018: Translation carries a feature, emulates it, or says what it left out

Status: accepted (2026-12-10).

## Context

Claude Code speaks the Anthropic Messages API, and most providers speak chat completions or
Responses. The translators carried images, tool calls and thinking, and dropped the rest without a
word: `cache_control` markers, server tools, `top_k`, documents and search results, and the
images inside tool results (a `tool` message takes text only). A conversation could lose a PDF the
user attached and the model answered as if it had never been there.

## Decision

Every feature of a request has one of four fates on a translated API, and `mmate check` prints them
for the APIs of the models it checks (`translate::features`):

- **native**: text, images, tool calls and results; Responses also carries thinking in the thinking
  block's signature (`rs:...`), with no router-side memory.
- **emulated**: an image inside a tool result follows it as a user message; thinking history on chat
  is sent as reasoning text; `cache_control` goes through as content parts on a provider with
  `cacheControl: true` (OpenRouter's chat API takes them for Anthropic and Gemini models).
- **left out, and logged**: what only changes speed or cost: `cache_control` without that option,
  server tools, `top_k`, and on Responses `temperature`, `top_p` and `stop_sequences`. The
  audit line lists them in `dropped`. The records of Anthropic's own server-side work
  (`redacted_thinking`, `server_tool_use`, `web_search_tool_result`, ...) are skipped without a log
  line, since the model never needs them.
- **refused**: any other block type (`document`, `search_result`, ...) is a 400 that names it, and
  nothing reaches the provider.

Emulations are stateless: the state they need travels in a block the client sends back, never in a
session store of the router. A feature that needs memory gets an ADR first.

## Consequences

- A conversation holding a PDF stops on a chat provider instead of losing the PDF. Documents and
  web search are the next emulations (extract the text in the router, run the search through a
  configured endpoint); they are open issues, not decisions.
- `metadata` and `safeguards` are not in the list: a provider's `drop` removes them on purpose, since
  they carry the working directory and account ids.

## Addendum, 2026-12-10

- Mid-conversation tool changes (`tool_reference` in a tool result, `tool_addition`, `tool_removal`) are dropped
  or emulated, not refused: `tools` is rebuilt on every request, so the markers tell the target nothing, and a
  `tool_removal` takes its tool out of the translated list.
- A response is also something we carry. A chat model that writes its tool call into its text (a `<tool_call>` tag
  and no `tool_calls`) used to end the harness's turn with a normal stop and no error. It now ends in an
  `overloaded_error`, which harnesses retry (a `529` when not streamed, an `error` event when streamed). The router
  does not retry by itself: the text has already reached the harness by then, and buffering every stream to be
  able to would delay all of them.
- 2026-12-17 ([#22](https://github.com/felipecrs/mmate/issues/22)): a GLM call whose head the provider ate leaves no
  `<tool_call` in the text, only the arguments (`<arg_key>`, `<arg_value>`, their closers) or the closing tag, and slipped
  past the check above. Those markers with no opening tag before them are a leak too. The call itself cannot be rebuilt:
  the tool's name went with the head, so an error to retry is all there is. A model writing about the format has
  written the opening tag first, and is not flagged.
- 2026-12-26: a JSON schema (`output_config.format`) and `disable_parallel_tool_use` had no fate at all: the chat
  translator never read them. They go as `response_format` and `parallel_tool_calls`. Some providers cannot take them
  ([DeepSeek](https://api-docs.deepseek.com/api/create-chat-completion) has no `json_schema`, nor do some Groq or
  [NanoGPT](https://docs.nano-gpt.com/migrate-from-openrouter) models) and answer 400, which would fail requests that
  worked while the fields were lost. So on a 400 or 422 the router leaves one of them out, sends the request again, and
  logs it once that works. It does not read the refusal for the field's name:
  [Gemini's](https://discuss.ai.google.dev/t/function-calling-with-a-response-mime-type-application-json-is-unsupported/105093)
  ("Function calling with a response mime type: 'application/json' is unsupported") names none, and any list of
  wordings, providers or settings would be out of date. A 400 about something else costs a second try and is still the
  answer. The schema goes with `strict: false`, since OpenAI's strict mode refuses schemas with optional properties; a
  client that asked for `strict` has it in `dropped`.
