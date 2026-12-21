# ADR 0031: The router is Claude Code's proxy for api.anthropic.com, not its base URL

Status: accepted. Tried with Claude Code 2.1.352 and 2.1.353 on Windows, through the built `mmate` on a private port and config, and Remote Control on a real login (2026-12-21): the router refusing `CONNECT` stopped it, and with the tunnel it registered an environment and reached "Ready". Not tried: a session steered from claude.ai or a phone, Desktop's own switch, other systems. Refs [#26](https://github.com/felipecrs/mmate/issues/26).

## Context

Remote Control (claude.ai/code and the Claude app steering a session on your computer) could not be turned on in a session that runs through mmate: Desktop said "Couldn't turn on Remote Control. Try again." The shim started Claude Code with `ANTHROPIC_BASE_URL` set to the router, and Claude Code refuses Remote Control for any other base URL
([the docs](https://code.claude.com/docs/en/remote-control): "not available … when you point `ANTHROPIC_BASE_URL` at a host other than `api.anthropic.com`").
`claude remote-control` with the router's address says it plainly:

```
Error: Remote Control is only available when using Claude via api.anthropic.com. ANTHROPIC_BASE_URL is set and does not
point at api.anthropic.com, so this session is using a custom endpoint — unset it (or run in a shell without it) to use Remote Control.
```

The variable is read when Claude Code starts, so a session cannot switch it on later. Desktop turns Remote Control on from a switch in a running session, with no flag at launch, so a launch that skips the router only when Remote Control was asked for cannot cover it.

## Evidence

**What the check accepts.** `claude remote-control` in an empty config folder with a fake `CLAUDE_CODE_OAUTH_TOKEN`: the base URL check comes before the check of the token's scope, so "refused" below is the endpoint message and "passes" is the next one (`requires a full-scope login token`).

| `ANTHROPIC_BASE_URL` | Result |
|---|---|
| unset | passes |
| `http://127.0.0.1:59999` (the router) | refused |
| `http://api.anthropic.com` | passes |
| `https://api.anthropic.com` | passes |
| `http://API.anthropic.com` | passes |
| `http://api.anthropic.com:59999` | refused |
| `http://127.0.0.1:59999#api.anthropic.com`, `http://api.anthropic.com@127.0.0.1:59999` | refused |

It compares the host with its port, so the address can say `api.anthropic.com` only on the port of its scheme.

**Other ways to route Claude Code.** `ANTHROPIC_UNIX_SOCKET` is Claude Code's own for an SSH remote and its runner: it needs `CLAUDE_CODE_OAUTH_TOKEN`, an inference-only token that Remote Control refuses (`token_scope_limited`). Bedrock, Vertex and Foundry are refused too.

**Does Claude Code send its requests through `HTTP_PROXY` to `http://api.anthropic.com`?** Yes. A stand-in on a private port, Claude Code 2.1.353 with `ANTHROPIC_BASE_URL=http://api.anthropic.com` and `HTTP_PROXY=http://127.0.0.1:PORT`: the stand-in receives `POST http://api.anthropic.com/v1/messages?beta=true`, in absolute form, with the client's headers. Nothing in it needs TLS: the traffic stays on the loopback, as it did, and the router talks HTTPS to Anthropic.

**Its HTTPS goes through `HTTP_PROXY` too.** I first took it for granted that it would not, and the first real run proved otherwise. The same stand-in, which now also logs `CONNECT`, saw 19 `CONNECT api.anthropic.com:443` during one `claude -p hi` (the sign-in, feature flags, telemetry), and `claude remote-control` on a real login, through a router that answered `CONNECT` with an error, stopped with `Error: proxy refused the connection`. So the router has to carry a `CONNECT`: as a TCP tunnel, with the TLS inside untouched, so Claude Code still checks Anthropic's own certificate and no CA of mmate's is involved.

**What changes in the request**, because Claude Code now believes it talks to Anthropic. The same prompt, the two ways:

| | `ANTHROPIC_BASE_URL` = router | `http://api.anthropic.com` + proxy |
|---|---|---|
| Body, top level | `model … output_config, stream` | the same, and `diagnostics: { previous_message_id }` |
| Body, `cache_control` | `{ type, ttl }` | one system block also has `scope: "global"` |
| `anthropic-beta` | 10 flags | those, and `prompt-caching-scope-2026-01-05`, `tool-provenance-2026-10-26`, `mid-conversation-system-clear-at-2026-08-21`, `thinking-binding-controls-2026-08-01`, `cache-diagnosis-2026-04-07` |
| Headers | | `x-claude-1p-request-class`, `x-claude-code-prompt-id`, `x-claude-code-request-class`, `x-claude-code-sandy-plover`, `x-client-request-id` |
| `HEAD /api/hello` first | yes | no |

A request for a Claude model carries all of it on to Anthropic, which is what Claude Code expects to send there. A provider takes none of it: only Anthropic's API knows `diagnostics` and `scope`, and a provider's `forwardHeaders` does not pass the betas on by default.

**Through the built mmate** (private port and config, stand-ins for Anthropic and for a provider, a fake token): `mmate claude -p hi --model big` was answered by the provider, its body with no `diagnostics` and no `scope` on any marker (counted over the body, not by text); `--model claude-sonnet-5-5` reached the stand-in for Anthropic with `diagnostics` and one `scope` intact; `mmate claude remote-control` passed the base URL check. Claude Code prints the same `unrecognized_model` line for `big` both ways.

**Remote Control on a real login**, `mmate claude remote-control --spawn same-dir --no-create-session-in-dir` with a private router (port 18900) and state, run for 45 s from this checkout: it printed `Serving … Spawn mode: same-dir`, an `Environment ID` and `Ready`, with the router tunneling its HTTPS. With the router that refused `CONNECT`, the same command stopped with `Error: proxy refused the connection`.

## Decision

The shim starts Claude Code with `ANTHROPIC_BASE_URL=http://api.anthropic.com`, `HTTP_PROXY` (and `http_proxy`) set to the router, and `NO_PROXY` listing loopback. The router already answers a request for a path whatever host it names, so Claude Code's model requests need nothing new. What the router adds:

- A `CONNECT` is a tunnel to the host and port it names (`tunnel`): a TCP connection with the bytes copied both ways, never read. It carries Claude Code's HTTPS, Remote Control's among it. It is not audited, since the router cannot read it.
- A request in absolute form for any other host is passed on to it as a proxy would (`forward_to_host`): the plain-HTTP traffic of what a session runs (pip, a dev server's health check, `curl`) keeps working, with the `HTTP_PROXY` they inherit. It is not audited, since it is not a model call. The router listens on this computer only (the config refuses any other `listen.host`), so this opens nothing.
- `diagnostics` and `cache_control.scope` are taken out of every request prepared for a provider (`strip_first_party_only`), so a model of yours gets what it got before.
- `NO_PROXY` keeps what the user had, minus an entry that covers `api.anthropic.com` (`*`, the host, a domain above it): that would send Claude Code to Anthropic's real port 80.

## Rejected

- **Skip the router when Remote Control is asked for at launch** (`claude remote-control`, `--remote-control`). It leaves Desktop's switch, the case of the issue, failing, and a session started that way runs on Claude models only.
- **`HTTPS_PROXY` with a CA of mmate's** (`NODE_EXTRA_CA_CERTS`), so the router terminates TLS for `api.anthropic.com`. It needs a CA key on the disk, the router carrying Remote Control's WebSocket, and every tool a session starts inherits `HTTPS_PROXY`, so a script that calls the Anthropic API (curl, the Python SDK) fails to verify the certificate.
- **A hosts-file entry or DNS for `api.anthropic.com`.** It needs administrator rights and a certificate too.

## Consequences

- Remote Control can be turned on in a session that runs through mmate. Its traffic passes through the router as a tunnel it cannot read, so the audit log does not see it. A session you steer from your phone runs on the model it was started on.
- The router carries all of Claude Code's HTTPS now, so while it is down a session cannot sign in or refresh its login. The shim keeps it up as before (it starts it again when it is lost).
- Claude Code behaves as it does against Anthropic: it sends the first-party betas and fields to Claude models, which is what they were built for. Anything of that sort that a future Claude Code adds and a provider refuses has to be taken out in `strip_first_party_only`, or by the provider's `drop` for a field of the body.
- The session's `HTTP_PROXY` is the router, so a proxy the user set for plain HTTP is not used by the tools of a session (their `HTTPS_PROXY` is untouched, and the router does not use one).
- `mmate mode off` still starts Claude Code with none of this.
- **The risk of this design.** Between Claude Code and the router the request, with its login token, travels in plain HTTP on the loopback, as it did. If Claude Code did not use the proxy for it, it would go to `api.anthropic.com` on port 80 in clear text, and Anthropic answers that with `400 Bad Request` (`curl -X POST http://api.anthropic.com/v1/messages`, 2026-12-21, sent with no credentials): the call fails, but the token would have crossed the network. Three things can do that: a Claude Code release that stops reading `HTTP_PROXY` for its API calls, a `NO_PROXY` that covers the API (the shim removes those it is given, but a `settings.json` `env` block wins over the environment: with `{"env":{"HTTP_PROXY":"http://127.0.0.1:1"}}` in the settings and the router in the environment, 0 requests reached the router), and an `HTTP_PROXY` of the user's own in that block. The canary and `tests/harnesses.rs` start Claude Code with the same variables as the shim, so a release of the first kind is found by the daily canary. The other two are the user's own settings.
