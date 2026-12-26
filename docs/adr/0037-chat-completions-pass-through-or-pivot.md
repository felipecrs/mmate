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
  names, is empty by default and applies on a config reload. Nothing is on it for the user: whoever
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

## Not done

- A route that starts the router for a program that cannot: `mmate serve` is the way for now.
- CORS headers. A web page must not be able to read what the router's keys can buy.
- Prompt caching for a client that does not mark its own (a chat program, Codex) on a Claude model.
