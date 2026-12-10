# ADR 0010: Commands grouped by job, parsed by one parser

Status: accepted (2026-12-09).

## Context

A review of the v0.5.1 command line found:

- `--config` was read from anywhere in the arguments, including those meant for the tool:
  `mmate codex --config 'model_reasoning_effort="high"'` failed with exit 78, and `--config` is a
  real Codex flag.
- Positional arguments were read by index and dropped when they started with `--`:
  `mmate mode --session abc claude` set nothing and exited 0; `install --target X claude` installed
  every tool with that target.
- `--target` meant four things, and was ignored by two install targets.
- `install codex`, `shim add codex` and `setup` overlapped; `setup` wrote the shims twice and asked
  nothing before changing Claude Desktop and VS Code.
- Stored keys were spread over `credentials`, `credentials set`, `login` and `logout`.
- `status` ran the whole of `doctor`: about 10 seconds in a release build, every minute from the
  band. `doctor` and `health` failed for tools the user does not have, and `health` printed text
  addressed to a person.
- An unknown command printed the usage and exited 0.

## Decision

- One parser (clap). Global flags go before the command; everything after `claude`, `codex` or
  `copilot` is the tool's. Every command has `--help`; an unknown one exits 2.
- `install` and `uninstall` take targets (`desktop`, `plugin`, `vscode`, `shims`), and each path
  flag belongs to one target. `setup` prints its plan and asks first.
- `auth` holds stored credentials: `list`, `add`, `remove`, `login console`.
- `status` is fast and reports what the last `doctor` found. `doctor` checks the setup;
  `doctor --models` adds a request to each model; `doctor --quiet` replaces `health`.
- `check` checks the models the config points at, says why one fails, and `--all` checks
  everything.
- The router has `start`, `stop` and `restart`; `up` became `start`.
- Help is grouped: Set up, Run, Router, Inspect.
- JSON output keeps its field names (`handle`, `delegates`, `target`, ...) even where the text a
  person reads now says model, route or provider. They are the contract the band and the extension
  read; renaming them would break both for no user-visible gain.

## Consequences

Scripts written for v0.5 break: `up`, `shim`, `credentials`, `login`, `logout`, `health`,
`refresh` and `probe` are gone or moved. The band calls only `status` (`--json`, and the text for
Copy status), `mode`, `opencode on|off|refresh`, `check --json` and `install desktop` (Repair). The
extension runs only `attach`, and reads the settings plan from the router's `/__vscode/plan`, which
computes what `vscode settings` prints.
