# ADR 0031: The router is Claude Code's proxy for api.anthropic.com, not its base URL

Status: accepted. Tried with Claude Code 2.1.352 and 2.1.353 on Windows, through the built `mmate` on a private port and config, and Remote Control on a real login (2026-12-21): the router refusing `CONNECT` stopped it, and with the tunnel it registered an environment and reached "Ready". The whole suite also ran on Linux (WSL Ubuntu). Not tried: a session steered from claude.ai or a phone, Desktop's own switch, macOS, a provider that checks what it is sent more strictly than the stand-ins, a long interactive session against a provider. Refs [#26](https://github.com/felipecrs/mmate/issues/26).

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

**A proxy of the user's own.** Two things were measured with a stand-in proxy and a router started with `HTTP_PROXY` and `HTTPS_PROXY` set to it. What the router sends for a provider already went through it: the proxy saw `POST http://provider.invalid:19062/v1/messages` and the `GET …/v1/models` of the discovery, for a host only the proxy could reach, since the router's client reads the proxy variables. The tunnel did not: a `CONNECT` for a host the proxy could reach found no route (`502`) and the proxy saw nothing, since it connected straight. So the tunnel was the only part that did not use the user's proxy. Claude Code applies the `env` block of a settings file over its environment, whatever way it was started (the docs, and 2.1.353 as measured above), so a proxy there cannot be taken over by the shim.

**The billing line breaks a provider's prompt cache.** Claude Code puts `x-anthropic-billing-header: cc_version=…; cc_entrypoint=…;` first in the system prompt. Against Anthropic it adds `cch` (a hash), `cc_prompt_id` (a new UUID on each request) and `cc_turn_origin`, `cc_prompt_index`, `cc_turn_index`. A provider that caches the prompt by its prefix reads tools, then system, then messages, so a changing first line leaves nothing to reuse after it, the conversation included. Three turns of one conversation (`claude -p … --continue`) through the router to a stand-in provider, the prompt in that order, the share of one request found again at the start of the next:

| | turn 2 to 3 |
|---|---|
| `ANTHROPIC_BASE_URL` as the router (before this change) | 99.8% |
| first-party base URL, the line as Claude Code sends it | 82.1% |
| first-party base URL, the line cut back to what it was | 99.9% |

The attribution can be turned off (`CLAUDE_CODE_ATTRIBUTION_HEADER=0`; the binary says it also stops Message Threads, which the `thread` field belongs to). It is rejected: it would apply to Claude requests too, and what Anthropic does with a request that has no billing line is not known.

**`HTTPS_PROXY` wins.** Claude Code uses one proxy for everything and takes `HTTPS_PROXY` before `HTTP_PROXY`, for the plain-HTTP request to `http://api.anthropic.com` too: with `HTTP_PROXY` the stand-in and `HTTPS_PROXY` (or `https_proxy`) a dead address, the stand-in saw 0 requests. (A review measured the same with a proxy that answered: the `POST`, key and prompt, went to it in clear text.) The order is `HTTPS_PROXY`, then `HTTP_PROXY`, then `ALL_PROXY`, for the HTTPS and the API request alike (each alone and in pairs, two stand-in proxies, `claude -p hi`, 2.1.353): `HTTP_PROXY` alone carried 12 requests, `ALL_PROXY=http://…` alone 10, `HTTP_PROXY` and `ALL_PROXY` together went to `HTTP_PROXY`, `HTTPS_PROXY` and `HTTP_PROXY` to `HTTPS_PROXY`, and a SOCKS `ALL_PROXY` alone was used by neither (not read). An earlier note here said `ALL_PROXY` is not read; that was wrong for an `http://` one.

**A tool of the session that reads `ANTHROPIC_BASE_URL`** now finds `http://api.anthropic.com` there. Node's `fetch` ignores `HTTP_PROXY`: `fetch(process.env.ANTHROPIC_BASE_URL + '/v1/messages')` with `HTTP_PROXY` set went to Anthropic's port 80 (`400`, 0 requests at the stand-in); with `NODE_USE_ENV_PROXY=1` it reached the stand-in. Python's `urllib` uses `HTTP_PROXY` as it is.

