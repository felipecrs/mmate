---
title: Configuration
description: Every key of mmate's config file, with the JSON schema for editor completion.
sidebar:
  order: 1
---

The config is `config.jsonc`: `~/.config/mmate/config.jsonc`, in your home folder on Windows too. It allows comments and trailing commas. `--config` or
`MMATE_CONFIG` names another file.

For completion and checking in your editor, add the schema:

```jsonc
{ "$schema": "https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json" }
```

mmate checks the whole file when it loads it. An unknown key is refused, and so is a setting that
names a model that does not exist; the error gives the file and the key path, such as
`harnesses.vscode.roles.nextEdit: no model "gone"; see 'mmate models'`. There is no migration from older
versions. Edits are picked up within a couple of seconds, and a file that does not load is ignored
while the previous config keeps serving. `listen` and `auditLog` are read when the router starts.

## Example

```jsonc
{
  "$schema": "https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json",
  "defaultModel": "custom/big",
  "providers": {
    "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } }
  },
  "models": {
    "big": { "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5", "context": 200000, "fallback": ["custom/fast"] },
    "fast": { "provider": "openrouter", "id": "qwen/qwen3-coder" }
  },
  "sources": { "opencode": true, "codex": false },
  "harnesses": {
    "claude": { "models": { "claude-opus-5-5": "custom/big", "haiku": "custom/fast" } },
    "vscode": { "roles": { "completions": "custom/fast" } }
  }
}
```

## Top level

| Key | Meaning |
|-----|---------|
| `defaultModel` | The model every harness starts on when it is given none; a harness's own `model` wins. Default: the first of your models, a large one before a small one, else the first model of any source. |
| `providers` | Your providers, by name. |
| `models` | Your models, by short name: `big` is the model `custom/big`. |
| `sources` | Where other models come from: `opencode` and `codex`. |
| `tools` | What each harness adds on top of the shared models: `claude`, `codex`, `copilot`, `vscode`. |
| `listen` | `host` and `port` of the router. Default `127.0.0.1:8789`. `host` must be a loopback address. A fixed port, because the first session starts the router and later ones find it there. |
| `auditLog` | The path of the audit log (JSON lines, one per model request). Default `audit.jsonl` in the state folder; `""` turns it off. |

## `providers.<name>`

| Key | Meaning |
|-----|---------|
| `api` | `messages` (`<baseUrl>/v1/messages`), `chat` (`<baseUrl>/chat/completions`, translated) or `responses` (`<baseUrl>/responses`, always streamed, translated). |
| `baseUrl` | For `messages`: the host root (`https://api.anthropic.com`). For the others: the root the OpenAI SDKs take (`https://api.openai.com/v1`). |
| `auth.credential` | The name of a stored credential ([Credentials and logins](/models/subscriptions/)). |
| `auth.env` | An environment variable of the router's process holding the key. Wins over `credential` while it is set. A router that Claude Desktop or VS Code started does not see your shell's variables. |
| `auth.header` | The header carrying the key. Default `x-api-key` for `messages`, `authorization` (as a bearer token) for the others. |
| `headers` | Extra headers. A string is sent as is (`${VAR}` comes from the environment). `null` drops that header from the request. An object edits the harness's comma-separated list: `{ "remove": ["oauth-*"], "add": ["some-beta"] }`. |
| `forwardHeaders` | Headers of the harness's request passed on to this provider. Nothing else of the harness's is, and never its credentials. Default `["content-type"]`. |
| `sessionHeaders`, `sessionBody` | Header names that carry the session's id, and the body field (`prompt_cache_key`) set to it. |
| `initiatorHeader`, `visionHeader` | Headers that say who started the request (GitHub Copilot's `x-initiator`) and that it carries an image (`Copilot-Vision-Request`). |
| `compress` | `"zstd"` compresses request bodies. The ChatGPT backend refuses large ones uncompressed. |
| `systemPrefix` | For `messages`: text the first system block must start with. A Claude login token is only accepted for requests that say they come from Claude Code. |
| `countTokens` | `auto` asks the provider and counts locally when that fails, `local` never asks, `provider` relays the provider's answer. `chat` and `responses` providers are always counted locally. |
| `drop`, `body` | Request fields never sent (default `safeguards` and `metadata`), and JSON merged over every request body. |
| `replace` | `{ "path", "find", "with" }` entries: text replaced in the strings of the request body, after the rest is prepared. |

## `models.<name>`

The name cannot contain `/`.

| Key | Meaning |
|-----|---------|
| `provider` | The key of an entry in `providers`. |
| `id` | The upstream id: the provider's own name for the model. |
| `name` | What harnesses show: `GLM-5 · custom/big`. Default: the last part of the upstream id. |
| `family` | The well-known model this one answers as, for Copilot and VS Code. Default: derived from the upstream id. |
| `context` | The context window in tokens. |
| `maxOutput`, `maxTokensParam` | The largest `max_tokens` the provider accepts (requests are lowered to it), and the field's name when it is not `max_tokens`. |
| `vision` | `false` replaces images with a text note. Default `true`. |
| `imageModel` | With `vision: false`: the model that answers a request whose latest message carries an image. |
| `fallback` | Models to try, in order, after a 429, a 402, a 5xx or a connection failure. [Fallback models](/guides/fallback/). |
| `reasoning` | `levels`, `map`, `off`, `param`. [Reasoning effort](/guides/reasoning-effort/). |
| `drop`, `body` | Replace the provider's `drop`, merge over its `body`. |

## `sources`

| Key | Meaning |
|-----|---------|
| `opencode` | `true` adds opencode's models as `oc/<provider>/<model>`. `{ "command": "/path/to/opencode" }` also turns it on, for an opencode that is not on the `PATH`. Default `false`. [opencode's models](/models/opencode/). |
| `codex` | The models of your Codex login as `codex/<model>`, when `codex login` has run. Default `true`. |

## `tools`

| Key | Meaning |
|-----|---------|
| `claude.model` | The model `mmate claude` starts on when you pass no `--model`. Default: Claude Code's own. |
| `claude.models` | A Claude alias (`haiku`, `sonnet`, `opus`) or a Claude model id, mapped to the model that answers for it. [Choose a model](/harnesses/claude-code/#choose-a-model). |
| `claude.autoMode` | The model that answers Auto mode's check, or `{ "model", "rules", "timeoutSeconds" }`. [Auto mode](/guides/auto-mode/). |
| `claude.native` | The Claude models the aliases mean on the `claude` route. Defaults `claude-haiku-5-5`, `claude-sonnet-5-5`, `claude-opus-5-5`. |
| `claude.fallbackToClaude` | `true` answers a failed alias request from Claude instead. Spends your Claude subscription unasked. |
| `claude.anthropic` | Where requests for Claude models go, with your own login. Default `https://api.anthropic.com`. |
| `codex.model` | The model Codex starts on when you pass no `-m`. |
| `codex.models` | A model name Codex asks for on its own, mapped to the model that answers for it. |
| `copilot.model` | The model Copilot CLI starts on when you pass no `--model`. |
| `copilot.family` | The family Copilot configures its agent for, for every model that sets none of its own. |
| `vscode.roles` | `chat`, `implement`, `explore`, `search`, `execution`, `completions` and `nextEdit`: a model each. A role left out gets mmate's choice. [VS Code](/harnesses/vscode/#roles). |
