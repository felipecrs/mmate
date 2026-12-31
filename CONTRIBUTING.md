# Contributing to mmate

Bug reports and pull requests are welcome. For a security problem, follow
[Reporting a vulnerability](SECURITY.md#reporting-a-vulnerability) instead of opening an issue.

mmate is before 1.0: a change may break the CLI or the config format when that makes the design
better. Say so in the pull request. The config has no migrations: an unknown key is refused with its
name.

## Keep it small

- Before adding code, check whether it can be a field of the config. Prefer removing to adding: an
  option or code path with a better replacement, or used by almost no one, goes.
- Delegate to the router whatever can leave the VS Code extension. The extension tracks the editor and
  shows results; the router builds prompts, picks models and caches.
- Providers and models are shared by every harness. A new harness is a module in `src/harness/` that
  implements `harness::Harness` (install, doctor), its settings in `config::Harnesses`, and a front in
  the router for the API it speaks. Code and docs say "harness"; "tool" means only a model's tool
  call ([ADR 0015](docs/adr/0015-harness-not-tool.md)).
- Use the words of [ADR 0009](docs/adr/0009-names-tool-source-model.md) and [0015](docs/adr/0015-harness-not-tool.md) in code, config, help text,
  errors and docs: harness, source, provider, api, model, upstream id, name, family, credential, route.

```
src/harness/<harness>/ how a harness is pointed at the router (install, doctor), its settings and routing
src/translate/        between the APIs: Anthropic Messages <-> OpenAI chat completions, Responses and Gemini
src/tui/              the dashboard `mmate` opens with no command: data (what it shows), state (keys), view (drawing)
src/upstream.rs       what a provider is sent for a request
src/router.rs         the HTTP server: a front per API, audit log, streaming
```
- A decision a later contributor would question gets an [ADR](docs/adr) with its evidence.

## Build and test

The toolchain and tasks are in `mise.toml`. Install [mise](https://mise.jdx.dev), then:

```sh
mise run check       # fmt, clippy and the tests that need no network
mise run extension   # check, test and package the VS Code extension into vscode/mmate.vsix
mise run band        # test and validate the Claude Code band with `claude plugin test`
mise run install     # rebuild everything, install mmate, and point every harness at it
```

`mise run harnesses` runs the Claude Code, Codex, Copilot CLI and `agy` on the PATH through a router against a
stand-in model and checks the audit log tells them apart (it prints the user agent each one sends).
`mise run screenshots` renders every tab of the dashboard to `target/screenshots/*.png`.

CI also checks the dependencies against `deny.toml` (advisories, licences, sources):
`mise x aqua:EmbarkStudios/cargo-deny -- cargo deny check`.

`mise run check` talks to no real provider. The tests that need opencode, a ChatGPT sign-in or a
network are ignored by default: `mise run e2e` runs the checks against the upstreams in your own
config through the router (every model answers, calls a tool and streams, accepts every effort
level, and the delegation ids work), and `mise run e2e-opencode` runs the opencode integration
against the opencode installed here. Both send a few small requests.

`mise run e2e-macos` runs `e2e/macos/tests/*.sh` in a real macOS VM: what `mmate install desktop` makes of a Claude
Code app there, and whether macOS still sees the same app after a reinstall (a privacy grant is kept against that).
It needs Docker with `/dev/kvm` (in WSL, with a `wsl.exe` process kept open), 4 GB of RAM and about 35 GB of disk.
It is local only: [dockur/macos](https://github.com/dockur/macos) runs macOS, whose licence allows it on Apple
hardware only. `e2e/macos/run.sh setup` makes the image once (macOS installs itself in about three hours; Setup
Assistant is finished by hand and `run.sh finish` does the rest: see [docs/e2e-tests.md](docs/e2e-tests.md)), and
every run boots it with QEMU's `-snapshot`, so nothing a run writes survives. It tests the newest release, or the
mmate in `E2E_MMATE`. CI runs `wrapper.sh` on its macOS runners too, against the build of each push.

The extension's tests: `bun run test` for the unit tests, and `bun run test:e2e` inside a VS Code
host against a fake router (`VSCODE_TEST_EXECUTABLE` names an installed VS Code to use).

The band's tests live in `hooks/register.test.tsx` and run in Claude Code's own test kit:
`mise run band` installs the Claude Code CLI for the task and runs them. They need no login.

`mise run schema` regenerates `schema/config.schema.json` from the config types. A test fails when
it is stale, and `tests/docs.rs` loads every full config shown in the README and on the docs site:
tag a fragment ` ```jsonc partial ` to leave it out.

## Dependencies

Take the newest release that has been out for at least three days, never the newest one:
`mise run fresh` lists the locked crates that are younger, `vscode/bunfig.toml` and
`site/pnpm-workspace.yaml` keep the JavaScript packages to the same age. The
[`update-dependencies`](.claude/skills/update-dependencies/SKILL.md) skill has the steps.

## Docs

User docs are pages in `site/src/content/docs/`; link between them with absolute paths
(`/guides/fallback/`). The build fails on a broken internal link:

```sh
cd site
mise install node pnpm
pnpm install
pnpm build
```

Contributor docs stay in `docs/` and the root Markdown files.

## Releases

Pushing a `vX.Y.Z` tag builds `mmate-<target>.tar.gz` (`.zip` on Windows) for Linux, macOS and
Windows on x86_64 and ARM64, builds `mmate.vsix`, stamps both with the tag's version and attaches
them to the GitHub release. The tag is annotated and its message is the release's notes, starting
with what a user has to do: the [`release`](.claude/skills/release/SKILL.md) skill writes them.
