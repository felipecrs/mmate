---
name: update-dependencies
description: Update mmate's dependencies (Cargo, the extension's bun packages, the docs site's pnpm packages, GitHub Actions) to the newest versions that are at least a few days old. Use for "update everything", a dependency bump, or when a build fails behind a registry proxy because a locked release is too new.
---

# Updating dependencies

Take the newest release **that has been out for at least 3 days**, never the newest one. Supply chain proxies (some networks, some teams on purpose) hide releases younger than a day or so, so a lockfile with a fresh release does not build behind them (issue #2), and a fresh release is also the riskiest to take.

## Cargo

1. `cargo update` (compatible versions), and raise a requirement in `Cargo.toml` only to a release that is old enough.
2. `mise run fresh` lists every locked crate younger than 3 days and the newest compatible release that is old enough. `mise run fresh -- --fix` steps them back with `cargo update -p <crate>@<version> --precise <older>`; then lower any `Cargo.toml` requirement that is now above the locked version.
3. `cargo build && cargo clippy --all-targets -- -D warnings && cargo test`.

A crate that `cargo update -v` reports as unchanged "behind latest" is pinned by its parent (axum pins `matchit`, `digest` pins `generic-array`): leave it.

## The extension (`vscode/`)

`vscode/bunfig.toml` sets `minimumReleaseAge` to 3 days, which `bun install` and `bun update` both keep to. To bump: `bun update --latest` inside `vscode/`. To re-resolve the whole lockfile (after tightening the age): delete `bun.lock` and `node_modules`, then `bun install`. Then `bun run typecheck && bun run test`, and `bun run test:e2e` with `VSCODE_TEST_EXECUTABLE` pointing at an installed VS Code.

## The docs site (`site/`)

`site/pnpm-workspace.yaml` sets `minimumReleaseAge` to 3 days (in minutes), which `pnpm install` and `pnpm update` keep to. To bump: `pnpm update --latest` inside `site/` (through `mise x node pnpm -- pnpm ...` when the shim has no version set), then `pnpm build`, which fails on a broken link.

## GitHub Actions and tools

Check the age of the release before moving a major version: `gh api repos/<owner>/<repo>/releases/latest --jq '.tag_name + " " + .published_at'`. `mise.toml` pins `rust` to a minor and `mr-boxington` exactly.
