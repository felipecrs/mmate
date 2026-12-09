---
title: Subscriptions and keys
description: Use a ChatGPT or Claude sign-in as a credential, store an API key, and let mmate renew the tokens.
sidebar:
  order: 3
---

A provider's `credential` names a key that mmate holds or reads for you. Four kinds exist.

| `credential` | Where it comes from |
|--------------|---------------------|
| `claude-code` | The token of your own `claude auth login`, read each time. |
| `codex` | The ChatGPT sign-in of the Codex CLI, from `~/.codex/auth.json`. |
| `claude-console` | The API key `mmate login` minted at Anthropic Console. |
| any other name | A key you stored with `mmate credentials set --name NAME`. |

An environment variable also works (`apiKeyEnv`), and wins over a stored credential when set.

## ChatGPT, through Codex

Run `codex login`, and the models of your ChatGPT plan are listed as `codex/<model>` with no
config at all. `harnesses.codex.login: false` turns that off. Request bodies go zstd-compressed,
which the backend needs for large conversations. Claude Code on these models answers, runs tools
and hits the prompt cache.

To define the provider yourself:

```jsonc
{ "custom": { "providers": { "chatgpt": {
  "format": "responses",
  "baseUrl": "https://chatgpt.com/backend-api/codex",
  "credential": "codex",
  "headers": { "originator": "codex_cli_rs", "chatgpt-account-id": "${CODEX_ACCOUNT_ID}" },
  "drop": ["max_output_tokens"],
  "sessionBody": "prompt_cache_key",
  "sessionHeaders": ["session-id"],
  "compress": "zstd"
} } } }
```

mmate reads the token from `~/.codex/auth.json` each time, and renews it by running `codex`.
`${CODEX_ACCOUNT_ID}` is the account header's value.

## A Claude plan

`claude-code` reads the token of your own `claude auth login`, sends the OAuth beta and the system
line Anthropic asks of it, and so lets a Claude plan answer for a model you route to it. When the
token has expired, mmate runs `claude -p` once so that Claude Code renews it. opencode's Claude
Agent models use this credential.

```jsonc
{ "custom": { "providers": { "claude": {
  "format": "anthropic",
  "baseUrl": "https://api.anthropic.com",
  "credential": "claude-code"
} } } }
```

## An Anthropic API key

Create a key at [platform.claude.com](https://platform.claude.com) and store it:

```sh
mmate credentials set --name anthropic
```

Paste the key on stdin, or pass `--key`. Then name it in a provider with `"credential":
"anthropic"`. `mmate credentials` lists what is stored (names and organizations, never the keys),
and `mmate logout --name NAME` forgets one.

`mmate login` signs in to Anthropic Console with OAuth and PKCE and stores the API key the Console
mints, as `claude-console`. That key belongs to a workspace of its own: it is for plain API use and
cannot spend the API credits a Claude plan grants. For those, create a key on platform.claude.com
and use `credentials set`.

Stored credentials live in `credentials.json` in [the state folder](/reference/environment/).
