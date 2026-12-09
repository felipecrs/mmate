# ADR 0005: Depend only on releases at least three days old

Status: accepted (2026-12-09). From [#2](https://github.com/felipecrs/mmate/issues/2).

## Context

A lockfile with a release published an hour ago does not build behind a supply-chain proxy that
hides releases younger than a day or so, and a fresh release is also the riskiest to take: it has
had the least time for anyone to notice a problem.

## Decision

Take the newest release that has been out for at least three days:

- Cargo: `mise run fresh` lists locked crates younger than that and the newest compatible release
  that is old enough, and `mise run fresh -- --fix` steps them back.
- The extension: `vscode/bunfig.toml` sets `minimumReleaseAge` to three days, which `bun install` and
  `bun update` keep to.
- The docs site: `site/pnpm-workspace.yaml` sets `minimumReleaseAge: 4320` (minutes).
- A crate pinned by its parent (axum pins `matchit`, `digest` pins `generic-array`) is left alone.

## Consequences

- The newest release of a dependency arrives three days later than it could.
- The `update-dependencies` skill says how, for people and for agents.
