# mmate for VS Code

Your [mmate](https://mmate.felipecrs.com) models, in VS Code: chat, inline completions and next edit suggestions. [Documentation](https://mmate.felipecrs.com/harnesses/vscode/).

- **Chat:** every model of your router appears in the chat model picker (the `mmate` group), named `GLM-5 · custom/big`, with tool calls, images and thinking. Each model answers as its known family (`claude-haiku-5.5`, `gpt-5.4`...), so Copilot Chat gives it that family's prompts and tools.
- **Inline completions:** ghost text from an mmate model, next to GitHub Copilot's or instead of it (`mmate.completions.mode`: `off`, `with-copilot`, `instead-of-copilot`). The router builds the prompt, trims the answer to what belongs at the cursor and caches it; the extension only sends the text around the cursor and the open files most like it.
- **Next edit suggestions:** after you change something, the lines you are likely to change next, as VS Code's inline edits (`mmate.nextEdit.mode`, same values). The router predicts them; the extension tracks your recent edits and shows the result.
- **Choose models in one place:** `mmate: Choose Models for VS Code` lists each job (Copilot Chat's default model, Ask agent, implementation, the Explore, search and execution subagents, completions, next edits) with the model it uses. Choose another model per row, or use the recommended models for all of them; each model also gets its family. `mmate: Use Recommended Models` applies the recommendation without the panel. The router computes it (`mmate vscode settings` prints the same list). Completions and next edits follow the router's model while their settings are empty, so the recommendation leaves them empty.
- **Status bar:** the completion model (`mmate completions off` when completions are off and next edits run, `mmate off` when both are off). Click it to choose the completion or next edit model, turn completions on or off, choose chat models, or show the log. It turns yellow when the router cannot be reached, or after three failed completions or next edits in a row; `mmate: Show Log` has every failure.

Commands: `Choose Models for VS Code`, `Use Recommended Models`, `Choose Completion Model`, `Choose Next Edit Model`, `Reload Models`, `Show Log`.

`mmate install vscode` installs it and adds it to `enable-proposed-api` in VS Code's `argv.json`. Restart VS Code once. Without it, next edit suggestions, VS Code's completion model menu and chat thinking are off; chat and inline completions work.

It needs the `mmate` program (`mmate.binary`; empty: `mmate` from the PATH, else the file `mmate install` recorded): it starts the router when none runs.

## Develop

Bun for packages, tests and the bundle; nano-spawn for every process (always with `windowsHide`).

```sh
bun install
bun run typecheck
bun test                # unit tests; MMATE_BIN=../target/debug/mmate also runs one against a real router
bun run test:e2e        # inside a VS Code host, against a fake router; set VSCODE_TEST_EXECUTABLE to use an installed VS Code
bun run package         # out/ and a .vsix
```
