# ADR 0039: The router takes no requests from a web page

Status: accepted. Tried with the built router on a private port: a headless Chrome 159, Claude Code 2.1.358, Codex 0.180.0, Copilot CLI 1.0.129, opencode 2.6.7 and VS Code 1.151.1 on Windows (2026-12-26). Not tried: Firefox, Safari, a browser extension, a desktop chat program.

## Context

The router holds the user's keys and asks for no login. A web page cannot read a reply from `127.0.0.1`, since the router sends no CORS headers, but a browser still lets a page send requests there, some without asking first. The model call then runs on the user's key. The [`Host` check](0037-chat-completions-pass-through-or-pivot.md#every-route-checks-the-host-header) lets these through, since they name `127.0.0.1`.

## Decision

The router answers 403 to a request a browser sends for a web page, on every route and method:

- an `Origin` that is `null` or an `http:` or `https:` one;
- with no `Origin`, a `Sec-Fetch-Site` other than `none` (a page's image or link).

`CONNECT` and requests for another host are not checked, as for `Host`: a browser sends neither unless the router is set up as its proxy, and one that a session drives to test a site names that site as its `Origin`.

An `Origin` with a scheme of its own (`chrome-extension:`, `app:`) is served. A web page cannot send one, and a program with the permission reads replies without CORS, so refusing it would break it.

## Why not require `application/json` on the model routes

It was the other candidate. It has to be added to every route that reaches a model, does nothing for a `GET` that changes something (`/__refresh`), and is not enough where the router passes a browser's preflight on to Anthropic's API, which can approve it. The chat completions route keeps its rule.

## What callers send

Captured with a server that logs headers, in place of the router:

| Caller | `Origin` | `Sec-Fetch-Site` |
|--------|----------|------------------|
| Claude Code, as a proxy's client and with a base URL | none | none |
| Codex, Copilot CLI | none | none |
| opencode (Chat, Messages, Responses) | none | none |
| VS Code's extension host `fetch` | none | none |
| The same with `http.electronFetch` | none | `none` |
| Chrome: a page's form post or `fetch` | the page's | `cross-site` |
| Chrome: a page's image | none | `cross-site` |

The `mmate` commands and shims send neither. The web build of the extension never calls the router. [Opensky](https://github.com/saadkamal/opensky), the chat program the route was added for, calls from its Electron main process with plain `fetch`.

Go's [`http.CrossOriginProtection`](https://pkg.go.dev/net/http#CrossOriginProtection) decides from the same two headers. Unlike it, the router refuses `GET` and `OPTIONS` too, and takes no same-origin request, having no pages.

## Not covered

- A browser too old for both headers on a `GET`. Every current one sends `Origin` on a post.
- Another program on this computer, which can call the router as before ([security](../../site/src/content/docs/concepts/security.md)).
