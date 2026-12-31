# ADR 0052: Antigravity is a subagent, never a model source

Status: accepted (2026-12-31).

## Context

People want their Antigravity account from inside Claude Code and Codex. What Google allows was read on 2026-12-31.
[Antigravity's terms](https://antigravity.google/terms), section 6, forbid

> (a) using entitlements or credentials (such as OAuth tokens) provided by the Antigravity service directly within
> third-party software, tools, or services outside the official Antigravity runtime; (b) modifying or bypassing the
> Antigravity runtime, or repurposing the Antigravity harness to act as a raw model proxy for an external agent loop
> or inference backend

and go on:

> However, running the unmodified Antigravity harness through its supported interfaces—such as wrapping it with a
> third-party user interface (e.g., via agent client protocol), calling it as a tool or subagent from another harness,
> using the Antigravity CLI in headless mode, or configuring it through supported customization and extension
> mechanisms (...)—is permitted.

The [FAQ](https://antigravity.google/docs/faq/) says the same of `agy -p`. A violation can suspend the account's
Antigravity access.

So mmate cannot offer Antigravity's models as a source of its router. It can offer `agy` itself to a harness.

## Decision

`mmate mcp` is a [Model Context Protocol](https://modelcontextprotocol.io/specification/2026-07-28) server on stdio
with two tools: `antigravity`, read-only, and `antigravity_edit`, which edits files. With one tool and a `mode`
argument, allowing a read-only call for good would also have allowed every later edit. `mmate install antigravity`
registers the server with each harness's own `mcp add`. It lists no tool unless the config has `antigravitySubagent`.

A call runs the installed `agy` in the server's folder, in
[headless mode](https://antigravity.google/docs/cli/headless):

```
agy --input-format stream-json --output-format stream-json --disable-slash-commands --no-server
    --mode accept-edits --print-timeout=3300s [--settings=…] [--model=…] [--conversation=…]
```

- The prompt goes on stdin, so no command line limit cuts it and nothing in it reads as a flag.
- `--no-server` keeps the language server inside the run, so ending the run ends everything.
- Never `--dangerously-skip-permissions`.
- mmate reads nothing of `agy`'s: no token, no file of its folder.

The server speaks both the stateless 2026-07-28 revision and the `initialize` handshake of earlier ones, which the
harnesses still use. It does not take 2025-03-26, which has JSON-RPC batches.

### A project that would run code is refused

Headless `agy` loads a project's hooks and MCP servers without asking whether you trust it
([antigravity-cli#1400](https://github.com/google-antigravity/antigravity-cli/issues/1400),
[#2076](https://github.com/google-antigravity/antigravity-cli/issues/2076), open on 2026-12-31). No flag or setting
turns that off. Tried with `agy` 1.6.7 and the read-only rules below, on throwaway folders whose hooks and MCP servers
left a marker:

| Where they were | Ran |
|-----------------|-----|
| the folder's `.agents` (hooks and MCP servers) | yes |
| its `.agent`, `_agents`, `_agent` and `.agents/plugins/p` (MCP servers) | yes |
| a parent of it, up to the repository's root | yes |
| above the repository's root, or above a folder that is in none | no |
| the main repository, started in a linked worktree inside it | no |

The write that run asked for stayed refused, although a `PreToolUse` hook answered `auto_approve`: that decision
honors explicit rules. The hook had already run a command, so both tools refuse the call.

mmate looks up to the first folder that holds `.git`, which no commit can plant. Without one, up to a `.jj`
[directory](https://antigravity.google/docs/customization-discovery): a `.jj` file or folder can be committed, and must
not end the search below git's root.

The list is what Antigravity's [Restricted Mode](https://antigravity.google/docs/workspace-trust) blocks: hooks, MCP
servers, plugins, custom agents, workflows and `.gemini/config.json`, which sets environment variables (not tried). A
key to allow a project is left out until someone needs it. An edit run can write such a file itself; the next call is
refused, and whether a running `agy` loads it was not tried.

### Only this server's own conversations are continued

`--conversation` brings back the folder a conversation was made in. Tried with `agy` 1.6.7: a conversation from project
A, continued from a clean project B under the read-only rules, ran the `PreToolUse` hook planted in A, although `agy`
reported B as its `cwd`. The command it then asked for was refused. A conversation can also hold approvals the user gave
it, which outrank `ask` rules
([1.6.2](https://github.com/google-antigravity/antigravity-cli/blob/main/CHANGELOG.md)). So `conversation_id` must be one
this server returned. It keeps them in memory: after a harness restarts, a new conversation starts.

### Cancelling ends the run at one stroke

On Windows each run gets a job object of its own, ended as a whole. `taskkill /T` is not enough: it ends the deepest
process first, so in 7 of 10 tries a script whose command it had ended ran its next line before its own turn came. A
cancelled `build && deploy` could have deployed. On Unix `agy` starts commands in process groups of their own
([antigravity-cli#1458](https://github.com/google-antigravity/antigravity-cli/issues/1458)), so a signal to its group
misses them: the server stops `agy` and each of its descendants, read from `/proc` (from `ps` on macOS), then kills
them. It does the same when it
gets SIGTERM, SIGINT or SIGHUP. A process that has left its parent is out of reach.

### Read-only is a set of rules, not `plan` mode

`plan` is an [execution mode](https://antigravity.google/docs/cli/modes) that asks the model to plan; it refuses
nothing. A read-only run is `accept-edits` with rules given by `--settings`:

```json
{"toolPermission": "request-review",
 "permissions": {"ask": ["write_file(*)", "command(*)", "mcp(*)", "execute_url(*)", "download_url(*)", "read_url(*)"]}}
```

Headless `agy` cannot ask, so what would be asked is refused, and `ask` beats `allow`
([permissions](https://antigravity.google/docs/permissions?tab=cli)). Tried with `agy` 1.6.6, partly against a stand-in
home whose settings allowed everything:

| Run | What happened |
|-----|---------------|
| `--mode plan`, asked to create a file | No file; the answer asked to review a plan that was in a file of `agy`'s own |
| `--mode plan`, asked to run a command | `SUCCESS`, exit 0, an empty answer, `command` in `denied_actions` |
| `--settings` with `deny` rules | The user's own `deny` list was replaced: a file they had denied was read |
| `--settings` with `ask` rules | The user's `deny` rules held, and writes were refused despite their `allow` |
| the same, on a user's `always-proceed` with the sandbox on | The command ran |
| plus `toolPermission` as above, the sandbox still on (1.6.7) | The command was refused |

`--settings` replaces each list it gives, which is why the rules are `ask`: the user's `deny` rules stay. The cost is
that their own `ask` rules do not apply to a read-only run. A short line before the prompt tells `agy` it is
read-only, so that it answers instead of running into a refusal. With exactly the rules above, and no such line,
`agy` 1.6.7 refused a command and a file write. Before 1.6.2 a saved `allow` rule beat an `ask` rule, so older versions
are refused. Refusal of MCP tools, browser actions and URL reads follows the
documented rules and was not tried (headless `agy` said it had no tool to read a URL). `read_url` is there because a
user's `allow` for it would let a repository send what it reads in an address.

`antigravity_edit` adds no rules: what else `agy` may do is the user's own setting.

### Waiting long enough

Codex gives up on a tool after 60 seconds by
[default](https://learn.chatgpt.com/docs/extend/mcp), and `codex mcp add` has no flag for it, so mmate writes
`tool_timeout_sec` into the table that command made. Copilot CLI takes `--timeout`. Claude Code ends a stdio call
after [30 minutes without progress](https://code.claude.com/docs/en/mcp), so the server reports each step of `agy`, and
every minute a quiet one. `agy` itself gets 55 minutes, so that its report arrives before the harness gives up. A run
with no result after 57 is ended, for an `agy` that hangs past its own limit.

## Consequences

- A harness gets a second agent on the user's Antigravity account, with its own context: the prompt must carry
  everything.
- A change to `agy`'s stream-json lines or permission rules can break this.
- VS Code gets no install target: it has no command that removes a server. It can run `mmate mcp` by hand.
