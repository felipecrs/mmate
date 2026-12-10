# ADR 0009: One word per concept: tool, source, provider, model

Status: accepted (2026-12-09). Replaces the naming parts of [0003](0003-source-prefixed-handles.md).

## Context

A review of v0.5.1 counted several words for one thing and one word for several things. The config
said `harnesses`, the docs said "tool", the code said "client". A model was a "handle", an "alias",
an "id" or a "label" depending on the page. "login" meant four things. The config also lied about
itself:

- `harnesses.codex.login` switched the Codex login's models on for every tool, not only Codex.
- "An unknown key is refused" held only for the `claude` section: `codex.model`, `vscode.roles`
  and `vscode.completion` took any value, and a model name that did not exist was dropped without
  a word.
- `delegate` and `picker` did one job (a Claude name to your model) in two maps.
- The completion model could be set in three places, the next edit model in two.
- VS Code and Copilot named models `z-ai/glm-5 (openrouter) (mmate)` or showed internal keys such
  as `oc:llmg-coding:openai`; two models of one name could look the same.

## Decision

- **tool** is Claude Code, Codex, Copilot CLI or VS Code; their settings are under `tools`.
- **source** is where models come from: your own `models` (`custom/`), `sources.opencode`
  (`oc/`) and `sources.codex` (`codex/`, on by default when `codex login` has run).
- **provider** is one endpoint, one **api** (`messages`, `chat`, `responses`) and one `auth`
  (`env` or `credential`).
- **model** is what you type: always with its source prefix. A bare custom name is its short name.
  The provider's own name is the upstream **id**; what tools display is the **name**. Tools show
  `GLM-5 · custom/big`, unique per model.
- `tools.claude.models` replaces `delegate` and `picker`. `tools.vscode.roles` is a fixed set of
  seven roles and the only place for the completion and next edit models.
- Every key is checked, and every setting that names a model must name one that exists; the error
  gives the file and the key path.
- A top-level `defaultModel`, used by every tool started without a model.

## Consequences

- Every config written for v0.5 fails to load with a message naming the first unknown key. There
  is no migration before 1.0.
- Code modules may still say `harness`; nothing a user reads does.
