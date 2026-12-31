# mmate

Use any model in the coding harnesses you already use. One local router lets Claude Code, Codex,
GitHub Copilot CLI, Antigravity CLI and VS Code run on models from an API key, your opencode, your ChatGPT login,
or any endpoint that speaks the Anthropic or OpenAI API.

**[Documentation](https://mmate.felipecrs.com)** · [Install](#install) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md)

## The problem

A coding harness is built around the company that makes it. Claude Code talks to Anthropic, Codex to
OpenAI, Copilot to GitHub. The model you would rather use is somewhere else: an API key, a gateway
at work, the models in your opencode, a ChatGPT plan you pay for.

You can point one harness at one endpoint with a base URL. Then every request goes there, the API has
to match, a sign-in is not a key, and you do it all again for the next harness. One rate limit ends the
session.

## How it works

mmate runs a router on `127.0.0.1` and points your harnesses at it. A request for one of your models
goes to that model's provider, translated to the API the provider speaks and sent with its key.
Claude Code's requests for Claude itself go to Anthropic with your own login, untouched.

```mermaid
flowchart LR
    CC["Claude Code"] --> R
    CX["Codex"] --> R
    CP["Copilot CLI"] --> R
    AG["Antigravity CLI"] --> R
    VS["VS Code"] --> R
    R["mmate router<br/>127.0.0.1"] -->|"your model"| P["Its provider,<br/>in its own API"]
    R -->|"Claude Code asking for Claude"| A["Anthropic,<br/>your login"]
```

You define a provider once and mmate asks it which models it has: every harness lists them as
`provider/<provider>/<id>`, and the names you give your own models are yours. opencode's models are
`opencode/<provider>/<model>` and the Codex login's are `codex/<model>`. A model can name others to try
when it is rate limited, so the session carries on. [How it works](https://mmate.felipecrs.com/concepts/how-it-works/)
has the details.

## The dashboard

Run `mmate` with no command. The dashboard is the main interface: which model answers which session in
which harness, the models and their keys, where mmate is connected, and what to fix. It works without
any plugin, and VS Code opens it in an editor tab.

![The mmate dashboard](site/src/assets/screenshots/1-live.png)

## When to use it

Use mmate when a harness does not offer the model you want:

- Claude Code, in the CLI, Claude Desktop's Code tab or Anthropic's VS Code extension, on another
  model, with the rest of Claude untouched.
- Codex, Copilot CLI or `agy` on models that are not OpenAI's, GitHub's or Google's.
- VS Code chat, inline completions and next edit suggestions on a model you choose.
- The same models, keys and fallbacks in every harness, defined once.
- Any other program that speaks only the [Chat Completions API](https://mmate.felipecrs.com/harnesses/chat-completions/).

Skip it when one harness and one endpoint that speaks that harness's API is all you need: set the harness's
base URL. Anthropic does not support routing Claude Code to other models through a gateway, so a
Claude Code update can break mmate. [Why mmate](https://mmate.felipecrs.com/why/) compares the
options.

## Security

- The router listens on loopback only and refuses any other address.
- A key goes to the provider it belongs to and nowhere else. A harness's own credentials are never
  passed on to a provider.
- If mmate cannot start, a harness set up for it stops with the reason, instead of quietly running
  Claude Code on your subscription.
- Keys you store with `mmate auth add` and the keys of your opencode, while its models are on, are
  kept in your OS keychain, or where there is none in mmate's `credentials.json`, a file only you can
  read. Claude and Codex login tokens are read from those harnesses' own files each time.
- The audit log has the model, status, timings and token counts, never the conversation.

The [security model](https://mmate.felipecrs.com/concepts/security/) has the details.

## Install

With [mise](https://mise.jdx.dev) (2026.9.16 or later), which checks the release's signature:

```sh
mise use -g packslip:github.com/felipecrs/mmate
```

Builds for Linux, macOS and Windows, on x86_64 and ARM64. The
[install page](https://mmate.felipecrs.com/getting-started/install/) has Homebrew, plain downloads
and Cargo.

Then set up the harnesses you have. `mmate setup` shows what it will change and asks first:

```sh
mmate setup
```

Store a key, and add a model to the config it wrote (`~/.config/mmate/config.jsonc`, in your home
folder on Windows too):

```sh
mmate auth add openrouter
```

```jsonc
{
  "providers": {
    "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } }
  },
  "models": {
    "big": { "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5", "context": 200000 }
  }
}
```

Read the provider's model list, check that it answers, then start a harness on it:

```sh
mmate refresh
mmate check
mmate claude --model big
```

[Your first run](https://mmate.felipecrs.com/getting-started/first-run/) goes through it step by
step, Claude Desktop included.

A model you host yourself, or know little about: `mmate probe big` finds what is odd about it (tool calls written as
text, a prompt cut without an error, a refused field) and the config that fixes it.

Then run `mmate` with no command for a dashboard: which model answers which session of which
harness, how each model is doing, and keys to switch routes, check models and pick defaults. Its
Providers tab adds a provider and stores its key (typed or pasted, never drawn), so the key and the
config entry above can be done there too.

## Learn more

- [Documentation](https://mmate.felipecrs.com): the harnesses, the models, guides and the reference.
  Agents can read it whole at [llms-full.txt](https://mmate.felipecrs.com/llms-full.txt).
- [Design decisions](docs/adr): why mmate works the way it does, with the evidence.
- [CONTRIBUTING.md](CONTRIBUTING.md): build, test and release.
- [PRIVACY.md](PRIVACY.md): what mmate sends where.

## License

[MIT](LICENSE)
