# ADR 0049: Codex reads a model catalog written for each launch

Status: accepted (2026-12-27).

## Context

Codex takes a model's context window and effort levels from its model catalog, and has no entry for a model of
yours: it assumes 272,000 tokens, so it compacts at the wrong size, and `/model` does not list the model.

Codex 0.180.0 reads a catalog from two places ([Model catalogs](https://learn.chatgpt.com/codex/model-catalogs)).
Both replace the bundled list:

- `model_providers.<id>.model_catalog_url`, which the router could serve. Codex caches what it fetches in
  `$CODEX_HOME/models_cache.json`, the one file its ChatGPT models are cached in, and where mmate reads the
  `codex/<model>` models from. Tried with 0.180.0 and a stand-in server: a cache listing one model listed only
  the served one after one `codex exec`.
- `model_catalog_json`, a file read at startup. Nothing is fetched or cached.

## Decision

- `mmate codex` writes `codex-models.json` in the state folder and passes `-c model_catalog_json`.
- It holds your models first, then the entries of `codex debug models --bundled` (the list of the Codex that runs)
  that something answers in `on` or `native` mode, so `native` mode keeps their metadata. The others are left out:
  the router would refuse them, and listing them is not free. Codex 0.180.0 picks the model that reviews approvals
  among a catalog's entries (`codex-auto-review`, or `gpt-5.6-luna` with an API key) and takes the session's model
  when they are only in its bundled list. With `codex-auto-review` listed and nothing answering it, every
  escalation was rejected with the router's 404.
- The ChatGPT plan's `codex/<model>` that the plain name already picks is not listed twice.
- Every name gets the window and levels of the model that answers it in `on` mode, found as the router finds it:
  `harnesses.codex.models`, then the model of that name or upstream id. A name of Codex's own gets no more than
  Codex gives it (window, `model_context_window` ceiling, effort levels), because a running session can switch to
  `native`, where Codex's model answers it.
- A model of yours keeps what Codex read it with before: its own lookup (the longest slug a name starts with,
  also after one `namespace/`, which is how `codex/<model>` got GPT metadata), else the fallback of
  `model_info_from_slug`. Only the window, the effort levels and the picker's fields change.
- Codex's default effort stays, also where the model does not list it: Codex sends it and the router maps it to
  one of the model's levels, as before. A model Codex does not know has no default.
- The fallback needs instructions, and an empty string is sent as empty. They are copied from openai/codex
  (`src/harness/codex-instructions.md`, Apache-2.0), as 0.180.0 sends them: without the `update_plan` sections,
  which Codex strips by default but not from a catalog's text.
- A pinned effort is the only level listed, since a `responses` provider gets what Codex sends.
- A model with no level lists `medium`, except on a `messages` provider: there the list stays empty, `/model` picks
  `none`, and the router sends a `messages` model none. One that takes no effort refuses any level. Elsewhere `none`
  would turn a reasoning model's thinking off.
- Not in `native` mode: Codex keeps its own list.

## Consequences

- The catalog is read when Codex starts. A model added later shows in the next session.
- `/model` saves the `none` of a `messages` model with no levels in `config.toml`, so a later session on a
  reasoning model starts without thinking until you pick again.
- A `responses` model that does not reason gets `medium`, which it may refuse.
- Each launch first runs `codex debug models --bundled`: 0.3 to 0.6 s on Windows 11 with 0.180.0.
- Each model of yours carries its instructions, about 20 KB. With 500 more models the file was 10 MB, and
  `codex debug models` took 0.4 to 0.5 s on it instead of 0.2 s.
- With `tools.update_plan` turned on, a model of yours has the tool but not the instructions' sections about it.
  With it off, a catalog's text is no longer stripped: `gpt-5.5` gets its one line about checklists.
- A Codex that requires a field the fallback entry lacks refuses to start. `mise run harnesses` reads the catalog
  with the installed Codex to catch that. A Codex that cannot list its bundled models starts as before, with a
  warning.
- The copied instructions do not follow Codex's own. Refresh them with a Codex update.
