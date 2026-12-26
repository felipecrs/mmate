# ADR 0037: Chat Completions, passed through or pivoted through Messages

Status: accepted.

## Context

Some programs speak only OpenAI's Chat Completions API
([issue 41](https://github.com/felipecrs/mmate/issues/41), [Opensky](https://github.com/saadkamal/opensky)).
mmate already had providers that speak it, but no route a client could call.

## Decision

`POST /v1/chat/completions` takes a model of the user's, with no pass-through, as `/v1/responses` does. A request through the
proxy to `api.anthropic.com` is not mmate's to answer: it goes to Anthropic, as it did before.

- **A `chat` provider gets the client's body**, with the model's quirks applied by the same code that
  applies them to Claude Code's requests. Translating it to Messages and back would lose what Messages
  has no place for (`seed`, `n`, `logprobs`, structured output, a provider's own fields).
- **Any other model is asked through `/v1/messages`** inside the router, so its credential, translation,
  image model and audit line are the ones it already has. This is what `/v1/responses` does.
- **Fallbacks** run in the chat handler, so each model of the chain takes whichever of the two paths fits.
  A chat provider's reply is held until it says something, as the translated chat path holds it, so one
  that accepts a request and then fails still hands over.
- **A sampling setting a model refuses** is taken off and the request sent again. Chat programs send
  `temperature` by habit, and recent Claude models refuse it. Unlike inline completions, nothing is
  remembered: a program's own value can be what was refused (above 1, or beside `top_p`). So a program that always
  sends a refused setting costs two upstream calls each time, and the audit log counts the first as a failed request.
- **OpenAI's own paths** (embeddings, legacy completions, audio, images) are answered 404 here. Passed
  on like any unknown path, they took the program's key to Anthropic.
- **The route takes `application/json` only.** A browser must then ask before posting from another
  site, and the router never says yes.

`GET /v1/models` lists the models in OpenAI's shape. The router already forwarded that path to
Anthropic, so it keeps doing so for a request through the proxy to `api.anthropic.com`, for one with an
`anthropic-version` header (Claude Code and Anthropic's SDKs send it), and for Codex's catalog fetch,
which adds `?client_version=`.

## Reasoning is not carried back

A chat client cannot return a thinking block's signature, and there is nothing standard to hide it in.
So `reasoning_content` goes out to the client, and what the client sends back is left out and logged.
The Messages API accepts a tool loop without them: Anthropic's
[thinking with tool use](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/tool-use#blocks-to-send-back)
reference says that dropping all the thinking blocks gives no error, and that "Claude loses that
reasoning". Dropping only some of a run is an error, so the router sends none of them.

## Not done

- A route that starts the router for a program that cannot: `mmate serve` is the way for now.
- CORS headers. A web page must not be able to read what the router's keys can buy.
- A `Host` check against DNS rebinding, which would have to cover every route of the router.
- Prompt caching for a client that does not mark its own (a chat program, Codex) on a Claude model.
