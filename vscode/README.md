# mmate for VS Code

Your [mmate](https://mmate.felipecrs.com) models, in VS Code: chat, inline completions and next edit suggestions. [Documentation](https://mmate.felipecrs.com/harnesses/vscode/).

- **Chat:** every model of your router appears in the chat model picker (the `mmate` group), named `GLM-5 · big`, with tool calls, images and thinking. Each model answers as its known family (`claude-haiku-5.5`, `gpt-5.4`...), so Copilot Chat gives it that family's prompts and tools.
- **Inline completions:** ghost text from an mmate model, next to GitHub Copilot's or instead of it (`mmate.completions.mode`: `off`, `with-copilot`, `instead-of-copilot`). The router builds the prompt, trims the answer to what belongs at the cursor and caches it; the extension only sends the text around the cursor and the open files most like it. It leaves out files that hold secrets, such as `.env` (`mmate.exclude`), from completions and next edit suggestions.
- **Next edit suggestions:** after you change something, the lines you are likely to change next, as VS Code's inline edits (`mmate.nextEdit.mode`, same values). The router predicts them; the extension tracks your recent edits and shows the result.
- **Recommended models:** `mmate: Use Recommended Models` points Copilot Chat's default model, Ask agent, implementation, the Explore, search and execution subagents, the utility features (commit messages) and each model's family at the models mmate recommends. The router computes it (`mmate vscode settings` prints the same list). Completions and next edits follow the router's model while their settings are empty, so the recommendation leaves them empty.
- **The dashboard:** `mmate: Open Dashboard` runs `mmate` in an editor tab: models, sessions, connections and health in one place, the same as in any terminal.
- **Agents window:** the extension declares support for it, and its models appear there with `chat.agentHost.byokModels.enabled`, which the recommended models turn on.
- **Status bar:** the completion model (`mmate completions off` when completions are off and next edits run, `mmate off` when both are off). Click it to choose the completion or next edit model, turn completions on or off, open the dashboard, or show the log. It turns yellow when the router cannot be reached, or after three failed completions or next edits in a row; `mmate: Show Log` has every failure.

Commands: `Open Dashboard`, `Use Recommended Models`, `Turn On Next Edit Suggestions`, `Choose Completion Model`, `Choose Next Edit Model`, `Reload Models`, `Show Log`.

`mmate install vscode` installs it and adds it to `enable-proposed-api` in VS Code's `argv.json`. Restart VS Code once. Without it, next edit suggestions, VS Code's completion model menu and chat thinking are off; chat and inline completions work.

With the `mmate` program (`mmate.binary`; empty: `mmate` from the PATH, else the file `mmate install` recorded) it starts the router when none runs. Without it, and in VS Code for the Web, the extension reaches the models itself: its core is Rust built for WebAssembly, and it reads providers and models from the setting `mmate.config` (`mmate.mode` chooses: `auto`, `router`, `standalone`). `mmate: Store a Provider's Key` keeps a key in VS Code's secret storage.

## Develop

Bun for packages, tests and the bundle; nano-spawn for every process (always with `windowsHide`).

The core needs the `wasm32-unknown-unknown` Rust target and `wasm-bindgen-cli` at the version `Cargo.lock` has
(`cargo install wasm-bindgen-cli --locked --version 0.2.130`); `bun scripts/wasm.ts` builds it into `wasm/`.

```sh
bun install
bun run typecheck
bun run test            # unit tests, with the real WebAssembly core; MMATE_BIN=../target/debug/mmate also runs one against a real router
bun run test:e2e        # inside a VS Code host, against a fake router; set VSCODE_TEST_EXECUTABLE to use an installed VS Code
bun run test:web        # inside a web extension host (a browser worker, no Node), against a provider it serves
bun run package         # out/ and one .vsix for the desktop and the web
```
