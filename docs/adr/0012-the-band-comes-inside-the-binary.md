# ADR 0012: The band comes inside the binary

Status: accepted (2026-12-10).

## Context

The band (the Claude Code plugin) was installed from a marketplace: GitHub's `felipecrs/mmate`, or
the checkout when a marketplace of that name was already declared. Two problems:

- **Slow.** A marketplace whose plugin source is `./` is copied whole into
  `~/.claude/plugins/cache/mmate/mmate/<version>` for every new version. From the owner's checkout
  that was 35,583 files, 522 MB (`site/node_modules` 331 MB, `vscode/node_modules` 156 MB), and
  `mmate install` waited about 30 seconds on `claude plugin update`. Eight versions, one per commit,
  sat in the cache.
- **Drift.** The band installed from GitHub was whatever `master` held, not the band that the
  installed `mmate` was built and tested with.

## Decision

`mmate install plugin` writes the six files of the band, which are compiled into the binary, to
`<state folder>/band` and installs from that folder (`claude plugin install mmate --marketplace
<folder>`). `plugin.json` gets `version` = the binary's version plus a short hash of the files, so
Claude Code sees a changed band as an update. A marketplace named `mmate` declared from another
source is removed first (Claude Code refuses a second source for a name).

## Evidence

Claude Code 2.1.x, an isolated `CLAUDE_CONFIG_DIR`:

- `plugin install --marketplace <other folder>` over a declared `mmate` marketplace fails with
  "already added from a different source"; `plugin marketplace remove mmate` then lets it through.
- A folder marketplace is read in place ("Read from: <folder>"), and `plugin update` reports
  "updated from X to Y" when `version` in `plugin.json` changes. Without a version it reports
  "unknown".
- Installing the embedded band over a checkout-declared marketplace took 3.2 s, and 1.5 s when
  nothing changed. Claude Code does not take a zip: a marketplace source is a path, a git or https
  URL, or `owner/repo`.

`mmate install plugin --from DIR` still installs from a checkout, for working on the band.
Installing by hand (`/plugin install mmate --marketplace felipecrs/mmate`) still works and follows
`master`.
