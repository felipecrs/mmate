---
title: Antigravity as a subagent
description: Let Claude Code, Codex or Copilot CLI hand a task to Antigravity CLI (agy), which runs it on your Antigravity account.
---

Claude Code, Codex and Copilot CLI can hand a task to [Antigravity CLI](https://antigravity.google/docs/cli/headless)
(`agy`): a second agent, on your Antigravity account, that works in your project and reports back.

Antigravity's [terms](https://antigravity.google/terms) (section 6) allow running `agy` as a tool of another harness
and forbid using it as a model behind one, so mmate never lists Antigravity's models among yours.

The other way round, to run `agy` itself on your models, is [Antigravity CLI](/harnesses/antigravity/).

## Set up

1. [Install `agy`](https://antigravity.google/docs/install?tab=cli), version 1.6.2 or later, and sign in with
   `agy login`.
2. Turn it on in mmate's config:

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

`codex mcp add` rewrites the other `[mcp_servers]` entries of your Codex config and drops their comments
([openai/codex#45432](https://github.com/openai/codex/issues/45432)).

Another harness can run `mmate mcp` as a stdio server.

## The two tools

| Tool | What `agy` may do |
|------|-------------------|
| `antigravity` | Read. Writing files and running commands are refused. Its rules also refuse MCP tools, browser actions and URL fetches, which was not tried. |
| `antigravity_edit` | Edit files, and run what your [`agy` permissions](https://antigravity.google/docs/permissions?tab=cli) allow: with `always-proceed`, it runs commands without asking. |

They are two tools so that you can allow `antigravity` for good and still be asked before `antigravity_edit`. A
read-only run keeps your `deny` rules and your sandbox, and replaces your `ask` rules.

Both take:

| Argument | What it is |
|----------|------------|
| `prompt` | The task. `agy` sees nothing of your conversation. |
| `model` | An id from `agy models`. Without one, `agy` chooses. |
| `conversation_id` | Continues a run that an earlier answer of the same session named. |

The answer comes back with the conversation id and the tokens used. mmate never passes
`--dangerously-skip-permissions`.

Cancelling the call, or closing the harness, ends `agy` and the processes it started. On Linux and macOS, one that
detached itself, as a daemon does, stays.

A conversation from elsewhere cannot be continued: `agy` would bring back the folder it was made in, with its hooks.

## Projects mmate refuses

Headless `agy` runs a project's hooks and MCP servers without asking whether you trust it
([antigravity-cli#2076](https://github.com/google-antigravity/antigravity-cli/issues/2076)), even on a read-only run.
So both tools refuse, naming the file, when the project holds something
[Antigravity would ask about](https://antigravity.google/docs/workspace-trust):

- in `.agents/`, `.agent/`, `_agents/` or `_agent/`: `hooks.json`, `mcp_config.json`, a plugin folder, a custom agent,
  a workflow with a `workflow.json`, or `plugins.json`, `agents.json` or `workflows.json`;
- `.gemini/config.json`.

mmate looks in the folder the harness runs in and in each parent up to the repository's root. Rules and skills are fine.
To use `agy` in such a project, run it in a terminal, where it asks first.

## Good to know

- `agy` can take from a few seconds to over a minute to answer even a small task.
- `agy` gets 55 minutes for a call, and a run with no answer after 57 is ended. mmate raises the time Codex and Copilot
  CLI wait for the tool.
- The harness may ask you to approve a tool before it runs.
