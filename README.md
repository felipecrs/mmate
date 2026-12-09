# mmate

Use models from any Anthropic-compatible or OpenAI-compatible endpoint in your coding harness (today Claude Desktop's Code tab, where everything else keeps using your Claude login). One 1.3 MB Rust binary, no runtime.

```
Desktop -> shim (claude) -> claude.real --ANTHROPIC_BASE_URL--> router (shared, started on demand, 127.0.0.1:8789)
                                                                   |-- model in config -> provider (no client credentials)
                                                                   '-- anything else   -> api.anthropic.com (login untouched)
```

The same binary is the CLI and the shim. The first session starts a shared router (`serve --on-demand`) and later ones reuse it; the router exits when the last session ends, and replacing the binary is picked up within seconds because the running router hands its listening socket to the new copy, so no session restarts. Edits to the config file are picked up within a couple of seconds too (a file that does not parse is ignored and the previous config keeps serving); `listen` and `auditLog` are read once at start. If the config cannot be loaded or the router cannot start, the shim exits 78 with the reason and the fix instead of running Claude Code on your subscription behind your back; `mode off` (or `MMATE_MODE=off`) is the one deliberate bypass. `serve` runs a standalone router in the foreground on the configured `listen` port, for other clients.

## First time

```powershell
mmate setup
```

writes a config if there is none (with opencode's models on when opencode is installed), reads opencode, installs the harnesses and shims it finds, and ends with `mmate doctor`. Run it again any time: it only adds what is missing.

## When a model is rate limited

```jsonc
{
  "custom": {
    "providers": { "p": { "format": "anthropic", "baseUrl": "https://api.anthropic.com", "credential": "claude-code" } },
    "models": {
      "big": { "provider": "p", "id": "claude-opus-4-8", "fallback": ["other", "free"] },
      "other": { "provider": "p", "id": "claude-sonnet-4-6" },
      "free": { "provider": "p", "id": "claude-haiku-4-5" }
    }
  }
}
```

When `big` answers 429 (rate limited), 402 (out of quota) or a 5xx, the same request goes to `other`, then `free`, and the session carries on without a pause. A 400 is the request's fault and is returned as it is. The reply's `x-mmate-model` header names the model that answered; the failed attempts show in `mmate logs`.

## Speed

`mmate status` has a TOK/S column (median tokens per second while the model writes, after the first token), and the band has a speed column with that number and the wait for the first token.

## Start Claude Code or Codex under mmate

```powershell
mmate claude        # Claude Code, its requests going through the router
mmate codex         # Codex, on harnesses.codex.model or the first model
mmate copilot       # GitHub Copilot CLI (its COPILOT_PROVIDER_* variables, as the Anthropic API)
mmate shim add      # so typing `claude`, `codex` or `copilot` does the same: put the printed folder first on PATH, once
```

Codex speaks OpenAI Responses to the router (`/v1/responses`): a Responses provider gets the request as it is, any other model is reached through the Anthropic path and answered in Responses events, thinking included. `MMATE_BYPASS=1 codex ...` runs the real tool without mmate; `mmate mode off` does the same for Claude Code.

A Claude subscription is available as the credential `claude-code`: mmate reads the token of your own `claude auth login` each time (Claude Code renews it) and sends the OAuth beta and the system line Anthropic asks of it. opencode's Claude Agent models use it. When the token has expired, mmate runs `claude -p` once so Claude Code renews it.

The ChatGPT sign-in of the Codex CLI works the same way as the credential `codex` (token from `~/.codex/auth.json`, renewed by running `codex`), with `${CODEX_ACCOUNT_ID}` for the account header:

```jsonc
{ "custom": { "providers": { "chatgpt": { "format": "responses", "baseUrl": "https://chatgpt.com/backend-api/codex", "credential": "codex",
  "headers": { "originator": "codex_cli_rs", "chatgpt-account-id": "${CODEX_ACCOUNT_ID}" },
  "drop": ["max_output_tokens"], "sessionBody": "prompt_cache_key", "sessionHeaders": ["session-id"] } } } }
```

You need none of this: when `codex login` has been run, its models are listed as `codex/<model>` automatically (`harnesses.codex.login: false` turns that off), and request bodies go zstd-compressed, which the backend needs for large conversations (`"compress": "zstd"`). Claude Code on these models answers, runs tools and hits the prompt cache.

## Install everything

`mmate install` (no name) does all of it, and each part can be done alone: `mmate install claude` (the shim Claude Desktop launches), `codex` and `copilot` (the shims that make plain `codex`/`copilot` run under mmate), `plugin` (the status band, through `claude plugin install`; a marketplace you already declare as `mmate` is used first), `vscode` (downloads this version's `mmate.vsix` and installs it in `code` and `code-insiders`). `mmate uninstall [name]` undoes them. Run it again after a Claude Desktop update. From a checkout, `mise run install` first regenerates the schema and builds, tests and packages the VS Code extension, then installs mmate and runs `mmate install` with the extension from that fresh file (`MMATE_VSIX` names a local `.vsix` for `mmate install vscode`).

## VS Code

`vscode/` is the extension (TypeScript on bun; see its [README](vscode/README.md)). `mmate install vscode` installs it in `code` and `code-insiders` and lists it in `enable-proposed-api` of VS Code's `argv.json` (restart VS Code once), or take `mmate.vsix` from a release.

- **Chat:** the router's models in the chat model picker, each answering as its known family so Copilot Chat gives it that family's prompts and tools.
- **Inline completions:** ghost text from an mmate model, next to Copilot's or instead of it (`mmate.completions.mode`). The router does the work: `POST /__complete` takes the text around the cursor and the open files most like it, builds the prompt, trims the answer to what belongs at the cursor and caches it. `harnesses.vscode.completion` names the model; without one mmate picks a small, fast one.
- **Next edit suggestions:** after you change something, the lines you are likely to change next (finish the same change further down, update a use of what you renamed), shown as VS Code's inline edits (`mmate.nextEdit.mode`). The extension tracks your recent edits; `POST /__edit` has a model rewrite the window and works out the lines that changed. `harnesses.vscode.roles.nes` names the model. Needs the proposed APIs.
- **Settings in one place:** `mmate: Open Settings` points Copilot Chat's model settings (Ask agent, implementation, Explore, search and execution subagents) at the models `GET /__vscode/plan` recommends, by model size; `harnesses.vscode.roles` pins any of them. Models show their provider in their name (`GLM-5.3 (gateway-chat)` next to `GLM-5.3 (oc:llmg-coding:openai)`), so two models of one name never collide in the picker or in a setting.

- **Settings for a dotfiles repository:** `mmate vscode settings` prints exactly what the extension would write (`--json` for an object to merge into `settings.json`), computed from `harnesses.vscode.roles` and the models, so there is one place to set the roles. `mmate vscode settings --apply` writes them into your `settings.json` (or `--file PATH`), keeping its comments and the other entries of `modelCapabilityOverrides`.

GitHub Copilot CLI sessions that VS Code starts are covered by `mmate shim add copilot`.

The extension holds one `mmate attach` command open while VS Code runs: mmate starts or finds the router, prints its address and stays registered with it until the command's input closes, which VS Code ending does by itself, so the router drains on its own. `mmate up` does the first half for scripts (start if needed, print the address). `mmate` is found on the PATH, or by the file `mmate install` recorded when the PATH only has a version manager's shim.

## What of opencode's plugins is reproduced

opencode plugins can add headers and change the base URL of a request. The ones opencode ships are reproduced: the ChatGPT backend's (`originator`, `session-id`, the Codex base URL, no output limit) and GitHub Copilot's (`Openai-Intent`, `X-GitHub-Api-Version`, `X-Interaction-Type`, `X-Interaction-Id`, `x-initiator` set to `agent` for a tool-result turn, `Copilot-Vision-Request` on images). Plugins you wrote yourself run inside opencode and are not run by mmate: put what they add in the provider's `headers` instead.

## Releases

Pushing a `vX.Y.Z` tag builds `mmate-<target>.tar.gz` (`.zip` on Windows) for Linux, macOS and Windows on x86_64 and arm64, and attaches them to the GitHub release.

## Harnesses

A harness is a coding tool pointed at the router. Only Claude Code (Claude Desktop's Code tab) is implemented; the layout leaves room for others such as Codex:

```
src/harness/<name>/   how the harness is pointed at the router (install, doctor), its settings and routing
src/translate/        wire formats: Anthropic Messages <-> OpenAI chat completions
src/upstream.rs       what a provider is sent for a request (shared by the router and `probe`)
src/router.rs         the HTTP server: a front per harness API, audit log, streaming
```

Providers and models are shared by every harness; each harness has its own section under `harnesses` in the config. Adding one means a module implementing `harness::Harness`, its settings type in `config::Harnesses`, and a front in the router for the API it speaks (Codex speaks the OpenAI Responses API, so that needs a translator next to the chat one).

## Config

`~/.config/mmate/config.jsonc` (`%APPDATA%\mmate\config.jsonc` on Windows; override with `--config` or `MMATE_CONFIG`). [`schema/config.schema.json`](schema/config.schema.json) gives editors completion and checking: add `"$schema": "https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json"`.

Models come from three sources, and each has its own section and its own handle prefix: **`opencode`** (the models and keys of your installed opencode, handles `oc/<provider>/<model>`), the **Codex login** (handles `codex/<model>`) and **`custom`**, yours: a **provider** is an endpoint speaking one wire format, a **model** is a name for one model on a provider, and its handle is `custom/<name>`. The bare name keeps working as an alias wherever a handle is accepted (settings, `--model`, requests), so `big` and `custom/big` are the same model. A **harness** (the coding tool) says under `harnesses.<name>` how it reaches the handles.

```jsonc
{
  "custom": {
    "providers": {
      "openrouter": { "format": "openai", "baseUrl": "https://openrouter.ai/api/v1", "apiKeyEnv": "OPENROUTER_API_KEY" },
      "ollama": { "format": "openai", "baseUrl": "http://localhost:11434/v1" },
      "native": { "format": "anthropic", "baseUrl": "https://llm.example.com", "apiKeyEnv": "LLM_KEY", "headers": { "anthropic-version": "2023-06-01", "x-user": "${USER}" } }
    },
    "models": {
      "big": { "provider": "openrouter", "id": "z-ai/glm-5", "context": 200000, "maxOutput": 32768,
        "reasoning": { "levels": ["low", "medium", "high"] } },   // Claude Code's five levels are spread over these
      "small": { "provider": "ollama", "id": "qwen3:8b", "vision": false },
      "fast": { "provider": "native", "id": "vendor/flash", "reasoning": { "off": { "param": "thinking", "value": { "type": "disabled" } } } }
    }
  },
  "harnesses": {
    "claude": {
      "delegate": { "haiku": "fast", "sonnet": "big" },     // Claude Code's haiku, sonnet and opus aliases (Agent tool `model`, background tasks)
      "picker": { "claude-haiku-4-5-20251001": "big" },     // Desktop lists Claude models only: run a handle under an existing entry
      "classifier": "fast"                                  // stands in for Auto mode's check (see Limits)
    }
  }
}
```

| Provider key (`custom.providers`) | Meaning |
|---|---|
| `format` | `anthropic`: `<baseUrl>/v1/messages`. `openai`: `<baseUrl>/chat/completions`, with requests and replies translated. |
| `apiKeyEnv`, `credential`, `authHeader` | Environment variable with the key, or the name of a key stored by `mmate login` (the variable wins when set), and the header carrying it (`x-api-key` for `anthropic`, `authorization` as a bearer token for `openai`). |
| `sessionHeaders`, `sessionBody` | Header names that carry the session's id (Claude Code's), and the body field (`prompt_cache_key`) set to it: for gateways that keep one conversation on one backend, or cache by a key. |
| `headers` | Extra headers; `${VAR}` comes from the environment. A `null` value drops that header from the request (for a gateway that rejects one the client sends). |
| `countTokens` | `auto` asks the provider and estimates when it fails, `estimate` never asks, `forward` relays. `openai` providers always estimate. |
| `drop`, `body` | Request fields never sent (default `safeguards`, `metadata`: cwd, git state, account ids) and a JSON merged over every body. |

| Model key (`custom.models`) | Meaning |
|---|---|
| `provider`, `id` | Where it lives and the id the provider knows. |
| `name`, `context` | Display name; context window. The shim keeps every session inside the smallest window among the models it can reach. |
| `maxOutput`, `maxTokensParam` | Largest `max_tokens` the provider accepts (requests are lowered to it) and the field's name when it is not `max_tokens`. |
| `vision` | `false` replaces images with a text note instead of failing. |
| `imageModel` | With `vision: false`: the handle of a model with vision that answers a request whose latest message carries an image (a pasted screenshot, a tool result). Earlier images stay a text note, so the next turn returns to this model. |
| `reasoning` | `levels` (lowest first) are what the model accepts; Claude Code's `low`, `medium`, `high`, `xhigh`, `max` are spread over them by position. `map` overrides single levels (`{"high": "medium"}`), `off` is what switches thinking off (a value for the same parameter, or `{param, value}`), `param` is a dotted path (default `reasoning_effort` for `openai`, `output_config.effort` for `anthropic`). No `levels` and no `map`: Claude Code's names are sent as they are. No `off`: the level is simply left out. |
| `drop`, `body` | Replace the provider's `drop`, merge over its `body`. |

`harnesses.claude`: `delegate`, `picker`, `classifier`, `native` (the Claude ids the aliases mean in `claude` mode, defaults `claude-haiku-5-5`, `claude-sonnet-5-5`, `claude-opus-5-5`), `fallbackToClaude` and `anthropic` (where Claude's own models go). Top level: `listen` and `auditLog`. An unknown key is refused with its name; there is no migration from older formats.

`mmate login` signs in to Anthropic Console (the pay-as-you-go account, not the subscription) with OAuth and PKCE, then stores the API key the Console mints. A provider with `"credential": "claude-console"` uses it, so no key goes in the config or the environment. Login is independent of a Claude subscription: the plan stays the default until `mode models`.


### opencode models

Run `mmate opencode on` (or press Settings, then "opencode's models" in the band). It adds the models of your installed [opencode](https://opencode.ai) (v1.x and v2) as `oc/<provider>/<model>`, with the credentials opencode already has, your own models from opencode's config, and a ChatGPT subscription you signed in with (through the Codex backend). `mmate opencode off` undoes it; it only edits the `"opencode"` key of your config.

Every ten minutes, and when you press Refresh in the band (or run `mmate refresh`, or `POST /__refresh`), the router starts `opencode serve` for a few seconds, reads its models and credentials, and stops it. Requests then go straight from mmate to each model's own endpoint, with no conversion when the model speaks Anthropic Messages: Anthropic Messages as is, OpenAI chat completions and OpenAI Responses translated, with the user agent (`opencode/<version>`), session headers and cache key opencode itself sends (providers you define yourself keep mmate's user agent). opencode's keys are copied into mmate's credential store (`opencode:<provider>`), and with v2 an OAuth token about to end is renewed by asking opencode for a one-token answer. `"opencode": { "command": "/path/to/opencode" }` names the executable when it is not on the PATH.

A provider you define yourself can use `"format": "responses"` the same way, for example to plug a Responses-only gateway into Claude Code. The reasoning of those models travels in the thinking block's signature, so it survives the next turn; a ChatGPT sign-in could only be checked against opencode's source and a mock, not a real account.

Left out for now: Google and Azure models, v1 providers that sign in with OAuth, the `chat.params` and `chat.headers` hooks of opencode plugins (JavaScript), and the other direction (serving OpenAI clients such as Codex from an Anthropic model). The [`opencode-sync`](.claude/skills/opencode-sync/SKILL.md) skill says what this mirrors and how to port a newer opencode.

The band's Settings row sets where sessions that start later run (`models`, `claude`, or `off` to leave Claude Code alone), next to the per-session buttons.

## Commands

`serve`, `refresh` (read opencode's models and credentials now), `status [--json] [--minutes N]` (is it working: requests per model from the audit log plus what needs repairing), `models`, `check [handle] [--json]` (1-token request per model, with latency), `logs [-n N]` (JSON-lines audit of every model request, at `~/.local/state/mmate/audit.jsonl`, or `%LOCALAPPDATA%\mmate\audit.jsonl` on Windows), `debug [on|off]` (when a provider rejects what Claude Code sends: `mmate debug on`, repeat the request, then `mmate logs` shows a `dump` path on that request's line, a file with the URL, the headers without credentials and the whole body sent to the provider; the conversation is in it, so `mmate debug off` deletes the dumps; the last 30 are kept; no restart needed), `install [harness]`, `uninstall [harness]`, `mode`, `login [--name NAME] [--manual] [--no-browser]` (Anthropic Console sign-in; keys are stored at `~/.local/state/mmate/credentials.json`, or `%LOCALAPPDATA%\mmate\credentials.json` on Windows; the key it mints belongs to a workspace of its own, so it is for plain API use and cannot spend the API credits a Claude plan grants — for those, create a key on platform.claude.com and use `credentials set`), `logout`, `credentials [set]` (list stored credentials, or store one from a key you already have: `mmate credentials set` then paste it), `doctor`, `health` (silent when the setup works, otherwise the repair for an agent hook), `probe`.

## Claude Code plugin

This repository is also a Claude Code plugin: a status band above the prompt in Claude Desktop's Code tab, shown only in sessions routed through mmate (the shim sets `MMATE_URL`). It shows the session's route, the effort level the provider receives, tokens kept off Claude, the context window and the setup's health, with the session's mode switch (`models`/`claude`), a copyable plain-text status and a per-model test.

```
/plugin install mmate --marketplace felipecrs/mmate
```

From a shell: `claude plugin install mmate --marketplace felipecrs/mmate`. In the desktop app, where `/plugin` does not run: click + next to the prompt box, then Plugins, Add marketplace with `felipecrs/mmate`, then Add plugin.

## Behaviour

- A provider gets `user-agent: mmate/<version>` (never the client's; override it, or drop it with `null`, in the provider's `headers`), your configured headers, its own key, and only the client's headers listed in its `forwardHeaders` (default `["content-type"]`; the client's `authorization`, `x-api-key` and `cookie` are refused there). So an `anthropic` provider sets `anthropic-version` in its `headers`, or lists it in `forwardHeaders` to pass the client's on. A header in `headers` can also be an object that edits the client's comma-separated list (no need to list it in `forwardHeaders`), e.g. `"anthropic-beta": { "remove": ["oauth-*"], "add": ["some-beta"] }` (a trailing `*` matches any ending). Tested.
- Other models are forwarded to Anthropic unchanged. Binds to localhost, stores no credentials.
- `count_tokens` follows each provider's `countTokens` setting.
- A `picker` entry keeps its Claude id: the router maps it to the handle per request, so `mode claude --session ID` moves a running session to Claude from its next request without touching Desktop's picker.
- The shim starts Claude Code with `CLAUDE_CODE_MAX_CONTEXT_TOKENS` and `CLAUDE_CODE_AUTO_COMPACT_WINDOW` set to the smallest `context` among the models the session can reach (its picked model, every `picker` entry, every configured `delegate` alias). Claude Code ignores the first variable for ids it recognizes (picker entries are Claude ids), so the auto-compact window is what bounds the session; a session on a model with a bigger window therefore compacts early, including while it runs on Claude after a flip. `install` records its own path in the state dir and the shim exports it as `MMATE_BIN`, so UI mods can run `mmate` without relying on PATH.
- The shared router is started on demand on the first session and held open by one registration connection per session: it exits ten seconds after the last registration closes (a crashed session unregisters itself when the kernel closes its socket), and a new binary on disk takes over the same port within two seconds; if the router is lost mid-session, a session's shim starts the next one on demand.

## Delegation and modes

With `delegate` set, the shim gives Claude Code `ANTHROPIC_DEFAULT_{HAIKU,SONNET,OPUS}_MODEL=mmate-{haiku,sonnet,opus}` for the aliases you configure (unless you set them). The router resolves those ids per request: a Claude session that spawns a subagent with `model: "haiku"` runs it on your model, and aliases you did not configure stay on Claude. Full model ids (what Desktop's picker passes) also reach the router unchanged: it maps `picker` entries to their handles per request, so the same id can go to your model or to Claude.

`mmate mode [models|claude|off] [--session ID | --clear]`: `models` is the default; `claude` sends the delegate ids to the `native` ids and the picker entries to Anthropic unchanged; `off` makes the shim leave Claude Code alone at launch (also `MMATE_MODE=off`). A session file overrides the global one and takes effect on the next request, so a session can choose for itself: `mmate mode claude --session "$CLAUDE_CODE_SESSION_ID"`.

Safeguards: a failing provider is an error by default, and `harnesses.claude.fallbackToClaude: true` opts into answering from Claude instead; `doctor` checks the shim in every Desktop binary, that Claude Code still reads the variables used here, and every model; a Desktop update replaces the shim, so re-run `install` afterwards (`health` is the quick check to script).

## Reasoning effort

Many providers grade effort on one API only. Pick the `openai` format for those: the router translates Claude Code's requests (system blocks, text, images, tool use and results, thinking history, streaming with usage that follows `finish_reason`) to chat completions and the replies back, and sets the model's effort parameter from Claude Code's level through `reasoning`. Existing translators were not used because they drop images and thinking history, cap tools at 128 and lose the trailing usage chunk.

## Measuring

`mmate probe effort [--model HANDLE]... [--level L]... [--samples N]` sends the same task at each Claude Code level (as Claude Code would, so `->` shows what the model got) straight to the providers and prints median output and reasoning per cell (`-` leaves the field out; 429s are retried). `mise run e2e` runs checks against your own config through the router: every model answers, calls a tool and streams, accepts every effort level, and the delegation ids work. Both read your config, so nothing about a provider lives in this repository.

## Limits

- Claude Code's Auto mode check runs on Anthropic's servers, so it cannot run for other endpoints: no pass-through makes a non-Anthropic upstream review anything. With `classifier` set, mmate answers it from here instead. When a request carries the `safeguards` field (the `dangerous-tool-use-2026-09-03` beta), the router judges every tool call of the reply with the configured model and returns `safeguard_results` in the final `message_delta` (top-level for non-streaming), so Claude Code takes the verdicts as the server's own and stops falling back to its own classifier requests. The verdict vocabulary has no "ask": allow maps to `not_flagged`, deny and ask to `flagged` (Claude Code denies and shows the reason), a classifier failure to `unavailable`, which denies the call as unreviewed. The policy is built in (destructive git, irreversible deletion, production and shared systems, external writes, credentials, weakened security, persistence and so on) plus the rules Claude Code compiles into the request's `classifier_context`, so rules you already wrote apply too; the `safeguards` and `metadata` fields are still never sent to an upstream (they carry the working directory, git state and account ids). For requests the router passes through to Anthropic unchanged (`claude` mode), Anthropic's own review applies. The reply shape is pinned by capture, not by a published schema, so a Claude Code update can change it.
- Switching mid-session between Claude and an upstream model can fail on thinking-block signatures.
- A Desktop update unpacks a new binary folder: run `mmate install` again.

## License

MIT