**A router that is its own proxy.** Started with `HTTP_PROXY` and `http_proxy` set to its own address (what a router started from inside a session inherits), one request through it for another host made 6,620 connections in a few seconds, since the client of the router honors the variable. With the `Via` guard below: a `508` at once, 4 connections.

**What changes in the request**, because Claude Code now believes it talks to Anthropic. The same prompt, the two ways:

| | `ANTHROPIC_BASE_URL` = router | `http://api.anthropic.com` + proxy |
|---|---|---|
| Body, top level | `model … output_config, stream` | the same, and `diagnostics: { previous_message_id }` |
| Body, `cache_control` | `{ type, ttl }` | one system block also has `scope: "global"` |
| `anthropic-beta` | 10 flags | those, and `prompt-caching-scope-2026-01-05`, `tool-provenance-2026-10-26`, `mid-conversation-system-clear-at-2026-08-21`, `thinking-binding-controls-2026-08-01`, `cache-diagnosis-2026-04-07` |
| Headers | | `x-claude-1p-request-class`, `x-claude-code-prompt-id`, `x-claude-code-request-class`, `x-claude-code-sandy-plover`, `x-client-request-id` |
| `HEAD /api/hello` first | yes | no |

Claude Code decides more of this from its own feature flags, so a session may carry other first-party additions than the ones above. A review captured, with an API key in a project with many tools: `thread: { type: "create" }` at the top, `eager_input_streaming: true` on 15 of 17 tools, and an extra tool `{ type: "advisor_20260301", name: "advisor", … }`. A run with a fake OAuth token showed only `diagnostics` and `scope`. A request for a Claude model carries all of it on to Anthropic, which is what Claude Code expects to send there. A provider takes none of it: only Anthropic's API knows these, and a provider's `forwardHeaders` does not pass the betas on by default.

**Through the built mmate** (private port and config, stand-ins for Anthropic and for a provider, a fake token): `mmate claude -p hi --model big` was answered by the provider, its body with no `diagnostics` and no `scope` on any marker (counted over the body, not by text); `--model claude-sonnet-5-5` reached the stand-in for Anthropic with `diagnostics` and one `scope` intact; `mmate claude remote-control` passed the base URL check. Claude Code prints the same `unrecognized_model` line for `big` both ways.

**Remote Control on a real login**, `mmate claude remote-control --spawn same-dir --no-create-session-in-dir` with a private router (port 18900) and state, run for 45 s from this checkout: it printed `Serving … Spawn mode: same-dir`, an `Environment ID` and `Ready`, with the router tunneling its HTTPS. With the router that refused `CONNECT`, the same command stopped with `Error: proxy refused the connection`.

## Decision

The shim starts Claude Code with `ANTHROPIC_BASE_URL=http://api.anthropic.com`, `HTTP_PROXY` and `HTTPS_PROXY` (and the lowercase spellings) set to the router, `NO_PROXY` listing loopback only, and `NODE_USE_ENV_PROXY=1` (`route_through`). Both proxy variables name the router, since Claude Code takes `HTTPS_PROXY` first. A proxy of the user's own in the environment is the router's to use: it picks one proxy from the environment when it starts, the way Claude Code does (`proxy_in_env`: `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`), and opens its tunnels through it, with `NO_PROXY`. What it sends for a provider already followed the proxy variables, through the client it sends with. A proxy it cannot open a tunnel through (SOCKS, or one reached over TLS) is handled like a settings proxy, below: Claude Code would have gone through it by itself (a TLS one) or ignored it (SOCKS in `ALL_PROXY`), and the router would answer every HTTPS request with a 502. The user's `NO_PROXY` is for that proxy, so it is the router's too and does not carry over to Claude Code: an entry that covers the API would send Claude Code to port 80.

