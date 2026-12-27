# Security

## Reporting a vulnerability

Report it privately through
[GitHub's security advisories](https://github.com/felipecrs/mmate/security/advisories/new). Do not
open a public issue for it. Include the version (`mmate --version`), what you did and what happened.

## Verifying a download

Each release archive has a build-provenance attestation from this repository's release workflow:

```sh
gh attestation verify mmate-x86_64-unknown-linux-gnu.tar.gz -R felipecrs/mmate
```

mise checks the signature itself. `SHA256SUMS` in the release holds the digests.

## Security model

mmate is a router on your machine between your coding harnesses and your models, so it sees every
prompt and every key it forwards. In short:

- The router listens on a loopback address only, and refuses any other.
- A key goes to the provider it belongs to and nowhere else. A harness's own credentials are never
  passed on to a provider.
- Keys you store with the dashboard or `mmate auth add`, and opencode's keys while its models are on,
  are kept in the OS keychain. Where there is none, or after `mmate auth keychain off`, they are in
  plain text in `credentials.json`, a file only you can read. The dashboard draws a key
  only as dots and never puts one on a command line. Claude and Codex login tokens are read
  from those harnesses' own files each time.
- If mmate cannot start, a harness set up for it stops with the reason instead of running Claude Code
  on your subscription.
- The audit log never holds the conversation. Debug dumps do, and exist only after
  `mmate debug on`.

The [security model page](https://mmate.felipecrs.com/concepts/security/) has the details: what
each provider receives, where each file is, the shim in Claude Desktop and the VS Code extension.
