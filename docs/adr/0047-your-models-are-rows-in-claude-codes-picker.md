# ADR 0047: Your models are rows in Claude Code's picker

Status: accepted. Measured with Claude Code 2.1.358 on Windows against a stand-in (2026-12-27): the rows in an interactive `/model`, a pick answered by the model's upstream, a user's own `modelPicker` and a profile session. Not tried: Claude Desktop, macOS, managed settings.

## Context

Claude Code's `/model` picker lists Claude's models, so a model of your own has to be typed (`/model big`). The [`modelPicker`](https://code.claude.com/docs/en/settings-reference#modelpicker) setting adds rows after the built-in ones. [Gateway model discovery](https://code.claude.com/docs/en/llm-gateway-protocol#model-discovery) cannot do it: it is off when the base URL is `api.anthropic.com` ([ADR 0031](0031-the-router-is-a-proxy-not-a-base-url.md)) and keeps only ids that contain `claude` or `anthropic`.

## Decision

- `mmate claude`, the `claude` shim on the `PATH` and `mmate run` add one row for each model you named in `models`. The models a provider or a source lists are left out: there can be hundreds. So are names Claude Code reads as its own alias.
- Claude's rows and names stay as they are ([ADR 0014](0014-claude-code-keeps-its-own-models.md)).
- The rows go in a `--settings` file of mmate's own, in its state folder, or into your inline `--settings` JSON.
- A `modelPicker` of yours wins. Claude Code takes the highest source that sets the key and never combines two, so mmate adds nothing when your user settings or your `--settings` set it. It adds nothing either when you pass a `--settings` file: a file of yours is never rewritten ([ADR 0038](0038-a-profile-is-a-header-not-alias-variables.md)). Managed settings outrank `--settings` by themselves.
- The rows carry no [`behavesAs`](https://code.claude.com/docs/en/settings-reference#fields-for-modelpicker).
- Claude Desktop is left alone: its picker is its own.
- Only a session gets the rows. With `--settings` in front, `claude remote-control` refuses to start and `claude stop <id>` is read as a prompt (tried with 2.1.358). So a launch with a subcommand mmate knows, or with a bare word first that could be one, is passed as typed. So are `--desktop`, which refuses other flags, and `--initialize-fields`, which refuses `--settings` when it names the settings.

## Evidence: why no `behavesAs`

The same `claude -p --model big` request, with a row for `big` without and with `behavesAs: "claude-opus-5-6"`:

| | without | with |
|---|---|---|
| `max_tokens` | 32000 | 128000 |
| `output_config.effort` | `high` | `medium` |
| unknown-model warning | yes | no |

Without it, a row changes nothing about a request: it is the request `/model big` already sends. With it, Claude Code takes `big` for Opus: its output size, its effort default and its window, whatever `big` is. And it would recognize the id, where `CLAUDE_CODE_MAX_CONTEXT_TOKENS`, which mmate sets from your models' windows, [applies on its own only to unrecognized ids](https://code.claude.com/docs/en/model-config#which-ids-claude_code_max_context_tokens-applies-to).

## Consequences

- `Enter` on a row saves the name as Claude Code's default in the user settings, as `/model` does for any model, and a `claude` without mmate cannot answer it. The docs say to press `s` for one session.
- Picking a row in a session is `/model <name>`: the window mmate set at launch does not change. A model with a smaller window than the launch allowed for behaves as it did when typed.
