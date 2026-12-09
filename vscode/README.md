# mmate for VS Code

Your [mmate](https://mmate.felipecrs.com) models, in VS Code: chat, inline completions and next edit suggestions. [Documentation](https://mmate.felipecrs.com/tools/vscode/).

- **Chat:** every model of your router appears in the chat model picker (the `mmate` group), with tool calls, images and thinking. Each model answers as its known family (`claude-haiku-4.5`, `gpt-5.4`...), so Copilot Chat gives it that family's prompts and tools.
- **Inline completions:** ghost text from an mmate model, next to GitHub Copilot's or instead of it (`mmate.completions.mode`). The router builds the prompt, trims the answer to what belongs at the cursor and caches it; the extension only sends the text around the cursor and the open files most like it.
- **Next edit suggestions:** after you change something, the lines you are likely to change next, as VS Code's inline edits (`mmate.nextEdit.mode`). The router predicts them; the extension tracks your recent edits and shows the result.
- **Settings in one place:** `mmate: Open Settings` shows what Copilot Chat's model settings (Ask agent, implementation, Explore, search and execution subagents) should point at, and one button sets them all, along with the family of each model. The router computes them (`mmate vscode settings` prints the same list), and every model is named with its provider, so models of one name stay apart.

`mmate install vscode` installs it and adds it to `enable-proposed-api` in VS Code's `argv.json`, which the completion model picker and thinking need (restart VS Code once). Without that, everything else still works.

Requires the `mmate` program on your PATH (`mmate.binary`): it starts the router when none runs.

## Develop

Bun for packages, tests and the bundle; nano-spawn for every process (always with `windowsHide`).

```sh
bun install
bun run typecheck
bun test                # unit tests
bun run test:e2e        # inside a VS Code host, against a fake router; set VSCODE_TEST_EXECUTABLE to use an installed VS Code
bun run package         # out/ and a .vsix
```
