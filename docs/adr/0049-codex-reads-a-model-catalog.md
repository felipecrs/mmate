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
- It holds your models first, then `codex debug models --bundled`, the list of the Codex that runs. So `native`
  mode and the requests Codex makes for itself keep their metadata.
- Every name gets the window and levels of the model that answers it in `on` mode, found as the router finds it:
  `harnesses.codex.models`, then the model of that name or upstream id. A name of Codex's own keeps at most Codex's
  window, because a running session can switch to `native`, where Codex's model answers it.
- A model of yours keeps what Codex read it with before: its own lookup (the longest slug a name starts with,
  also after one `namespace/`, which is how `codex/<model>` got GPT metadata), else the fallback of
  `model_info_from_slug`. Only the window, the effort levels and the picker's fields change.
- Codex's default effort stays, also where the model does not list it: Codex sends it and the router maps it to
  one of the model's levels, as before. A model Codex does not know has no default.
- The fallback needs instructions, and an empty string is sent as empty. They are copied from openai/codex
  (`src/harness/codex-instructions.md`, Apache-2.0), as 0.180.0 sends them: without the `update_plan` sections,
  which Codex strips by default but not from a catalog's text.
- A model with no effort level to list, or a pinned one, lists `medium`: with an empty list `/model` sends
  `none`, which a `messages` provider need not take.
- Not in `native` mode: Codex keeps its own list.

## Consequences

- The catalog is read when Codex starts. A model added later shows in the next session.
- Each launch first runs `codex debug models --bundled`: 0.3 to 0.6 s on Windows 11 with 0.180.0.
- Each model of yours carries its instructions, about 20 KB. With 500 more models the file was 10 MB, and
  `codex debug models` took 0.4 to 0.5 s on it instead of 0.2 s.
- With `tools.update_plan` turned on, a model of yours has the tool but not the instructions' sections about it.
  With it off, a catalog's text is no longer stripped: `gpt-5.5` gets its one line about checklists.
- A Codex that requires a field the fallback entry lacks refuses to start. `mise run harnesses` reads the catalog
  with the installed Codex to catch that. A Codex that cannot list its bundled models starts as before, with a
  warning.
- The copied instructions do not follow Codex's own. Refresh them with a Codex update.
