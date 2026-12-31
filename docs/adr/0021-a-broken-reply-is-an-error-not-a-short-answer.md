# ADR 0021: A reply that breaks is an error the client can see, never a short answer that looks finished

Status: accepted (2026-12-11).

## Context

[ADR 0018](0018-translation-never-drops-silently.md) says a request never loses something silently.
The same holds for the reply. A provider can fail after it has started to answer: the connection
drops, a gateway reports `{"error": ...}` inside a `200`, OpenRouter ends a stream with
`finish_reason: "error"`. The translators closed all of these as a normal `end_turn`, so the client
got half an answer that looked complete. A half-sent tool call was the worst case: the stream
ended mid-arguments, `pending()` turned the broken JSON into `{}`, and Claude Code ran the tool with
no input. On the Codex front a stream that stopped before `message_stop` was announced as
`response.completed`, with the blocks still open lost.

`tests/hostile.rs` runs the router against a provider that misbehaves in a dozen ways (cut off,
reset, error chunk, garbage, empty, HTML, a `200` that holds an error). Before this change `chat-cut`,
`chat-error_200` and the Responses `cut` all ended as finished answers.

## Decision

- A chat or Responses stream that ends with no `[DONE]` and no finish reason was cut off: the client
  gets an Anthropic `error` event and no `message_stop`. Missing only `[DONE]` after a finish reason
  is still a finished answer, since some servers never send it.
- An `error` object in a chunk, or `finish_reason: "error"`, ends the stream with the same `error`
  event, carrying the provider's message.
- A `200` whose body is an error is a `502` with that message (`chat::failure`).
- The Codex front tells Codex `response.failed` when the Anthropic stream stops before
  `message_stop`; Codex retries on that.
- A tool call's `finish_reason: "stop"` (Gemini and Ollama send it) still ends in `tool_use`, and
  parallel calls that all claim `index: 0` are told apart by their id.

## Consequences

- A provider that never sends a finish reason, only `[DONE]`, still works. One that sends neither
  is reported as failing, which is what it is doing.
- The client's own retry is what recovers from a cut stream. mmate does not retry a request that
  has started to answer: the client already holds part of the reply.
- The error text of a failed request names the cause (`connection refused`, `timed out`) but never
  the URL, since a `baseUrl` can carry a key; debug dumps show the URL with its secrets hidden.

## Addendum, 2026-12-31

A reply that was not streamed still turned arguments that are not JSON into `{}`, on the chat and Responses
translations. They are now the call's `input` as the string they are. The Messages API types `input` as an object, but
there is no object to give that the model wrote. Claude Code 2.1.358 against a stand-in, with a tool whose arguments are
all optional:

| Reply holding `{"path": "build` | The tool | What Claude Code sends back |
|---|---|---|
| streamed, as `input_json_delta` | not run | `InputValidationError: ... could not be parsed as JSON` |
| not streamed, `"input": {}` (before) | run with `{}` | its result |
| not streamed, `"input": "<the text>"` | not run | the same error as streamed |
| not streamed, `"input": {"invalid_arguments": "<the text>"}` | run with that object | its result |

The wrapper is wrong in a reply and right in a request, where every provider wants an object: an `input` that comes back
as the string, or a Codex or chat client's `arguments` that are not an object, go as
`{"invalid_arguments": "<the text>"}` (`translate::object_input`). A chat or Codex client gets the text back as its
`arguments`, and the judge reads it as `Null`, as for a stream.
