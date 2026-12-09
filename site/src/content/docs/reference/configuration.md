---
title: Configuration
description: Every key of mmate's config file, with the JSON schema for editor completion.
sidebar:
  order: 1
---

The config is `config.jsonc`, in [your config folder](/reference/environment/#files). It allows
comments and trailing commas. Override the path with `--config` or `MMATE_CONFIG`.

For completion and checking in your editor, add the schema:

```jsonc
{ "$schema": "https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json" }
```

An unknown key is refused with its name. There is no migration from older formats. Edits are picked
up within a couple of seconds, and a file that does not parse is ignored while the previous config
keeps serving. `listen` and `auditLog` are read once, at start.

## Top level

| Key | Meaning |
|-----|---------|
| `custom` | Your own `providers` and `models`. Handles are `custom/<name>`. [Custom models](/models/custom/). |
| `opencode` | `{}` turns on opencode's models as `oc/<provider>/<model>`. `command` names the executable when it is not on the `PATH`. [opencode's models](/models/opencode/). |
| `harnesses` | What each tool adds on top of the shared models: `claude`, `codex`, `copilot`, `vscode`. |
| `listen` | `host` and `port` of the router. Default `127.0.0.1:8789`. A fixed port, not 0, because the first session starts the router and later ones reuse it. |
| `auditLog` | JSON lines, one per model request. An empty string turns it off. |

## `custom.providers.<name>`

| Key | Meaning |
|-----|---------|
| `format` | `anthropic` (`<baseUrl>/v1/messages`), `openai` (`<baseUrl>/chat/completions`, translated) or `responses` (`<baseUrl>/responses`, always streamed, translated). |
| `baseUrl` | Anthropic format: the host root (`https://api.anthropic.com`). OpenAI format: the root the SDKs take (`https://api.openai.com/v1`). |
| `apiKeyEnv`, `credential`, `authHeader` | The environment variable with the key, or the name of a stored credential (the variable wins when set), and the header carrying it (`x-api-key` for `anthropic`, `authorization` as a bearer token for `openai`). |
| `headers` | Extra headers. A string is sent as is (`${VAR}` comes from the environment). `null` drops that header from the request. An object edits the client's comma-separated list: `{ "remove": ["oauth-*"], "add": ["some-beta"] }`. |
| `forwardHeaders` | Headers of the client's request passed on to this provider. Nothing else of the client's is, and never its credentials. Default `["content-type"]`. |
| `sessionHeaders`, `sessionBody` | Header names that carry the session's id, and the body field (`prompt_cache_key`) set to it. |
| `initiatorHeader`, `visionHeader` | Headers that say who started the request (GitHub Copilot's `x-initiator`) and that it carries an image (`Copilot-Vision-Request`). |
| `compress` | `"zstd"` compresses request bodies. The ChatGPT backend refuses large ones uncompressed. |
| `systemPrefix` | Anthropic format: text the first system block must start with. A Claude subscription token is only accepted for requests that say they come from Claude Code. |
| `countTokens` | `auto` asks the provider and estimates when it fails, `estimate` never asks, `forward` relays. `openai` providers always estimate. |
| `drop`, `body` | Request fields never sent (default `safeguards` and `metadata`) and a JSON merged over every body. |
| `replace` | Text replaced in every string of the request body, after the rest is prepared. |

## `custom.models.<name>`

| Key | Meaning |
|-----|---------|
| `provider`, `id` | Where it lives, and the id the provider knows. |
| `name`, `context` | Display name, and the context window in tokens. |
| `maxOutput`, `maxTokensParam` | The largest `max_tokens` the provider accepts (requests are lowered to it), and the field's name when it differs. |
| `vision` | `false` replaces images with a text note. |
| `imageModel` | With `vision: false`: the handle of a model that answers a request whose latest message carries an image. |
| `fallback` | Models to try, in order, after a 429, a 402, a 5xx or a connection failure. [Fallback models](/guides/fallback/). |
| `reasoning` | `levels`, `map`, `off`, `param`. [Reasoning effort](/guides/reasoning-effort/). |
| `drop`, `body` | Replace the provider's `drop`, merge over its `body`. |

## `harnesses`

| Key | Meaning |
|-----|---------|
| `claude.delegate` | Which model Claude Code's `haiku`, `sonnet` and `opus` run. |
| `claude.picker` | Claude ids that Desktop's picker lists, mapped to the model they run. |
| `claude.classifier` | The model that answers Auto mode's check. [Auto mode](/guides/auto-mode/). |
| `claude.native` | The Claude ids the aliases mean in `claude` mode. Defaults `claude-haiku-5-5`, `claude-sonnet-5-5`, `claude-opus-5-5`. |
| `claude.fallbackToClaude` | `true` answers a failed delegate request from Claude instead. Spends your Claude subscription unasked. |
| `claude.anthropic` | Where requests for models that are not configured go, with the client's own login. |
| `codex.model`, `codex.login` | The model Codex starts on, and whether to list the Codex login's models. |
| `copilot.model`, `copilot.modelId` | The model Copilot CLI starts on, and the well-known model it configures its agent for. |
| `vscode.completion` | The model for inline completions. |
| `vscode.roles` | `ask`, `implement`, `explore`, `search`, `execution` and `nes`: a handle each. A role left out gets mmate's pick by model size. |

## Example

```jsonc
{
  "$schema": "https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json",
  "opencode": {},
  "custom": {
    "providers": { "openrouter": { "format": "openai", "baseUrl": "https://openrouter.ai/api/v1", "apiKeyEnv": "OPENROUTER_API_KEY" } },
    "models": {
      "big": { "provider": "openrouter", "id": "z-ai/glm-5", "context": 200000, "fallback": ["oc/anthropic/claude-sonnet-4-6"] },
      "fast": { "provider": "openrouter", "id": "qwen/qwen3-coder" }
    }
  },
  "harnesses": {
    "claude": { "delegate": { "haiku": "fast", "sonnet": "big" } },
    "codex": { "model": "big" },
    "vscode": { "completion": "fast" }
  }
}
```