A proxy in a settings file of Claude Code cannot be taken over, so the shim looks for one before it starts Claude Code (`settings_with_proxy`). Its global config counts as one: Claude Code applies that `env` below the settings files and over the environment, and reads `.config.json` of its folder when there is one, even an empty one, else `.claude.json` (2.1.358, 2026-12-30: a proxy in `.claude.json` got the request and its login token in clear text, and the router got none). The shim looks in the user's folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`), the project's `.claude/settings.json` and `settings.local.json` (the local one also at the root of the repository, and in a worktree at the main checkout's root, which its `.git` file points to), `--settings`, and the managed file and `managed-settings.d/`, whose paths are in Claude Code's documentation. A file that starts with a byte order mark is read, as Claude Code reads it (12 requests to its proxy, with and without). If an `env` block there sets `HTTP_PROXY`, `HTTPS_PROXY` or `NO_PROXY`, or the environment has a proxy the router cannot open a tunnel through, the router stays the base URL, as it was, and the launch says so on stderr: Remote Control is not available in that session. This is a best effort at launch: an `env` that is saved into a running session, a project folder entered with `/cd`, and the policy that WSL inherits from Windows are not looked at. The router already answers a request for a path whatever host it names, so Claude Code's model requests need nothing new (it has since refused a foreign host, which theirs is not: [ADR 0037](0037-chat-completions-pass-through-or-pivot.md#every-route-checks-the-host-header)). What the router adds:

A base URL or a cloud switch in those settings cannot be taken over either, and has no fallback, so the launch stops with exit 78 and names the file (`stays_on_the_router`; `mmate run` shares the rule and takes no base URL at all). A cloud switch in the shell stops it too: mmate does not take the user's variables away. The shell's base URL is replaced. The value in effect counts. Kept are the router's own address, and `http://api.anthropic.com` while the router is the proxy: what `is_for_another_host` serves. `mmate doctor` reports what a plain launch would refuse, and does not keep it for `status`: it holds for one folder and shell. No mmate version wrote any of these into a settings file, so an upgrade meets none of its own. A warning was rejected: Desktop would not show it.

Measured with 2.1.358 on Windows against stand-ins (2026-12-30). Through mmate, from `mmate claude` and from the shim: another base URL got the request with the login token; an empty one sent Claude Code to `https://api.anthropic.com`, a tunnel the router does not read; Bedrock and Vertex switches, in settings or in the shell, went to their own endpoints. A base URL in the shell did not survive: the request reached the router.

In a plain launch, what Claude Code ignores is not refused, or Claude Desktop would be locked out by a setting with no effect (`host_ignores`; `mmate run` counts every setting). Claude Code alone, each of user, global, project, local and `--settings`:

| Started by | Base URL in settings | Cloud switch: user, global, `--settings` | Cloud switch: project, local |
|---|---|---|---|
| A terminal, or `CLAUDE_CODE_ENTRYPOINT=claude-vscode` | applied | applied | applied |
| `CLAUDE_CODE_ENTRYPOINT` `claude-desktop`, `claude-desktop-3p` or `local-agent` | ignored | applied | ignored |
| `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST` on | ignored | ignored | ignored |

A switch in the shell applied in all three. `CLAUDE_CODE_SDK_HAS_HOST_AUTH_REFRESH` alone changed nothing. Managed settings were not tried (writing them needs an administrator), so they still count.

A switch is on for `1`, `true`, `yes` and `on`, in any case, spaces aside; `off`, `no`, `2`, `y` and `enabled` leave it off. `CLAUDE_CODE_USE_GATEWAY` alone still reached the router.

Claude Code also applies settings that serde cannot parse: a lone surrogate, `1e400`, 200 nested arrays, bytes that are not UTF-8, UTF-16. mmate reads them as Claude Code does (`read_settings`), takes `env` by itself when the rest does not parse, and refuses when it cannot (`env_of`). Broken JSON (a trailing comma, a comment, a cut file) Claude Code ignores in `settings.json` and refuses to start on in `.claude.json`, so mmate lets it be.

`--setting-sources` drops the whole `env` block, base URL, switch and proxy alike, of the user's, the project's and the local file it does not list (`reads`): the list is split at commas, the last flag wins and one after `--` is a prompt. The global config and `--settings` apply whatever it says, `""` included.

A command that asks no model is not refused (`asks_no_model`), unless `--bg` or `--background` starts a session: each one listed was run against a stand-in, with another base URL and with Bedrock in the settings, and sent neither anything; `update` only tries to reach its download hosts. `plugin details` is not listed: of an installed plugin it asks `/v1/messages/count_tokens`, or Bedrock's `/inference-profiles`. `auth login`, which opens a browser, was not run and is refused like the rest.

- A `CONNECT` is a tunnel to the host and port it names (`tunnel`): a TCP connection with the bytes copied both ways, never read. It carries Claude Code's HTTPS, Remote Control's among it. It is not audited, since the router cannot read it. It tries the addresses of the host one after the other, IPv4 first, five seconds each, so a name with an IPv6 address and no IPv6 route does not use up the wait. When the user has a proxy for it, and the host is not in their `NO_PROXY`, the connection is opened through that proxy with a `CONNECT` of its own, with the credentials of the proxy's URL (`Proxy-Authorization: Basic`) and `Via: 1.1 mmate`. Only an `http://` proxy: a SOCKS one or one reached over TLS is a `502` that says so. A proxy that refuses is a `502` with its answer. A `CONNECT` that carries `Via: 1.1 mmate` is answered `508`, like a request for another host. A router that the shim starts inside a session (a session of a session) is started without the proxy variables that name its own address (`without_itself`), since it would open everything it sends through itself.
- A request in absolute form for any other host is passed on to it as a proxy would (`forward_to_host`): the plain-HTTP traffic of what a session runs (pip, a dev server's health check, `curl`) keeps working, with the `HTTP_PROXY` they inherit. It is not audited, since it is not a model call. The router listens on this computer only (the config refuses any other `listen.host`), so this opens nothing. It adds `Via: 1.1 mmate` and answers `508` to a request that has it, so a router that is its own proxy ends a loop at once.
- What Claude Code adds when it believes it talks to Anthropic is taken out of every request prepared for a provider (`strip_first_party_only`): `diagnostics`, `thread`, `scope` on `cache_control`, `eager_input_streaming` on tools, the `advisor_*` tool, and in the billing line that leads the system prompt everything but `cc_version` and `cc_entrypoint`, so a model of yours gets what it got before. It is not logged as a dropped feature (ADR 0018): none of it is something the user or the model asked for.

## Rejected

- **Skip the router when Remote Control is asked for at launch** (`claude remote-control`, `--remote-control`). It leaves Desktop's switch, the case of the issue, failing, and a session started that way runs on Claude models only.
- **`HTTPS_PROXY` with a CA of mmate's** (`NODE_EXTRA_CA_CERTS`), so the router terminates TLS for `api.anthropic.com`. It needs a CA key on the disk, the router carrying Remote Control's WebSocket, and every tool a session starts inherits `HTTPS_PROXY`, so a script that calls the Anthropic API (curl, the Python SDK) fails to verify the certificate.
- **A hosts-file entry or DNS for `api.anthropic.com`.** It needs administrator rights and a certificate too.
- **`--settings` with the router's variables, to outrank the user's and the project's files.** Claude Code puts it above them, but below managed settings, which are where an organization sets its proxy, and it would rewrite the arguments of every launch, a user's own `--settings` among them.
- **Reading the managed settings from the Windows registry, a macOS configuration profile or the claude.ai console**, to find a proxy there too. Each is its own reader for a case the files cover most of; the risk is in the ADR and the docs instead.
- **`hyper-util`'s `Tunnel` and SOCKS connectors for `through_proxy`**, which would also open a tunnel through a SOCKS proxy. Claude Code does not support SOCKS, so there is nothing to keep working; neither does a connector speak TLS to a proxy; and the connector replaces `connect`'s IPv4-first order and the `Via` mark with its own, for a few lines fewer.
- **Letting `CONNECT` reach port 443 of other hosts only.** A process on this computer can connect to any address itself, so the tunnel gives it nothing, and an MCP server over HTTPS on another port is something Claude Code connects to through it.
- **Dropping the proxy from the router's own HTTP client** (`.no_proxy()`) to stop the loop. The router has used the user's proxy variables for what it sends since before this, and a user may rely on that.

## Consequences

- Remote Control can be turned on in a session that runs through mmate. Its traffic passes through the router as a tunnel it cannot read, so the audit log does not see it. A session you steer from your phone runs on the model it was started on.
- The router carries all of Claude Code's HTTPS now, so while it is down a session cannot sign in or refresh its login. The shim keeps it up as before (it starts it again when it is lost).
- Claude Code behaves as it does against Anthropic: it sends the first-party betas and fields to Claude models, which is what they were built for. A first-party addition that a later Claude Code makes and a provider refuses has to be added to `strip_first_party_only`, or taken out by the provider's `drop` when it is a field of the body.
- A user with a proxy of their own in the environment (`http://`, with or without a scheme) keeps it, and has Remote Control: Claude Code's HTTPS, the programs of the session's (they inherit `HTTP_PROXY` and `HTTPS_PROXY`) and what the router sends for a provider all go through it. With a SOCKS or TLS proxy there is no Remote Control, and everything else is as before. The router uses the proxy variables of the process that started it. The router is shared, so one started by an editor or a session without them goes direct for every session that uses it. Kerberos and NTLM proxies are not supported, as Claude Code does not support them either. A program of the session that outlives the session (a dev server it started) has the router as its proxy, and loses its network once the router exits, 10 s after the last session ends; so did its plain HTTP before. The router listens on `127.0.0.1`, which every user of a shared computer can reach, so any of them can use the tunnel and the user's proxy credentials: the router had no login of its own already.
- A proxy in a settings file the shim finds means the router as the base URL and no Remote Control in that session. A user with one has the clear text of the risk below only through what the shim cannot see.
- A router that a new `mmate` binary replaces (an update or a rebuild while a session is open) gives its open tunnels the 30 s it gives requests in flight (`main`), counting them itself, since the server counts a connection as finished once it is upgraded. Without that, a handover cut them 1.4 s in (measured by a review with a tunnel to an echo server). A Remote Control connection lives longer than 30 s, so it is cut at a handover; whether Claude Code connects it again was not tried.
- `mmate mode off` still starts Claude Code with none of this.
- **The risk of this design.** Between Claude Code and the router the request, with its login token, travels in plain HTTP on the loopback, as it did. If it does not reach the router, it goes to `api.anthropic.com` on port 80 in clear text, and Anthropic answers that with `400 Bad Request` (`curl -X POST http://api.anthropic.com/v1/messages`, 2026-12-21, sent with no credentials): the call fails, but the token has crossed the network. What can do that:
  - An `env` block with a proxy in managed settings the shim cannot read: the Windows registry, a macOS configuration profile, or the claude.ai console. It wins over the environment (with `{"env":{"HTTP_PROXY":"http://127.0.0.1:1"}}` in the settings and the router in the environment, 0 requests reached the router), as it does in a settings file, which the shim reads (above).
  - A Claude Code release that stops reading `HTTP_PROXY` for its API calls. The canary and `tests/harnesses.rs` start Claude Code with the same variables as the shim, so the daily canary finds it.
  - A program of the session that reads `ANTHROPIC_BASE_URL` and does not use `HTTP_PROXY`, and sends its own API key: it used to find the router there. Node's `fetch` does it unless `NODE_USE_ENV_PROXY=1`, which the shim sets (Node 24 and later). Python, Go and `curl` use `HTTP_PROXY`; Java and Ruby by default do not, and are not covered.
