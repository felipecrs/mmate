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
while the previous config keeps serving. `listen.host`, `listen.port` and `auditLog` are read when the router starts.

## Example

```jsonc
{
  "$schema": "https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json",
  "defaultModel": "big",
  "providers": {
    "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } }
  },
  "models": {
    "big": { "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5", "context": 200000, "fallback": ["fast"] },
    "fast": { "provider": "openrouter", "id": "qwen/qwen3-coder" }
  },
  "sources": { "opencode": true, "codex": false },
  "harnesses": {
    "claude": { "models": { "claude-opus-5-6": "big", "haiku": "fast" } },
    "vscode": { "roles": { "completions": "fast" } }
  }
}
```

## Top level

| Key | Meaning |
|-----|---------|
| `defaultModel` | The model every harness starts on when it is given none; a harness's own `model` wins. Default: the first of your models, a large one before a small one, else the first model of any source. |
| `providers` | Your providers, by name. |
| `models` | Changes to models and models of your own, by name. A key that is the name of a model (`provider/openrouter/z-ai/glm-5`) changes the fields it sets; any other key is a model of yours under that name and needs a `provider` and an `id`. A key that gives both replaces the model it names. |
| `sources` | Where other models come from: `opencode` and `codex`. |
| `harnesses` | What each harness adds on top of the shared models: `claude`, `codex`, `copilot`, `agy`, `vscode`. |
| `profiles` | Named ways to open Claude Code on one of your models, with [`mmate run`](/harnesses/claude-code/#profiles). |
| `antigravitySubagent` | `true` lets your harnesses [hand a task to Antigravity CLI](/guides/antigravity-subagent/). Default `false`. |
| `listen` | `host` and `port` of the router. Default `127.0.0.1:8789`. `host` must be a loopback address. A fixed port, because the first session starts the router and later ones find it there. `allowedHosts` lists [more names the router answers to](/concepts/security/#what-it-listens-on), such as `["host.docker.internal"]`: bare names or addresses, on any port. Empty by default. |
| `auditLog` | The path of the audit log (JSON lines, one per model request). Default `audit.jsonl` in the state folder; `""` turns it off. |
| `cooldownSeconds` | How long later requests skip a model that just failed and go to [its fallback](/guides/fallback/#a-model-that-just-failed-is-skipped). Default 60; `0` turns it off. |

## `providers.<name>`

<!-- generated: Provider auth -->
| Key | Meaning |
|-----|---------|
| `api` | The API the provider speaks. |
| `baseUrl` | Messages API: the host root (`https://api.anthropic.com`). Gemini: the root with the version (`https://generativelanguage.googleapis.com/v1beta`). The others: the root the OpenAI SDKs take (`https://api.openai.com/v1`). A query on it (Azure's `?api-version=`) is kept, after the endpoint. |
| `auth.env` | Environment variable holding the key, read from the router's environment: a router that Claude Desktop or an editor started does not see your shell's variables. Prefer `credential`. |
| `auth.credential` | Name of a key stored with `mmate auth add NAME`, kept in mmate's state folder or the OS keychain. |
| `auth.header` | Header carrying the key: `x-api-key` for the Messages API, `x-goog-api-key` for Gemini, `authorization` (as a bearer token) for the others and for the `claude-code` login. |
| `headers` | Extra request headers. A string is sent as is (`${VAR}` is replaced from the environment). `null` drops the header from the request instead (for a gateway that rejects one the client sends). An object edits the comma-separated list in the header the client sent, with no need to list it in `forwardHeaders`, for example `{ "remove": ["oauth-*"] }` on `anthropic-beta`. |
| `forwardHeaders` | Headers of the client's request passed on to this provider. Nothing else of the client's is, and never its credentials (`authorization`, `x-api-key`, `x-goog-api-key`, `cookie`). |
| `sessionHeaders` | Headers that carry the session's id (Claude Code's `x-claude-code-session-id`) to the provider, for gateways that keep one conversation on one backend so its prompt cache hits. |
| `sessionBody` | Field of the request body set to the session's id (`prompt_cache_key`, for providers that cache by a key). |
| `initiatorHeader` | Header that says who started the request, for providers that bill by it (GitHub Copilot's `x-initiator`): `agent` when the last message is not the user's own words (a tool result), else `user`. |
| `visionHeader` | Header set to `true` on a request that carries an image (Copilot's `Copilot-Vision-Request`). |
| `compress` | Compress request bodies (`"zstd"`). The ChatGPT backend refuses large bodies uncompressed. |
| `systemPrefix` | Messages API: text the first system block must start with. A subscription token (OAuth) is only accepted for requests that say they come from Claude Code; a request that already starts with it is left as it is. |
| `countTokens` | How Claude Code's token counts are answered. |
| `drop` | Request fields never sent to this provider. |
| `body` | Merged over every request body for this provider (provider quirks). |
| `replace` | Text replaced in every string of the request body, after the rest is prepared. |
| `instructions` | Text added at the end of the system prompt of a request that carries tools, for models that need telling how to work with a harness's tools. A model's own `instructions` replaces it; an empty one turns it off for that model. Not added to what Codex sends a `responses` provider, nor to a request that sets `tool_choice` to `none`. |
| `timeoutSeconds` | Seconds to wait for the provider's reply to start: its headers, and for a request translated to another API its first token too, or the whole reply when it is not streamed (OpenRouter answers at once and sends only comments while it waits for a host). After that the request ends as a 504, which a model's `fallback` treats as a failure. An error's body has this long to arrive too, after which the error goes on without it. A model that thinks for minutes before it streams anything needs more. |
| `cacheControl` | Pass Anthropic's `cache_control` markers on to the provider, as content parts of the chat API (OpenRouter takes them for Anthropic and Gemini models). Without it they are left out. |
| `discover` | Ask the provider which models it has (`GET <baseUrl>/models`), at `mmate refresh` and every few hours. `false` for a provider with no such endpoint: list its models in `models`. |
| `models` | Models of this provider by upstream id, as `provider/<provider>/<id>`. They add to the discovered ones, and what they set wins over what discovery found. |
<!-- /generated -->

## `models.<name>`

The name is yours, with no prefix. A name that is the handle of an existing model changes it; any
other name is a new model and needs `provider` and `id`.

<!-- generated: ModelInput -->
| Key | Meaning |
|-----|---------|
| `provider` | Key of an entry in `providers`. With `id`, this entry is a model of its own. |
| `id` | The upstream id: the provider's own name for the model. |
| `name` | What harnesses show for the model. Default: the last part of the upstream id. |
| `family` | The well-known model this one answers as, which Copilot and VS Code tune their prompts and tools for (`claude-sonnet-4.6`, `gpt-5.4`). Default: derived from the upstream id. |
| `context` | Context window in tokens. The shim hands it to Claude Code. Default: what the provider's model list says, else 128000 (shown as assumed by `mmate check`). |
| `maxOutput` | The largest `max_tokens` the provider accepts: bigger requests are lowered to it. |
| `vision` | `false` replaces images with a text note instead of failing. |
| `imageModel` | The model that takes over a request whose current turn carries an image, when this one has `vision: false`. Without it the image is replaced by a text note. |
| `fallback` | Models to try, in order, when this one answers 429 (rate limited), 402 (out of quota) or a 5xx, or cannot be reached: the request goes on to the next one and the session carries on. |
| `reasoning` |  |
| `maxTokensParam` | Name of the output limit field, when it is not `max_tokens` (for example `max_completion_tokens`). |
| `drop` | Replaces the provider's `drop` for this model. |
| `body` | Merged over the provider's `body`. |
| `instructions` | Replaces the provider's `instructions` for this model; empty turns them off. |
| `timeoutSeconds` | Replaces the provider's `timeoutSeconds` for this model: a small model with a `fallback` wants a faster switch-over than a large patient one on the same provider. |
<!-- /generated -->

## `profiles.<name>`

`mmate run <name>` opens Claude Code on the profile's model. A name is lowercase letters, digits, `-` and `_`
([Profiles](/harnesses/claude-code/#profiles)).

<!-- generated: Profile -->
| Key | Meaning |
|-----|---------|
| `model` | The model that answers the session: the one it starts on, and every Claude model Claude Code asks for on its own (subagents, background requests, web search). Your own model names stay as asked. |
| `args` | Arguments for Claude Code, put before yours. |
| `models` | Exceptions: a Claude Code alias (`haiku`, `sonnet`, `opus`, `fable`) or a Claude model id, mapped to the model that answers for it in this profile instead of `model`. |
<!-- /generated -->

## `sources`

| Key | Meaning |
|-----|---------|
| `opencode` | `true` adds opencode's models as `opencode/<provider>/<model>`. `{ "command": "/path/to/opencode" }` also turns it on, for an opencode that is not on the `PATH`. Default `false`. [opencode's models](/models/opencode/). |
| `codex` | The models of your Codex login as `codex/<model>`, when `codex login` has run. Default `true`. |

## `harnesses`

| Key | Meaning |
|-----|---------|
| `claude.model` | The model `mmate claude` starts on when you pass no `--model`. Default: Claude Code's own. |
| `claude.models` | A Claude alias (`haiku`, `sonnet`, `opus`, `fable`) or a Claude model id, mapped to the model that answers for it. [Choose a model](/harnesses/claude-code/#choose-a-model). |
| `claude.autoMode` | The model that answers Auto mode's check, or `{ "model", "rules", "timeoutSeconds" }`. [Auto mode](/guides/auto-mode/). |
| `claude.claimCheck` | A model that checks each turn's final reply against what the agent ran, in the same forms as `autoMode`. Off by default. [Claim check](/guides/claim-check/). |
| `claude.onUsageLimit` | The model that answers for Claude's models while your plan's usage limit is reached. [Carry on at Claude's usage limit](/guides/usage-limit/). |
| `claude.native` | The Claude models the aliases mean in `native` mode. Defaults `claude-haiku-5-5`, `claude-sonnet-5-6`, `claude-opus-5-6`, `claude-fable-5-2`. |
| `claude.stuck` | `{ "model", "after", "turns" }`: ask a stronger model while a command keeps failing. [A stronger model](/guides/stuck/). |
| `claude.fallbackToNative` | `true` answers a failed alias request from Claude instead. Spends your Claude subscription unasked. |
| `claude.anthropic` | Where requests for Claude models go, with your own login. Default `https://api.anthropic.com`. |
| `claude.breakaway` | Windows, Claude Desktop from the Microsoft Store: `true` (default) starts Claude Code outside the package's private copy of AppData, so it and its tools stop leaking kernel memory when they open a path through a link there (measured with a stand-in Claude Code; Desktop's own processes still leak). [Windows](/harnesses/claude-code/#windows-claude-desktop-from-the-microsoft-store). |
| `codex.model` | The model Codex starts on when you pass no `-m`. |
| `codex.models` | A model name Codex asks for on its own, mapped to the model that answers for it. |
| `codex.fallbackToNative` | `true` answers from Codex's own login when the model behind a name in `codex.models` fails. Spends your ChatGPT plan, or your OpenAI API key, unasked. [When your model fails](/harnesses/codex/#when-your-model-fails). |
| `copilot.model` | The model Copilot CLI starts on when you pass no `--model`. |
| `copilot.family` | The family Copilot configures its agent for, for every model that sets none of its own. |
| `agy.model` | The model `agy` starts on when you pass no `--model`, and the one that answers for its Gemini models. [Antigravity CLI](/harnesses/antigravity/#choose-a-model). |
| `agy.models` | A model name `agy` asks for on its own, such as `gemini-3.1-flash-lite`, mapped to the model that answers for it. |
| `vscode.roles` | `chat`, `implement`, `explore`, `search`, `execution`, `completions` and `nextEdit`: a model each. A role left out gets mmate's choice. [VS Code](/harnesses/vscode/#roles). |
