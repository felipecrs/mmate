---
title: Credentials and logins
description: Store an API key, use a ChatGPT or Claude login as a credential, and let mmate renew the tokens.
sidebar:
  order: 3
---

A provider's `auth.credential` names a key that mmate keeps or reads for you:

| `credential` | Where it comes from |
|--------------|---------------------|
| any name you choose | A key you stored with `mmate auth add NAME`. |
| `claude-code` | The token of your own `claude auth login`, read each time. |
| `codex` | The ChatGPT login of the Codex CLI, from `~/.codex/auth.json`, read each time. |
| `claude-console` | The API key `mmate auth login console` had Anthropic Console create. |
| `opencode:<provider>` | A key copied from opencode while `sources.opencode` is on. |

`auth.env` names an environment variable instead. It is read from the router's environment, and wins
over a stored credential while it is set.

## Store an API key

In [the dashboard](/guides/dashboard/#providers-and-keys), `s` on the **Providers** tab. Or:

```sh
mmate auth add openrouter
```

It reads the key from your terminal, or from `--key`. Then name it in a provider with
`"auth": { "credential": "openrouter" }`. `mmate auth list` shows what is stored (names, never the
keys) and where each key is kept, and `mmate auth remove NAME` deletes one. They live in
`credentials.json` in [the state folder](/reference/environment/#files), unless you move them to the
keychain.

## Keep keys in the OS keychain

```sh
mmate auth keychain on
```

It moves every stored key out of `credentials.json` into Windows Credential Manager, the macOS
Keychain or the Secret Service (GNOME Keyring, KWallet), and keys you store after that go there
too: from `mmate auth`, the dashboard or opencode. `mmate auth keychain off` moves them back,
and `mmate auth keychain` says which it is. `credentials.json` keeps the names, never a moved key.

Restart a running router after an upgrade, before `on`: an older mmate finds no key once one has
moved. Run `off` before going back to an older version.

On Linux it needs `secret-tool` (the `libsecret-tools` package on Debian and Ubuntu, `libsecret`
elsewhere) and a running Secret Service. A headless server or a plain WSL has no Secret Service:
`on` says so and leaves the keys in the file. For servers and CI, `auth.env` needs neither.

If the keychain cannot be read later (a locked keyring, an SSH session), requests that need the key
fail with the reason. mmate does not fall back to the file. What the keychain does and does not
protect is in the [security model](/concepts/security/#what-it-keeps).

## ChatGPT, through Codex

Run `codex login`, and the models of your ChatGPT plan are listed as `codex/<model>` with no
config at all. `"sources": { "codex": false }` turns that off. Request bodies are sent
zstd-compressed, which the backend needs for long conversations. Claude Code on these models
answers, runs tools and hits the prompt cache.

To define the provider yourself:

```jsonc
{
  "providers": {
    "chatgpt": {
      "api": "responses",
      "baseUrl": "https://chatgpt.com/backend-api/codex",
      "auth": { "credential": "codex" },
      "headers": { "originator": "codex_cli_rs", "chatgpt-account-id": "${CODEX_ACCOUNT_ID}" },
      "drop": ["max_output_tokens"],
      "sessionBody": "prompt_cache_key",
      "sessionHeaders": ["session-id"],
      "compress": "zstd"
    }
  }
}
```

mmate reads the token from `~/.codex/auth.json` each time, and renews it by running `codex`.
`${CODEX_ACCOUNT_ID}` is the account header's value.

## A Claude plan

`claude-code` reads the token of your own `claude auth login`. On a `messages` provider, mmate
sends what Anthropic asks of that token (a bearer header, the API version, the OAuth beta and the
Claude Code system line), so a Claude plan can answer for a model you route to it. What you set
yourself in `auth.header`, `headers` or `systemPrefix` wins. When the token has expired, mmate runs
`claude -p` once so that Claude Code renews it. opencode's Claude Agent models use this credential.

mmate looks up and runs `claude` and `codex` for a renewal from your home folder, so a version that
only a project pins is not used. The exception is a shell that already put it on your `PATH`, as
`mise activate` does.

```jsonc
{
  "providers": {
    "claude": { "api": "messages", "baseUrl": "https://api.anthropic.com", "auth": { "credential": "claude-code" } }
  }
}
```

## An Anthropic API key

Create a key at [platform.claude.com](https://platform.claude.com) and store it with
`mmate auth add anthropic`.

`mmate auth login console` signs in to Anthropic Console in the browser and stores the API key the
Console creates, as `claude-console` (`--name` chooses another name). That key belongs to a
workspace of its own: it is for plain API use and cannot spend the API credits a Claude plan grants.
