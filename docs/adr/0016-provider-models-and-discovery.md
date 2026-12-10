# ADR 0016: A provider lists its models; handles say where a model comes from

Status: accepted (2026-12-10). Replaces `custom/`, the `oc/` prefix and short-name aliases from [0003](0003-source-prefixed-handles.md) and [0009](0009-names-tool-source-model.md).

## Context

Every model you used had to be written out under `models`, with its provider, upstream id and limits,
even when the provider already says all of that. A provider's list had to be copied by hand, and went
stale. The handles had three kinds of name: `custom/<name>` (your key), the bare key (an alias for it)
and `oc/...`; "custom" also hid whether a model was one you made up or one a provider offers.

## Decision

- A provider you define **discovers** its models: `GET <baseUrl>/models` (`<baseUrl>/v1/models` for the
  Messages API), at `mmate refresh`, at router start and every six hours. `"discover": false` turns it
  off for a provider without that endpoint; its models are then listed under `providers.<name>.models`,
  which also adds to and overrides what discovery found.
- The answer is kept in `provider-models.json` in the state folder. A config load only reads that
  file, so it never waits for the network. A provider that fails keeps the models of its last answer,
  and `mmate check` shows the error. A list for another `baseUrl` or `api` is not used.
- Handles say where a model comes from: `provider/<provider>/<id>`, `opencode/<provider>/<model>` and
  `codex/<model>`. A key of `models` is a handle and you choose it: with no prefix, no reserved word and
  `/` allowed. If it is the handle of an existing model, it changes the fields it sets (and replaces
  the model when it also gives `provider` and `id`); otherwise it is a model of yours and needs both.
- What a model has, lowest to highest: discovered, `providers.<name>.models`, `models`.
- A model whose context window nobody states gets 128,000 tokens, shown as `~128000` by `mmate models`.
  Nothing is refused for lacking metadata.
- `mmate refresh` reloads everything read from elsewhere (opencode, every provider's list) and
  replaces `mmate opencode refresh`.

## Evidence

The shapes read, checked on 2026-12-10:

- OpenRouter, fetched live without a key (474 models): `id`, `name` (`Z.ai: GLM 5.4`), `context_length`
  (1048576), `architecture.input_modalities` (`["text","image","video"]`), `top_provider.max_completion_tokens`.
- Anthropic's list-models reference (<https://docs.anthropic.com/en/api/models-list>): `display_name`,
  `max_input_tokens`, `max_tokens`, `capabilities.image_input.supported` and `capabilities.effort`.
  Not fetched with a key; the parser is tested against that documented shape.
- OpenAI-style gateways give `data[].id` and little else, so everything else stays unknown.

Not verified against a live endpoint: Gemini's `models[]` shape (`inputTokenLimit`, `outputTokenLimit`),
which is read from its documentation.

## Consequences

- A config that names a discovered model before its first list exists is refused, and the message
  says to run `mmate refresh`.
- No migration before 1.0: `custom/x` becomes `x` or `provider/<provider>/<id>`, `oc/` becomes `opencode/`.
