# ADR 0051: `agy` comes in through the Gemini API, and nothing of its Google account does

Status: accepted (2026-12-31).

## Context

Antigravity CLI (`agy`) runs without a Google sign-in in its API-key mode: with `modelProvider: "gemini"` it speaks the
Gemini API to `GOOGLE_GEMINI_BASE_URL` with `GEMINI_API_KEY`, and takes custom models from its settings. The router had
no front for that API. Its `gemini` translator goes the other way, from Claude to a Gemini provider
([ADR 0043](0043-gemini-through-generatecontent.md)).

What `agy` 1.6.6 and 1.6.7 did against a stand-in, with every other request refused:

- A turn is `POST /v1beta/models/<model>:streamGenerateContent?alt=sse`, with no token count and no model list. The
  one request that was not streamed is the `search_web` tool's: a `generateContent` on `gemini-3.1-flash-lite` with
  `googleSearch` as its only tool.
- Every turn asks for a `maxOutputTokens` of 65,536.
- A tool's result comes back in a turn with `role: "model"`.
- It merges the thoughts of a turn into one part, its text into another, and joins the thought signatures of the parts
  it merges, byte after byte. Each `functionCall` keeps its own.
- A call that came with no signature goes back with Gemini's dummy one, `skip_thought_signature_validator`.
- Its Gemini library refuses a space, `?`, `#`, `&`, `\` and braces in a model name
  ([go-genai](https://github.com/googleapis/go-genai/blob/v1.85.0/common.go#L298)).
- A stream that only stops is a whole answer to it. An error event, or a 429 or 503, is retried.
- On its own it asks for Gemini models: `gemini-4-neon` with no `--model`, `gemini-3.1-flash-lite` for a subagent.

## Decision

- The front translates Gemini to Anthropic Messages and back, as the Codex and Chat fronts do, so every model gets the
  router's fallbacks, limits and audit line. A `gemini` provider too: its request is translated twice rather than
  passed on, which keeps one path.
- A thinking block travels in the `thoughtSignature` of the part after it, a text or a call, as one JSON record per
  block, base64, so several signatures joined are still several records. It goes back right before that part: a
  [progress update](https://platform.claude.com/docs/en/build-with-claude/thinking/progress-updates) puts thinking
  between a text and its call, and Claude refuses a turn whose blocks moved. Thought text is a copy of what the records
  hold, and is read only when there are none. The dummy is no thinking.
  Measured with `agy` 1.6.7 and a stand-in: `thinking, text, thinking, tool_use` goes back in that order.
- Thinking between two pieces of text, or after the last one, goes back ahead of the text, since `agy` makes one part
  of them. A Claude reply has that only
  [with server tools](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/blocks), which are never
  sent from here, or when it was cut off.
- A custom model's `modelName` has the characters go-genai refuses as `%XX`, which the front reads back. A name it
  refuses escaped too (with `?`, `#`, `\` or `%`) is left out of `agy`, with a warning.
- A stream that ends before the model finished ends with an error, and so does a call whose arguments are not JSON.
- A Gemini model that `harnesses.agy.models` does not name is answered by `harnesses.agy.model`, else `defaultModel`.
  A 404 would break `agy`'s subagents, and no request can go to Google: the router has no Gemini pass-through. Only a
  handle of that very name comes before the default. A provider's model with the same upstream id does not, or a
  `gemini` provider of the user's would be billed for every subagent.
- `search_web` is refused with a 400, as any request whose only tools Google runs. `agy` gives its model that error as
  the tool's result and carries on.
- A model with no `maxOutput` is asked for at most 32,000 tokens, what Claude Code asks for: a provider may refuse
  more, and every turn of `agy`'s would then fail.
- `mmate agy` passes `--settings` with a file in mmate's state folder, not the JSON itself: a config with many models
  would not fit a Windows command line. A `--settings` of the caller's is merged into it, since `agy` takes one.
- It passes `--no-server`, and refuses `--server`: a shared server keeps another session's settings.
- It removes `AGY_ADC_AUTH`, which made `agy` 1.6.7 ignore the key and ask for a sign-in, and `GOOGLE_API_KEY`,
  `GOOGLE_GENAI_USE_VERTEXAI` and `GOOGLE_GENAI_USE_ENTERPRISE`, which point the Gemini library at another key or
  backend.
- `native` mode runs `agy` untouched, on its Google sign-in, outside the router. The router never sees the sign-in's
  token, and Antigravity's own models are not a source of models.

## Consequences

- `agy`'s model list keeps its Gemini names, which your models answer.
- A positive `thinkingBudget` is left out: the router's reasoning levels have no token count.
- `agy` sends no session id, so its sessions are one row in the audit log and the dashboard, and a provider that keys
  its prompt cache on a session header gets none.
- `agy` in `native` mode leaves no audit line.
