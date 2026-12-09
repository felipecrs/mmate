# Packaging

How mmate reaches a package manager. The install page lists only the ways that work today.

## packslip (mise)

Every release has `packslip.sigstore.json`: a manifest of the archives (digest, platform, executable)
signed keylessly with the release workflow's identity, which mise's packslip backend checks against
this repository before it installs anything. Each archive also has a build-provenance attestation:

```sh
gh attestation verify mmate-x86_64-unknown-linux-gnu.tar.gz -R felipecrs/mmate
```

mise remembers the signer, which is `.github/workflows/ci.yaml`, and that every archive links
provenance. Renaming that file, signing from another workflow or setting `attest: false` makes mise
refuse the next release for every existing user
([packslip.dev](https://packslip.dev/docs/trust/#no-downgrade-and-approvals)).

## Homebrew

`homebrew/mmate.rb.in` is the formula for the tap `felipecrs/tap` (the repository
[felipecrs/tap](https://github.com/felipecrs/tap), shared with ssoxy). The `homebrew-tap` job of
`.github/workflows/ci.yaml` fills in each release's version and SHA-256s from `SHA256SUMS` and pushes
the result to `Formula/mmate.rb` in the tap, with a deploy key that can write to that one
repository. The job runs only while the repository variable `HOMEBREW_TAP` is `true`.

Setup, already done:

1. The deploy key `mmate release workflow` on `felipecrs/tap`, with write access. Its private half
   is the secret `HOMEBREW_TAP_DEPLOY_KEY` of the environment `homebrew-tap` in this repository,
   which accepts only release tags. To rotate it, generate a new key pair (`ssh-keygen -t ed25519`),
   replace the deploy key and the secret, and delete the old key.
2. The repository variable `HOMEBREW_TAP` set to `true`.

The tap is not named `homebrew-tap`, so Homebrew can't find it on its own: users give the URL once.
The install page has the commands.
