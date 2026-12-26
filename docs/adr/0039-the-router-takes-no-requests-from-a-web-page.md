# ADR 0039: The router takes no requests from a web page

Status: accepted. Tried with the built router on a private port: a headless Chrome 159, Claude Code 2.1.358, Codex 0.180.0, Copilot CLI 1.0.129, opencode 2.6.7 and VS Code 1.151.1 on Windows (2026-12-26). Not tried: Firefox, Safari, a browser extension, a desktop chat program.

## Context

The router holds the user's keys and asks for no login. A web page cannot read a reply from `127.0.0.1`, since the router sends no CORS headers, but a browser still lets a page send requests there, some without asking first. The model call then runs on the user's key. The [`Host` check](0037-chat-completions-pass-through-or-pivot.md#every-route-checks-the-host-header) lets these through, since they name `127.0.0.1`.

## Decision

The router answers 403 to a request a browser sends for a web page, on every route and method:

- an `Origin` that is `null` or an `http:` or `https:` one, except `http://tauri.localhost` and `https://tauri.localhost`;
- with no `Origin`, a `Sec-Fetch-Site` other than `none` (a page's image or link).

`CONNECT` and requests for another host are not checked, as for `Host`: a browser sends neither unless the router is set up as its proxy, and one that a session drives to test a site names that site as its `Origin`.

An `Origin` with a scheme of its own (`chrome-extension:`, `app:`) is served. A web page cannot send one, and a program with the permission reads replies without CORS, so refusing it would break it.

A Tauri app on Windows is such a program with an `http:` origin. Its [HTTP plugin](https://github.com/tauri-apps/plugins-workspace/blob/014cb2ce80d121d8517f71aec1ad446ee1aaa088/plugins/http/src/commands.rs#L500-L511) adds the webview's origin, which [Tauri](https://github.com/tauri-apps/tauri/blob/3da58562fd5bf671610d2d71d169665b44710498/crates/tauri/src/manager/mod.rs#L355-L368) makes `http://tauri.localhost` (or `https:`) on Windows and Android, and `tauri://localhost` elsewhere. A remote site cannot have it: [Chromium](https://github.com/chromium/chromium/blob/98e89df5c2e1d3aa59d154addde52a6960461ea1/net/base/url_util.cc) and [Firefox](https://github.com/mozilla-firefox/firefox/blob/300cd2a1df86beb0fe2708782c0862fc92b089a3/netwerk/dns/DNS.cpp#L257-L271) answer every `*.localhost` name with loopback themselves.

`listen.allowedHosts` says which names programs may call the router by, not which pages may: a page served under a listed name is refused like any other. A browser marks no image, link or navigation `GET` to such a name over plain `http:`, so a route that changes something takes `POST` only (`/__refresh`).

## Why not require `application/json` on the model routes

It was the other candidate. It has to be added to every route that reaches a model, does nothing for `/__refresh`, which takes no body, and is not enough where the router passes a browser's preflight on to Anthropic's API, which can approve it. The chat completions route keeps its rule.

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

Go's [`http.CrossOriginProtection`](https://pkg.go.dev/net/http#CrossOriginProtection) decides from the same two headers. Unlike it, the router refuses `GET` and `OPTIONS` too, and takes no same-origin request, having no pages. [tower-http's `csrf` layer](https://github.com/tower-rs/tower-http/blob/tower-http-0.7.1/tower-http/src/csrf/service.rs#L42-L52), a port of it, lets `GET` and `OPTIONS` through too.

## Not covered

- A `GET` with neither header: from a browser too old for them, or a page's image or link to a name in `listen.allowedHosts`. No `GET` route spends a key or reloads anything. Every current browser sends `Origin` on a post.
- A browser extension with no permission for the router can still post to it without reading the reply, since it sends its own origin. In Chrome 159 it also sends `Sec-Fetch-Site: cross-site` and a permitted one `none`, so refusing that pair would separate them; Firefox was not tried.
- How Safari resolves `tauri.localhost` was not checked.
- Another program on this computer, which can call the router as before ([security](../../site/src/content/docs/concepts/security.md)).
