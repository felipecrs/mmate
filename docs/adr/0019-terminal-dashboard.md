# ADR 0019: A terminal dashboard on `mmate` with no command

Status: accepted (2026-12-10).

## Context

Which model answers which session was visible in one place only: the Claude Code band, a plugin.
Someone who cannot install the plugin (Claude Desktop without plugins, Codex, Copilot CLI, a server
over SSH) had `mmate status`, `logs -f` and `mode`, three commands to run over and over. Nothing
showed the sessions of Codex or Copilot at all, because the audit log did not say which harness sent
a request. Choosing a default model or Claude Code's `haiku`, `sonnet` and `opus` slots meant editing
the config by hand.

## Decision

`mmate` with no command, when stdin and stdout are terminals, opens a dashboard. In a pipe or a
script it prints the help as before, so nothing that called it breaks.

- Tabs: **Live** (requests, share on your models, tokens, savings, a sparkline, models in use and the
  newest requests), **Sessions** (every session with the model it goes to now, the models it used,
  its route, and `o`/`n`/`x`/`c` to change that route), **Models** (every model with its key, usage
  and last check; `d` sets the default, `H`/`S`/`O` set Claude Code's slots, `c` checks, `r` reloads
  the provider lists, `/` filters), **Log** (every request, errors only, the full audit line) and
  **Health** (the checks of `mmate doctor`).
- It reads the files the router and the commands already write (the audit log, the config, the route
  files) and changes them as `mmate mode` and the config do. It needs no router and no plugin, and it
  does not start or register with the router, so opening it never keeps a router alive.
- Slow work (`check`, `refresh`, `doctor`) runs as `mmate <command> --json` in a hidden child, the
  contract the band already uses, so the dashboard adds no second implementation of them.
- A config write goes through `config::set_string` (comments kept) and is first tried with
  `Config::load` on a copy beside the file, so a model that does not exist is refused instead of
  breaking the router's config.
- The audit line gains `harness`, taken from the request: a Responses call is Codex, a Claude Code
  session header or `claude-cli` user agent is Claude Code, and `copilot` in the user
  agent says so, and the VS Code extension names itself `mmate-vscode`. A request that says nothing has no harness and the dashboard calls it `other`. Codex's
  calls to a Messages model re-enter the router with a session header of its own, so the user agent
  is read first.
- The library is ratatui 0.30 with its crossterm backend, no other widget crate.

## Evidence

- ratatui is the maintained, most used Rust TUI library, and 0.30 is its current line (modular
  crates, `ratatui::run()`, which restores the terminal on a panic): <https://ratatui.rs/highlights/v030/>.
  Its guide splits an app into state, update and view: <https://ratatui.rs/concepts/application-patterns/the-elm-architecture/>.
  That is the split here: `data.rs` builds a `Snapshot`, `state.rs` handles keys, `view.rs` draws and
  changes nothing.
- crossterm reports key releases and repeats on Windows, so only `KeyEventKind::Press` is handled
  (the ratatui counter tutorial says so): <https://ratatui.rs/tutorials/counter-app/basic-app/>.
- `TestBackend` draws a frame into a buffer, so the views are tested by reading the screen text.
- The window is `NO_COLOR` aware (<https://no-color.org>) and falls back from 24-bit color to the
  256-color cube where the terminal does not say it has truecolor.
- Features: `default-features = false, features = ["crossterm", "underline-color"]` leaves out the
  macros, the layout cache and the termwiz backend.

## Alternatives

- cursive and tui-realm: heavier frameworks with their own widget model; ratatui's immediate mode is
  enough for five tabs and is what most Rust tools in this space use.
- A text input crate (tui-input, ratatui-textarea): the only text field is the model filter, which is
  a few lines.
- Reading the audit log through the router (a new endpoint): it would stop working when the router
  is idle, which is when someone wants to see the last session.
- Mouse support: capturing the mouse stops the terminal's own text selection, which is what you want
  for copying a session id.

## Consequences

- Sessions of Claude Code and Codex have a row each. A harness that sends no session id is one row
  per harness, and its route can only be set for the whole harness (Live, `m`).
- Lines written before this change have no `harness`: it is derived from the path and the session,
  so old Codex lines are right and the rest are called Claude Code when they name a session.
- `harness_of` reads user agents that were captured from the real programs (`mise run harnesses`
  runs each one on the PATH through a router and prints what it sent): Claude Code
  `claude-cli/2.1.341 (external, claude-desktop, agent-sdk/0.3.341)`, Codex
  `codex_exec/0.175.0 (Windows 10.0.26300; x86_64) ...`, Copilot CLI
  `copilot-agent-runtime/1.0.124`. A harness that sends another name shows as `other`; the test
  prints the user agent it sent, so the fix is one line. VS Code's extension is ours and sends
  `mmate-vscode`, which its end-to-end tests assert.
- One more dependency tree (ratatui, crossterm and what they pull in) in the binary.
