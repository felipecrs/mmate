---
title: Antigravity as a subagent
description: Let Claude Code, Codex or Copilot CLI hand a task to Antigravity CLI (agy), which runs it on your Antigravity account.
---

Claude Code, Codex and Copilot CLI can hand a task to [Antigravity CLI](https://antigravity.google/docs/cli/headless)
(`agy`): a second agent, on your Antigravity account, that works in your project and reports back.

Antigravity's [terms](https://antigravity.google/terms) (section 6) allow running `agy` as a tool of another harness
and forbid using it as a model behind one, so mmate never lists Antigravity's models among yours.

## Set up

1. [Install `agy`](https://antigravity.google/docs/install?tab=cli) and sign in with `agy login`.
2. Turn the tool on in mmate's config:

   ```jsonc partial
   { "antigravitySubagent": true }
   ```

3. Add it to your harnesses:

   ```sh
   mmate install antigravity
   ```

This adds an MCP server named `mmate` to each of Claude Code, Codex and Copilot CLI that it finds, with their own
`mcp add` commands. `mmate uninstall antigravity` removes it, and `mmate doctor` says when `agy` is missing or signed
out. Then ask for it: "have Antigravity review this diff".

Another MCP host can run `mmate mcp` as a stdio server.

## What the harness can ask for

| Argument | What it is |
|----------|------------|
| `prompt` | The task. `agy` sees nothing of your conversation. |
| `mode` | `read-only`, the default, or `accept-edits`. |
| `model` | An id from `agy models`. Without one, `agy` chooses. |
| `conversation_id` | Continues an earlier run. |

The answer comes back with the conversation id and the tokens used. Cancelling the call ends `agy` and everything it
started.

## What `agy` may do

- `read-only`: it reads what your `agy` settings let it read. Writing files, running commands, MCP tools and browser
  actions are refused. Your `deny` rules apply; your `ask` rules are replaced for that run.
- `accept-edits`: it edits files. Whether it also runs commands is up to your own
  [`agy` permissions](https://antigravity.google/docs/permissions?tab=cli): with `always-proceed`, it runs them
  without asking.

mmate never passes `--dangerously-skip-permissions`.

## Good to know

- `agy` can take from a few seconds to over a minute to answer even a small task.
- A run may take an hour. mmate raises the time Codex and Copilot CLI wait for the tool.
- The harness may ask you to approve the tool before it runs.
