# AGENTS.md

Rules for coding agents working in this repository. [CONTRIBUTING.md](CONTRIBUTING.md) has the
build, test and release details for everyone.

## Commands

- `mise run check` runs fmt, clippy and the tests. Run it before you commit.
- `mise run schema` regenerates `schema/config.schema.json`, which a test reports as stale.
- `mise run extension` checks, tests and packages the VS Code extension.
- The docs site: `cd site && mise install node pnpm && pnpm install && pnpm build`. The build fails
  on a broken internal link.

## Never touch the user's setup

- Run the router on a private port, with `MMATE_STATE` and `MMATE_CONFIG` pointing at a temporary
  folder, as the tests do. Never kill or replace the router the user's harnesses are using.
- When you run the built program yourself, set `MMATE_KEYCHAIN=off`: cargo's setting does not reach it,
  and a stored key would go to the user's real keychain.
- Don't run `mmate setup`, `install`, `uninstall` or `auth` against the user's real folders unless
  asked. `install desktop --binary PATH`, `install plugin --from DIR` and `install vscode --vsix FILE`
  point them at a stand-in.
- `mmate check` also checks the Codex login's models: set `"sources": { "codex": false }` in a test
  config so no real request is sent.
- mmate keeps its config and state under the home folder (`~/.config/mmate`, `~/.local/state/mmate`)
  on every system, never `%APPDATA%` or `%LOCALAPPDATA%`: Claude Desktop is a Microsoft Store app and
  sees its own private copy of those, so its shim read a stale config (ADR 0013). Keep it that way.
  Files you create there by a tool of your own can still be invisible to it: stage a file in the
  repository for the user to copy.
- Never start a visible console window: every process mmate or the extension starts is hidden
  (`process::hidden`, nano-spawn with `windowsHide: true`).

## Design rules

- Everything is named just `mmate`: the program, the extension, the plugin and the release assets
  (`mmate.vsix`). No other product name.
- Use the newest version of every tool and API (VS Code, Rust, bun, the models). The exception is
  opencode v1, which stays supported next to v2.
- Providers and models are shared by every harness; each harness has its own section under `harnesses`.
- One word per concept ([ADR 0009](docs/adr/0009-names-tool-source-model.md), harness renamed by
  [ADR 0015](docs/adr/0015-harness-not-tool.md)): harness (never tool, client or agent, in anything a
  user reads; "tool" is only a model's tool call), source, provider, api, model, upstream id, name,
  family, credential, route, host (who serves a model behind a provider that is a router, such as
  OpenRouter; [ADR 0025](docs/adr/0025-speed-is-less-waiting-not-less-work.md)). In UI text: Choose, Check,
  Probe, Reload models.
- The router does what it can for the extension: completions, next edit suggestions and the
  settings plan live in the router, so the extension stays small.
- Claude Code reaches the router as the HTTP proxy of `http://api.anthropic.com`, never as its `ANTHROPIC_BASE_URL`: it
  refuses Remote Control for any other base URL ([ADR 0031](docs/adr/0031-the-router-is-a-proxy-not-a-base-url.md)).
- If mmate cannot start, a shim fails with the reason (exit 78). It never runs Claude Code on the
  user's subscription quietly.
- Config: a provider's models are `provider/<provider>/<id>`, opencode's `opencode/<provider>/<model>`,
  the Codex login's `codex/<model>`; a key of `models` is the user's own name, free-form, and one
  that matches an existing handle overrides it ([ADR 0016](docs/adr/0016-provider-models-and-discovery.md)).
  An unknown key is refused, and every setting that names a model must name one that exists. No
  migrations are owed before 1.0.
- Nothing a request carries is dropped silently: it is carried, emulated, refused, or dropped and
  logged ([ADR 0018](docs/adr/0018-translation-never-drops-silently.md)). Modes are `on`, `native`,
  `off`, for every harness ([ADR 0017](docs/adr/0017-modes-are-for-every-harness.md)).
- After a change to a config type or its doc comment, run `mise run schema`: it also rewrites the key
  tables of the configuration reference.
- A decision a later contributor would question gets an ADR in `docs/adr/`, with its evidence.

## Docs

- User docs are pages in `site/src/content/docs/`; link between them with absolute paths. The
  README stays short: the problem, how it works, when to use it, security, install.
- Examples name models with their prefix (`big`, `opencode/anthropic/claude-sonnet-5-5`). Every
  full config in the README and the site must load (`tests/docs.rs`); tag a fragment
  ` ```jsonc partial `.
- Write for a reader who skims. Say what a thing does before how it is built.

## Dependencies

Take releases that are at least three days old: `.claude/skills/update-dependencies/SKILL.md`.
