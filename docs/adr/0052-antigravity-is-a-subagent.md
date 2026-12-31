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
with one tool, `antigravity`. `mmate install antigravity` registers it with each harness's own `mcp add`. It lists no
tool unless the config has `antigravitySubagent`.

A call runs the installed `agy` in the server's folder, in
[headless mode](https://antigravity.google/docs/cli/headless):

```
agy --input-format stream-json --output-format stream-json --disable-slash-commands --no-server
    --mode accept-edits --print-timeout=3600s [--settings=…] [--model=…] [--conversation=…]
```

- The prompt goes on stdin, so no command line limit cuts it and nothing in it reads as a flag.
- `--no-server` keeps the language server inside the run, so ending the run ends everything.
- Never `--dangerously-skip-permissions`.
- mmate reads nothing of `agy`'s: no token, no file of its folder.

The server speaks both the stateless 2026-07-28 revision and the `initialize` handshake of earlier ones, which the
harnesses still use.

### Cancelling ends the run at one stroke

On Windows each run gets a job object of its own, ended as a whole. `taskkill /T` is not enough: it ends the deepest
process first, so in 7 of 10 tries a script whose command it had ended ran its next line before its own turn came. A
cancelled `build && deploy` could have deployed. On Unix a signal to the process group does this.

### Read-only is a set of rules, not `plan` mode

`plan` is an [execution mode](https://antigravity.google/docs/cli/modes) that asks the model to plan; it refuses
nothing. A read-only run is `accept-edits` with rules given by `--settings`:

```json
{"toolPermission": "request-review", "enableTerminalSandbox": false,
 "permissions": {"ask": ["write_file(*)", "command(*)", "mcp(*)", "execute_url(*)", "download_url(*)"]}}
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
| plus `toolPermission` and `enableTerminalSandbox` as above | The command was refused |

`--settings` replaces each list it gives, which is why the rules are `ask`: the user's `deny` rules stay. The cost is
that their own `ask` rules do not apply to a read-only run. A short line before the prompt tells `agy` it is
read-only, so that it answers instead of running into a refusal. With exactly the rules above, and no such line,
`agy` 1.6.7 refused a command and a file write. Refusal of MCP tools and browser actions follows the documented rules
and was not tried.

`accept-edits` adds no rules: what else `agy` may do is the user's own setting.

### Waiting long enough

Codex gives up on a tool after 60 seconds by
[default](https://learn.chatgpt.com/docs/extend/mcp), and `codex mcp add` has no flag for it, so mmate writes
`tool_timeout_sec` into the table that command made. Copilot CLI takes `--timeout`. Claude Code's limits are long, and
the progress the server reports for each step of `agy` resets its idle one.

## Consequences

- A harness gets a second agent on the user's Antigravity account, with its own context: the prompt must carry
  everything.
- A change to `agy`'s stream-json lines or permission rules can break this.
- VS Code gets no install target: it has no command that removes a server. It can run `mmate mcp` by hand.
