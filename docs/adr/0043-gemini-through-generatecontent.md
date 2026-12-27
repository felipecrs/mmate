# ADR 0043: Gemini is spoken through generateContent

Date: 2026-12-27

## Status

Accepted

## Context

A provider that serves models through Google's Gemini API could not be probed or routed to
([issue 15](https://github.com/felipecrs/mmate/issues/15)). Google has two APIs for it:

- The [Interactions API](https://ai.google.dev/gemini-api/docs/interactions-overview), which Google recommends for new
  projects.
- `generateContent`, which
  [remains fully supported](https://ai.google.dev/gemini-api/docs/migrate-to-interactions).

What Interactions adds over it (history kept on the server, among others) is of no use to a router that is handed the
whole conversation with every request.

## Decision

- `"api": "gemini"` is `generateContent` and `streamGenerateContent?alt=sse` at `<baseUrl>/models/<model>`, with the
  key in `x-goog-api-key`. It is what issue 15 asks for, and gateways serve it
  ([OpenCode Zen](https://opencode.ai/docs/console/models/) serves its Gemini models through it and through Interactions). The
  Interactions API would be another translator: it waits for a provider that serves only that.
- The translator is shaped as the Responses one: it builds the request, turns the reply stream into chat completion
  chunks, and the chat translator does the rest (blocks, tool calls, calls written as text, the held tail for the
  judge).
- Field names are those of the
  [API's schema](https://generativelanguage.googleapis.com/$discovery/rest?version=v1beta) (revision 20261223): tool
  parameters as `parametersJsonSchema`, since a harness sends JSON Schema, and a reply's schema as
  `responseFormat.text`, which the
  [structured output](https://ai.google.dev/gemini-api/docs/structured-output) REST example uses.
- A [thought signature](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures)
  travels in the `signature` of a thinking block, as `gm:<signature>`, so the router keeps nothing. Codex sends it back unchanged. Claude Code 2.1.358
  sends it back within the turn and left it out of the next one in a live run against a stand-in server, which is
  enough: Google checks signatures of the turn in progress only ("we don't validate on previous turns",
  [thought signatures](https://ai.google.dev/gemini-api/docs/generate-content/thought-signatures)).
- A function call of the turn in progress that opens a step and has no signature (another model wrote it, or a chat
  client, whose API has no field for one) is sent with `skip_thought_signature_validator`, the value Google documents
  for that, and the audit line names `thought signatures`. Without it Gemini 3 and later answer 400, so a `/model`
  switch in the middle of a tool loop would fail. Google warns that the model may reason worse from such a turn.
- The model's reasoning level goes in `generationConfig.thinkingConfig.thinkingLevel`, and only for a model with
  `reasoning` set: the [models list](https://ai.google.dev/api/models) says that a model thinks, not which levels it
  takes, and they [differ by model](https://ai.google.dev/gemini-api/docs/thinking).
- Images in a tool result go in the `functionResponse`'s own `parts`, which Gemini 3 takes.

## Consequences

- Another model's thinking is left out of the request (and logged): Gemini takes reasoning back only as its own
  signature.
- Gemini has no way to ask for one tool call at a time: `disable_parallel_tool_use` is dropped, and logged.
- Vertex AI's OAuth tokens expire within the hour and mmate does not renew them.
