# ADR 0004: The router does the work for the VS Code extension

Status: accepted (2026-12-09).

## Context

The VS Code extension lists models in chat, and gives inline completions and next edit suggestions.
VS Code's own custom endpoints cover chat and utility tasks only: GitHub's documentation says inline
suggestions still use GitHub's models. Prompts, model choice and caching are needed for
completions, and they are the same wherever the editor runs.

## Decision

The extension tracks the editor and shows results. The router does the rest:

- `POST /__complete` takes the text around the cursor and the open files most like it, builds the
  prompt for a chat-prompted model, trims the answer to what belongs at the cursor and caches it.
- `POST /__edit` takes a window of text and the recent edits, has a model rewrite the window and
  works out the changed lines. The temperature a model accepts is learned per model: a model that
  rejects it is retried once without it, and remembered.
- `GET /__vscode/plan` gives the roles, the models and the VS Code settings that point at them.
  `mmate vscode settings` prints the same list.

The extension runs `mmate attach` and holds it open. The router drains when VS Code closes its input,
so cleanup needs no pid file and no timer.

## Evidence

- Holding `mmate attach` open ties the router's life to the editor's: when VS Code ends, the
  command's input closes and the router drains, with no pid file or timer to clean up.
- The extension's tests run inside a real VS Code host against a fake router, and the router's
  behavior is tested in Rust with no editor. Next edit predictions were also checked live against a
  model, and the learned temperature came from a model (Haiku 5.5) that rejected the parameter.

## Consequences

- A second editor integration can reuse the endpoints.
- The extension needs the `mmate` program, found on the `PATH` or by the path `install` recorded.
