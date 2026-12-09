# mmate

Use any model in the coding tools you already use. One local router lets Claude Code, Codex,
GitHub Copilot CLI and VS Code run on models from opencode, your ChatGPT or Claude login, API keys,
or any Anthropic- or OpenAI-compatible endpoint.

**[Documentation](https://mmate.felipecrs.com)** · [Install](#install) · [Security model](SECURITY.md) · [Contributing](CONTRIBUTING.md)

## The problem

A coding tool is built around the provider that makes it. Claude Code talks to Anthropic, Codex to
OpenAI, Copilot to GitHub. The model you would rather use is somewhere else: a ChatGPT plan you
pay for, an API key, the models in your opencode, a gateway at work.

You can point one tool at one endpoint with a base URL, but then every request goes there, the
wire format has to match, and a sign-in is not a key. Then you do it again for the next tool, and
a rate limit from one provider ends the session.

## How it works

mmate runs a router on `127.0.0.1` and points your tools at it. A request for a model you
configured goes to that model's own endpoint, translated to the format it speaks and sent with the
key it needs. Every other request goes where it always went, with your login untouched.

```mermaid
flowchart LR
    CC["Claude Code"] --> R
    CX["Codex"] --> R
    CP["Copilot CLI"] --> R
    VS["VS Code"] --> R
    R["mmate router<br/>127.0.0.1"] -->|"your model"| P["Its provider,<br/>in its own format"]
    R -->|"anything else"| A["Anthropic or OpenAI,<br/>unchanged"]
```

- Models come from three places, each with its own handle prefix: your opencode (`oc/<provider>/<model>`),
  the Codex login (`codex/<model>`) and your own config (`custom/<name>`).
- A model can name others to try when it answers 429, 402 or a 5xx, so a rate limit does not stop
  the session.
- The router starts when the first session needs it, is shared by every tool, and leaves ten seconds
  after the last one ends. Replacing the program while it runs causes no restart.

## When to use it

Use mmate when you want a model your tool does not offer:

- Claude Code, in Claude Desktop's Code tab or the CLI, on another model, with the rest of Claude
  untouched.
- Codex or Copilot CLI on models that are not OpenAI's or GitHub's.
- VS Code chat, inline completions and next edit suggestions on a model of your choice.
- A ChatGPT or Claude plan as the credential for a tool that wants a key.
- The same models, keys and fallbacks in every tool, defined once.

Anthropic does not support routing Claude Code to non-Claude models through a gateway. mmate does
it anyway, so a Claude Code update can break it. Skip it when one tool and one endpoint that speaks its format is all you need: set that tool's base
URL. [Why mmate](https://mmate.felipecrs.com/why/) says when each fits, and
[Alternatives](https://mmate.felipecrs.com/why/alternatives/) compares it with other ways.

## What each tool gets

| | Models in the picker | Subagents and background tasks | Inline completions | Next edit suggestions | Fallback models |
|-|-|-|-|-|-|
| Claude Code (Desktop and CLI) | Yes | Yes (`delegate`) | n/a | n/a | Yes |
| Codex | Yes | n/a | n/a | n/a | Yes |
| GitHub Copilot CLI | Yes | n/a | n/a | n/a | Yes |
| VS Code | Yes, in chat | Copilot Chat's agent roles | Yes | Yes | Yes |

## Security

- The router listens on `127.0.0.1` only. A key is sent to the provider it belongs to and to no one
  else, and a client's own credentials are never passed on.
- If the config cannot be loaded or the router cannot start, a shim exits with the reason instead of
  quietly running Claude Code on your subscription.
- mmate keeps only keys you store with `mmate login` or `mmate credentials set`, in a file only you
  can read. Subscription tokens are read from the tool's own file each time.
- The audit log has the model, status, timings and token counts, never the conversation.

[SECURITY.md](SECURITY.md) has the full model.

## Install

With [mise](https://mise.jdx.dev) (2026.9.16 or later), which checks the release's signature before it
installs:

```sh
mise use -g packslip:github.com/felipecrs/mmate
```

Builds for Linux, macOS and Windows, on x86_64 and ARM64. No mise? The
[install page](https://mmate.felipecrs.com/getting-started/install/) has Homebrew, plain download
commands and the Cargo build.

Then set up every tool it finds:

```sh
mmate setup
```

It writes a config if there is none, reads opencode's models when opencode is installed, points the
tools at the router, and ends with `mmate doctor`. Run it again any time: it only adds what is
missing.

## Try it

Add a model to `config.jsonc` (`%APPDATA%\mmate\config.jsonc` on Windows,
`~/.config/mmate/config.jsonc` elsewhere):

```jsonc
{
  "custom": {
    "providers": {
      "openrouter": { "format": "openai", "baseUrl": "https://openrouter.ai/api/v1", "apiKeyEnv": "OPENROUTER_API_KEY" }
    },
    "models": {
      "big": { "provider": "openrouter", "id": "z-ai/glm-5", "context": 200000 }
    }
  }
}
```

Check that it answers, then start a tool on it:

```sh
mmate check
mmate claude
```

## Learn more

- [Documentation](https://mmate.felipecrs.com): the tools, the models, guides and the reference.
  Agents can read it whole at [llms-full.txt](https://mmate.felipecrs.com/llms-full.txt).
- [Design decisions](docs/adr): why mmate works the way it does, with the evidence.
- [CONTRIBUTING.md](CONTRIBUTING.md): build, test and release.
- [PRIVACY.md](PRIVACY.md): what mmate sends where.

## License

[MIT](LICENSE)
