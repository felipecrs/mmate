# ADR 0020: The dashboard is the interface, and the VS Code extension moves to WebAssembly

Status: accepted (2026-12-10). Both stages are built.

## Context

mmate had two interfaces that did the same job: a settings panel in the VS Code extension and, since
[ADR 0019](0019-terminal-dashboard.md), a terminal dashboard. Two places to choose models means two
places to keep right. The extension also cannot work alone: it starts the `mmate` program, so it needs
mmate installed first, and it cannot run in VS Code for the Web at all. VS Code's Agents window, the
other new place a model can be used, was not covered.

## Decision

1. **The dashboard is the one interface.** It gains a Setup tab (install or remove each connection,
   apply VS Code's recommended settings) next to Live, Sessions, Models, Log and Health. The extension
   loses its webview panel; **Open Dashboard** runs `mmate` in an editor tab.
2. **The extension's core becomes WebAssembly, not a platform-specific VSIX.** A VSIX per platform
   with the binary inside (`vsce --target`) works on the desktop but never in the browser, and
   multiplies the release. WebAssembly runs in the desktop extension host and in the web one, from one
   package.
3. **Logic moves from TypeScript to Rust, behind a small boundary.** The Rust core takes JSON and
   returns JSON: it builds the upstream request for a model, translates the reply and its stream back,
   builds completion and next edit prompts, and trims their answers. The extension keeps only what
   VS Code requires: the providers, the status bar, the settings it writes and `fetch`.
4. **The extension declares support for the Agents window**
   (`capabilities.agentsWindow.supported`), has no view, webview or status bar contribution point,
   and the recommended settings turn on `chat.agentHost.byokModels.enabled`.

## Evidence

- **Web extension host.** It is a browser WebWorker with a `browser` entry point: no child
  processes, no sockets, `fetch` only (and so CORS), and it runs only JavaScript and WebAssembly
  ([Web Extensions](https://code.visualstudio.com/api/extension-guides/web-extensions)). A router
  that listens on a port cannot run there; a core that is only logic can.
- **Platform-specific extensions** exist for native binaries (`win32-x64`, `linux-arm64`, ... and
  `web`, [Publishing Extensions](https://code.visualstudio.com/api/working-with-extensions/publishing-extension)),
  and a platform VSIX would not load in the browser.
- **The toolchain.** VS Code's own way is the component model (`wit-bindgen`, `wit2ts`,
  `@vscode/wasm-component-model`), whose calls into the host are synchronous and cost a worker round
  trip each ([Using WebAssembly for Extension Development, part two](https://code.visualstudio.com/blogs/2024/06/07/wasm-part2)).
  The mainstream way is `wasm32-unknown-unknown` with `wasm-bindgen`; `wasm-pack` was archived in July
  2025, so the recipe is `cargo build`, `wasm-bindgen-cli`, `wasm-opt`
  ([Life after wasm-pack](https://nickb.dev/blog/life-after-wasm-pack-an-opinionated-deconstruction/)).
  The core is string in, string out, so plain `wasm-bindgen` is enough and the component model's typed
  interfaces would add cost for no gain.
- **A spike, measured.** `src/translate/chat.rs` (unmodified) built for `wasm32-unknown-unknown`
  with `wasm-bindgen` 0.2.130 and ran under Node: an Anthropic Messages request became an OpenAI chat
  body, and a chat SSE stream became the Anthropic events (`message_start` ... `message_stop`, with
  usage). The module is 112 KB before `wasm-opt`.
- **Agents window.** An extension without declared support must have no executable code to run
  there; `capabilities.agentsWindow.supported` declares it, and views, debuggers, status bar items and
  walkthroughs are the contribution points it lacks
  ([extensionManifestPropertiesService.ts](https://github.com/microsoft/vscode/blob/main/src/vs/workbench/services/extensions/common/extensionManifestPropertiesService.ts)).
  Models from a language model provider reach it through VS Code's BYOK path
  (`chat.agentHost.byokModels.enabled`,
  [Configure the Agents window](https://code.visualstudio.com/docs/agents/run/agents-window-configuration)).
  Its Claude harness does not read `ANTHROPIC_BASE_URL`
  ([microsoft/vscode#334169](https://github.com/microsoft/vscode/issues/334169)), so pointing Claude at
  the router is not an option there.

## Consequences

- **In the browser the extension calls providers directly.** There is no router, so it reaches only
  providers that answer cross-origin requests (OpenAI-style APIs and OpenRouter do; Anthropic does
  with `anthropic-dangerous-direct-browser-access`). The ChatGPT login and opencode's models cannot
  work there. Its keys live in VS Code's secret storage and its config in a setting. On the desktop
  nothing is lost: the same core reads the config file.
- **The router stays** for Claude Code, Codex and Copilot CLI, which need an address to talk to.
- **The Rust crate splits.** The pure parts (config types, translation, prompts, the settings plan)
  move into a core that builds for native and for WebAssembly without tokio, axum, reqwest or the
  filesystem; the native crate depends on it. `config.rs` is tangled with harness and opencode code, so
  that is the bulk of stage 2.
- **Stage 1:** the Setup tab, the thin extension (no panel, Open Dashboard, Agents window declared, BYOK
  setting), the documentation.
- **Stage 2:** the library builds without its `native` feature for `wasm32-unknown-unknown` (CI keeps it so);
  `mmate-wasm` exposes it as JSON in, JSON out; the extension has a `CoreBackend` next to the router and
  picks one (`mmate.mode`); one VSIX has a desktop bundle and a `browser` bundle (both CommonJS, because the
  web host refuses a package of type `module`). The 538 KB module is not yet through `wasm-opt`.
- **Measured:** the extension's tests run in real VS Code on the desktop (router and standalone) and in a
  web extension host (`--extensionDevelopmentKind=web`: no `process`, the core loaded from the VSIX, a CORS
  preflight and a request with the browser header, a streamed reply through the core).
- **Not done:** `@vscode/test-web` in a real browser (vscode.dev) and the router's discovery cache and
  opencode models as inputs of the core, which would let the core serve what the router does.
- **Not decided here:** a Marketplace listing, which makes "install the extension and it works" real
  for people who have never heard of mmate.
