---
name: release
description: Cut a new mmate release - pick the version, write release notes that tell users what they have to do, tag, push and check what was published. Use when asked to release, ship, publish or tag a new version of mmate.
---

# Releasing mmate

Pushing an annotated `vX.Y.Z` tag releases it. The tag's message is the release's notes, so write them for the person
upgrading. CI fails the release when the message has no "What you need to do".

## 1. Pick the version

```sh
git fetch origin --tags
git describe --tags --abbrev=0 origin/master   # the last release
git log --oneline vLAST..origin/master
gh run list --workflow ci.yaml --branch master --limit 1   # must have passed
```

Before 1.0: a new feature or anything that breaks raises the minor, fixes alone raise the patch.

## 2. Find what a user has to do

Read each merged pull request (`gh pr view N`) and the diff since the last release. Upgrading the program alone is not
enough when one of these changed:

| Changed | The user has to |
|---|---|
| A config key removed or renamed (`schema/`, `src/config.rs`): an unknown key is refused | edit `config.jsonc`: show before and after |
| A command, flag or environment variable (`src/main.rs`) | change their scripts: show both |
| How a session is launched (`src/harness/claude/`, `src/launch.rs`, `src/mode.rs`, `src/outside.rs`) or a new or changed config key: Claude Desktop's shim is a copy of the program, and an old copy refuses a key it does not know | `mmate install desktop`, then start a new session |
| The band (`hooks/`, `.claude-plugin/`) | `mmate install plugin` |
| The VS Code extension (`vscode/`, `wasm/`, and what `wasm/` builds from `src/`: config, translation, prompts) | `mmate install vscode`, then reload the window |
| The PATH shims or the recorded path (`src/launch.rs`) | `mmate install shims`, only for those who use the shims: it adds them otherwise |
| Settings `install` writes into a harness | `mmate install <target>` |
| The macOS app identity (ADR 0029) | grant the permission again |

A running router replaces itself when the program changes: nothing to do. `mmate install` with no target installs
every target, so name the ones that matter.

## 3. Write the notes

In a file outside the repository:

```markdown
## What you need to do

Nothing: upgrade and carry on.

## New

- ...

## Fixed

- ...
```

- "What you need to do" comes first. With steps, number them, give the exact command, and say who it applies to ("If
  you use Claude Desktop: ..."). Say what happens to someone who skips a step. Anything that breaks goes here.
- One line per change a user can notice, in their words, a handful in all. No pull request lists, code names,
  refactors, tests or CI. Leave out an empty section.
- Leave out how to upgrade and the link to the full changes: CI adds them.
- No package manager tips or troubleshooting, such as mise's waiting period or a pinned version.

Show the notes and wait for an OK, unless you were asked to release without asking.

## 4. Tag and push

`--cleanup=verbatim` keeps the headings: git's default drops every line that starts with `#`.

```sh
git tag -a vX.Y.Z -F notes.md --cleanup=verbatim origin/master
git tag -l vX.Y.Z --format='%(contents)'   # read it back
git push origin vX.Y.Z
```

## 5. Check what was published

```sh
gh run watch "$(gh run list --workflow ci.yaml --branch vX.Y.Z --limit 1 --json databaseId --jq '.[0].databaseId')" --exit-status
gh release view vX.Y.Z
```

The release holds six archives, `mmate.vsix`, `SHA256SUMS` and `packslip.sigstore.json`, and the `homebrew-tap` job
pushed the formula. When the run fails before the release exists, fix it, delete the tag (`git push origin :vX.Y.Z`
and `git tag -d vX.Y.Z`) and tag again. When a job fails after it exists (the tap), `gh run rerun ID --failed`. Never
move the tag of a published release: release the next version.
