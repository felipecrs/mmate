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
keys) and where each key is kept, and `mmate auth remove NAME` deletes one. They are kept in
[the OS keychain](#keep-keys-in-the-os-keychain) where there is one, else in `credentials.json` in
[the state folder](/reference/environment/#files).

## Keep keys in the OS keychain

This is what mmate does by itself, wherever there is a keychain: Windows Credential Manager, the
macOS Keychain or the Secret Service (GNOME Keyring, KWallet). Keys you store go there, from
`mmate auth`, the dashboard or opencode, and keys already in `credentials.json` move there when the
router starts or the next key is stored. The file keeps their names, never a moved key.

Where there is no keychain (a headless server, a container, CI, WSL without `libsecret-tools`), or
it is locked, keys stay in `credentials.json` and nothing fails. mmate never opens an unlock dialog
on its own. `mmate auth list` says where each key is.

```sh
mmate auth keychain        # says which it is
mmate auth keychain off    # moves the keys back to the file, and keeps them there
mmate auth keychain on     # insists on the keychain: a key it cannot take is an error
```

On Linux it needs `secret-tool` (the `libsecret-tools` package on Debian and Ubuntu, `libsecret`
elsewhere), `dbus-send`, and a Secret Service with an unlocked default keyring. A machine that logs
you in without your password usually has a locked one, so its keys stay in the file. For servers and
CI, `auth.env` needs none of this.

A key that has moved is only in that keychain, on that computer. Where it cannot be read (a session
over SSH, a locked keyring, a state folder copied to another computer), a request that needs it
fails with the reason, and mmate does not look for it in the file. If you work that way, run
`mmate auth keychain off`. What the keychain does and does not protect is in the
[security model](/concepts/security/#what-it-keeps).

Replace or forget such a key while the keyring is locked and its old entry stays in the keyring:
mmate says so, and deletes it at a later key change once the keyring is unlocked.

A router started over SSH on Windows or macOS also serves your desktop sessions until it stops, and
cannot read moved keys for them either. Run `mmate restart` on the desktop, or
`mmate auth keychain off` there.

Version 0.19.0 had the keychain as an option and did not record `off`: if you turned it off there,
run `mmate auth keychain off` again. Run it before going back to a version older than 0.19.0, which
cannot read a moved key.

## ChatGPT, through Codex

Run `codex login`, and the models of your ChatGPT plan are listed as `codex/<model>` with no
config at all. `"sources": { "codex": false }` turns that off. Request bodies are sent
zstd-compressed, which the backend needs for long conversations. Claude Code on these models
answers, runs tools and hits the prompt cache. A running router picks up a new sign-in and a changed
model list by itself. If your config names a `codex/` model that is gone (you signed out, or your
plan dropped it), the router keeps what it had and says so in its log.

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
only a project pins is not used, also in a shell with `mise activate`. A renewal is a request on your
plan, so one runs at a time, it is stopped after a minute, and after one that renews nothing mmate
waits a minute before the next.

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
