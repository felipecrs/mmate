# ADR 0008: Sign the release with packslip and publish a Homebrew tap

Status: accepted (2026-12-09).

## Context

`mise use -g github:felipecrs/mmate` downloads whatever the release holds. mmate runs with the
user's rights and sees their model keys, so what they install should be checked first. ssoxy had
already solved this, and mmate is built and released the same way.

## Decision

- The release workflow's `packslip` job signs one manifest of the archives (digest, platform,
  executable) keylessly, with the workflow's identity, and attests each archive's build provenance.
  mise's packslip backend verifies the signature against the repository before it installs
  (`mise use -g packslip:github.com/felipecrs/mmate`). Only that job can sign (`id-token: write`)
  and it cannot change the release (`contents: read`); the release job, which can, cannot sign.
  Its actions are pinned to commits, since they handle the files that get signed.
- The release carries `SHA256SUMS` and `packslip.sigstore.json` next to the archives and
  `mmate.vsix`.
- The `homebrew-tap` job fills `packaging/homebrew/mmate.rb.in` with the version and each archive's
  SHA-256 and pushes `Formula/mmate.rb` to `felipecrs/tap`, the tap ssoxy already uses, with a deploy
  key that can write to that one repository. The key is a secret of the `homebrew-tap` environment,
  which accepts only release tags.

## Consequences

- mise remembers the signer, which is `.github/workflows/ci.yaml`. Renaming it, signing from another
  workflow or turning attestation off makes mise refuse the next release for every user.
- Releases before the first signed one can still be installed by the plain commands or the `github:`
  backend, not by packslip.
- The tap is not named `homebrew-tap`, so Homebrew needs its URL once.
