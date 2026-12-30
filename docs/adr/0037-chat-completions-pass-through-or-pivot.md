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

Since 2026-12-30 Codex's catalog fetch goes to the backend of its ChatGPT sign-in instead, or gets a 404 without one.
Anthropic answered it 401, which Codex logged on every `native` session, and a Codex pointed here by hand with an
OpenAI key would have sent that key along.

## Every route checks the `Host` header

This route's `application/json` rule does not stop a page that rebinds its own domain name to
`127.0.0.1`: to the browser that page is the router's own site, so it can post and read the reply on
any route. Its requests still name its domain. So the router answers 403 to a request that names
another host than `localhost` or a loopback address. Claude Code's requests name `api.anthropic.com`
and arrive in absolute form, as a proxy's client sends them
([ADR 0031](0031-the-router-is-a-proxy-not-a-base-url.md)), so they pass.

Measured with a headless Chrome 159 that resolved `rebound.example` to `127.0.0.1`: without the check,
a page of that origin listed the models and got a reply from `/v1/messages`; with it, both are 403.

- The port is not checked. A forwarded one differs, and neither `localhost` nor a loopback address can
  be rebound on any port.
- `api.anthropic.com` is taken in absolute form only. Whoever controls DNS could rebind a plain `Host`
  naming it, and no caller sends one.
- `CONNECT` and requests for another host are not checked: naming other hosts is what a proxy's client
  does, and a browser sends neither unless the router is set up as its proxy.
- A request with no `Host` is served. A browser always sends one.
- A program that uses another name or address for this computer (`host.docker.internal`, a hosts-file
  alias, a forwarded LAN address) is refused unless `listen.allowedHosts` lists it. The list takes bare
  names or addresses, is empty by default and applies on a config reload. Nothing is on it for the user: whoever
  controls a name's DNS can rebind it.
- A page that posts to `127.0.0.1` itself passes this check.
  [ADR 0039](0039-the-router-takes-no-requests-from-a-web-page.md) refuses it.

## Reasoning is not carried back

A chat client cannot return a thinking block's signature, and there is nothing standard to hide it in.
So `reasoning_content` goes out to the client, and what the client sends back is left out and logged.
The Messages API accepts a tool loop without them: Anthropic's
[thinking with tool use](https://platform.claude.com/docs/en/build-with-claude/thinking/reference/tool-use#blocks-to-send-back)
reference says that dropping all the thinking blocks gives no error, and that "Claude loses that
reasoning". Dropping only some of a run is an error, so the router sends none of them.

## Prompt caching for a client that marks none

Anthropic caches only what a request marks with `cache_control` ([prompt caching](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)). Chat programs
and Codex speak OpenAI's APIs, where caching needs no marking, so on a Claude model every turn paid the full
input price. The router now marks their translated requests:

- **Where:** the end of the system prompt, or of the tools when there is none, which new conversations share;
  and the last block of the conversation that takes a marker (not thinking, not empty), which the next turn
  reads. The lifetime is the default five minutes.
- **On blocks, not the [top-level field](https://platform.claude.com/docs/en/build-with-claude/prompt-caching#automatic-caching).** Claude Code marks blocks, so a
  `messages` provider that serves it takes them; Amazon Bedrock (`bedrock-runtime`) answers 400 to the
  top-level field; and a `chat` provider with `cacheControl: true` passes block markers on
  ([ADR 0018](0018-translation-never-drops-silently.md), 2026-12-27, for where).
- **A request that marks anything is left as it is**, the top-level field included, and so is one whose
  provider or model sets `cache_control` in `body`: the client or the config decided, and Anthropic refuses
  a block marker that lives a shorter time than the top-level one. A client's markers are carried where it
  put them.
- **The provider decides, not the model.** Any model behind a provider that takes markers gets them, as it
  does from Claude Code. On OpenRouter a Gemini model then pays to write its cache, which its automatic
  caching would do for free ([pricing](https://openrouter.ai/docs/guides/best-practices/prompt-caching#google-gemini)).
- **A provider that takes no markers gets none, and nothing is logged.** They are added after the check of
  what the target can take, because they were not the client's.

A cache write costs 1.25 times the input price and a read a tenth of it or less
([pricing](https://platform.claude.com/docs/en/build-with-claude/prompt-caching#pricing)). A conversation saves from its second turn when that turn comes within five minutes; after
a longer pause it writes the cache again. A one-off request above the
model's [minimum length](https://platform.claude.com/docs/en/build-with-claude/prompt-caching#cache-limitations) pays a quarter more for its input; below it nothing is
written and nothing changes.

Measured on `claude-haiku-5-5` (about 2,680 input tokens; two turns each of chat completions and Responses):
without markers no cache tokens were written or read; with them the first turn wrote 2,670 to 2,674, and the
second read those and wrote 7 more.

The VS Code extension sends the Anthropic API itself and marks nothing, so its chats are marked the same way
(2026-12-27): by the router for a streamed request from `mmate-vscode`, and by the WebAssembly core standalone.
Its completions and next edit suggestions are not streamed and stay unmarked: each keystroke would write a cache
that nothing reads. Copilot Chat hands cache breakpoints only to the vendors `anthropic`, `gemini` and `openrouter`
(read in the Copilot Chat bundled with VS Code 1.151.1), not to `mmate`. It does send its instructions with role
`System`, which the extension sent on as something the model had said; they are the `system` prompt now, so the first
marker falls after them.

Measured on `claude-haiku-5-5` through the router, about 3,750 input tokens: two turns of a chat, then a new chat
with the same instructions. Without markers nothing was written or read. With them the first turn wrote 3,749, the
second read 3,749 and wrote 12, and the new chat read 3,672 and wrote 77. A one-off request from VS Code (a title, a
commit message) above the model's minimum length pays the write and nothing reads its end.

A system or developer message sent mid-conversation is moved up into the system prompt, as before, so it
starts the cache over.

## Not done

- A route that starts the router for a program that cannot: `mmate serve` is the way for now.
- CORS headers. A web page must not be able to read what the router's keys can buy.
- Markers on a chat program's request to a `chat` provider, which goes as it is: a Claude model behind one
  (OpenRouter with `cacheControl: true`) is cached only when the program marks.
