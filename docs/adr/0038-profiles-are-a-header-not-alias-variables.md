# ADR 0038: A profile is a header, not alias variables

Status: accepted. Tried with Claude Code 2.1.358 on Windows through the built `mmate run`, and 2.1.355 on WSL, against stand-in providers on private ports (2026-12-26). Not tried: real models, Claude Desktop, macOS, managed settings that set the header.

## Context

Opening Claude Code on a model of one's own takes `--model` plus `ANTHROPIC_DEFAULT_HAIKU_MODEL`, `ANTHROPIC_DEFAULT_SONNET_MODEL`, `ANTHROPIC_DEFAULT_OPUS_MODEL` and `CLAUDE_CODE_SUBAGENT_MODEL` in `--settings`. Those variables change what an alias means. A request that names a full Claude id, as an agent definition can (`model: claude-opus-5-6`), keeps that id, and it is answered by whatever `claude.models` or the Claude login says.

## Evidence

**The header arrives on every request of the model API tried.** With `ANTHROPIC_CUSTOM_HEADERS` set, a stand-in received it on the main turn, a subagent that inherits the model, a subagent with a full id (`claude-opus-5-6`), the web search sub-request, WebFetch's summary (`claude-haiku-5-5`), the turn after a background task's notification, and an interactive session's background requests. The [docs](https://code.claude.com/docs/en/env-vars) do not say which requests carry it.

**Where it has to be set.** A settings file's `env.ANTHROPIC_CUSTOM_HEADERS` replaces the shell's value. `--settings` outranks user and project settings, merging `env` key by key, and a second `--settings` replaces the first entirely.

**A `--settings` file cannot be rewritten in place of the user's.** A `/path` [permission rule](https://code.claude.com/docs/en/permissions) in it is relative to the file's folder. With the file's JSON passed inline, a `Read(/secrets/**)` deny rule stopped applying (2.1.358, under `--dangerously-skip-permissions`). Inline JSON also puts whatever it holds, such as a bearer token in a custom header, on the command line.

**Remote Control needs no file, and pays for one.** Claude Code takes one `--settings`. For each session it starts, Remote Control writes its own, which sets `autoCompactEnabled` for a session started from a claude.ai project, and writes none when it was given one. The session gets the Remote Control process's environment, less a list of variables that names neither `ANTHROPIC_CUSTOM_HEADERS` nor the proxy ones. Read in 2.1.334, the last version at hand with readable source; 2.1.358 ships compiled, with the same help text and strings. `mmate run <name> remote-control` was then run with 2.1.358 on Windows against a local stand-in for claude.ai, which handed it a session tagged as a project's. The profile's model answered every time, and once the window was nearly full:

| | `autoCompactEnabled` unset | `false` on the computer |
| --- | --- | --- |
| with a `--settings` | compacts | does not compact |
| without | compacts | compacts |

Auto-compact is on by default, so the file costs it only where the computer has it off.

## Decision

- `profiles.<name>` names a `model`, `args` and `models` exceptions. `mmate run <name> [ARGS...]` starts Claude Code on it, in mode `on`.
- The launcher adds `x-mmate-profile: <name>` and `x-mmate-profile-since: <launch time>` to the headers the user already sets (a settings file, else the shell) and passes them in a `--settings` file of its own, in mmate's state folder, holding that one variable.
- With a `--settings` of the user's, only one of the two can be passed. If theirs is JSON that sets the variable, the header is added to it. If nothing sets the variable, their argument is passed untouched and the header goes in the environment. Otherwise the launch is refused.
- `stop`, `kill`, `logs`, `rm`, `attach`, `respawn`, `daemon`, `remote-control`, `rc` and `self-hosted-*` are subcommands only as the first argument: with `--settings` in front, `stop abc` was a prompt, sent to the profile's model, and `remote-control` refused to start (2.1.358). `stop`, `kill`, `logs` and `rm` run as typed. `remote-control` and `rc` get the header in the environment and no file (see above). Any `env` block would replace that header, and Claude Code applies `~/.claude.json`'s over the environment too (2.1.334), so the launch is refused when user settings, that file, the launch folder's settings or a `--settings` of the user's set the variable. JSON is no way round it: `remote-control` takes only a path. The settings of a subfolder picked on claude.ai and of a `--spawn worktree` checkout are not looked at. The others, and `ultrareview`, which runs in Anthropic's cloud, are refused. `respawn --all` did run with `--settings` in front, but the sessions it restarted kept their recorded flags, without that file. `agents` keeps the file in front: a session dispatched from it, asked for Sonnet, was answered by the profile's model.
- The launch is also refused when the session would go around mmate: managed settings set the variable, a settings source sets `ANTHROPIC_BASE_URL`, or a setting or the shell switches to a cloud provider. The global config's `env` is a settings source, below the files and over the shell (2.1.358, 2026-12-30: with a base URL or Bedrock there a profile session went around mmate, and with headers there and a `--settings` that set none it lost the profile's header and ran on the subscription).
- The router answers every Claude alias or id of a request carrying the header with `models[id]`, else `models[alias]`, else `model`, with no fallback to Claude. Names of the user's own models are left as asked, except that a name starting with `claude-` is a Claude id even when it is a key of `models`: otherwise a `models` entry that sends `claude-opus-5-6` to a paid key answers the agent definitions that name it, and a profile's exception for that id is never read.
- A session switched to `native` after it was started goes back to Claude. The router forgets a `native` chosen for it before the launch time: without that, resuming with `mmate run --resume` a session once switched to `native` sent its Claude ids to Claude (tried with a real `--resume`).
- The router takes both headers off before anything else, so no provider sees them. A profile it does not know is a 400 on model requests, never a request to Claude. A release older than the launcher is already refused ([#42](https://github.com/felipecrs/mmate/pull/42)); a source build is not, so `mmate run` also asks the router's health check whether it knows profiles.
- `autoMode`, `claimCheck`, `stuck` and `onUsageLimit` work as configured: a `stuck.model` that is a Claude id goes where it would without a profile.

A session started from inside a profile session inherits the header from the environment, unless a settings file or the global config sets the variable.
