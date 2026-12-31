import assert from "node:assert/strict"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import * as vscode from "vscode"
import type { Api } from "../../src/extension.ts"
import { fakeRouter } from "./fake-router.ts"

const wait = async <T>(what: string, get: () => Promise<T | undefined> | T | undefined, ms = 20_000): Promise<T> => {
  const until = Date.now() + ms
  for (;;) {
    const v = await get()
    if (v) return v
    if (Date.now() > until) assert.fail(`${what} did not happen within ${ms} ms`)
    await new Promise((r) => setTimeout(r, 200))
  }
}

suite("mmate", () => {
  let router: Awaited<ReturnType<typeof fakeRouter>>
  let api: Api

  suiteSetup(async () => {
    router = await fakeRouter()
    await vscode.workspace.getConfiguration("mmate").update("url", router.url, vscode.ConfigurationTarget.Global)
    const extension = vscode.extensions.getExtension<Api>("felipecrs.mmate")
    assert.ok(extension, "the extension under test is not loaded")
    api = await extension.activate()
  })

  suiteTeardown(async () => {
    await vscode.workspace.getConfiguration("mmate").update("url", undefined, vscode.ConfigurationTarget.Global)
    router.close()
  })

  test("registers its commands, its provider and its settings", async () => {
    const commands = await vscode.commands.getCommands(true)
    const contributes = vscode.extensions.getExtension("felipecrs.mmate")!.packageJSON.contributes
    // Every command the palette shows runs; `mmate.menu` (the status bar's menu) is registered but kept out of the palette.
    for (const c of [...contributes.commands.map((c: { command: string }) => c.command), "mmate.menu"]) assert.ok(commands.includes(c), c)
    assert.equal(contributes.languageModelChatProviders[0].vendor, "mmate")
  })

  test("it declares support for the Agents window, and has no webview, view or status bar contribution that window lacks", () => {
    const manifest = vscode.extensions.getExtension("felipecrs/mmate".replace("/", "."))!.packageJSON
    assert.equal(manifest.capabilities.agentsWindow.supported, true)
    for (const point of ["views", "viewsContainers", "viewsWelcome", "statusBarItems", "walkthroughs", "debuggers"]) assert.equal(manifest.contributes[point], undefined, point)
  })

  test("Open Dashboard runs mmate in a terminal, once", async () => {
    const named = () => vscode.window.terminals.filter((t) => t.name === "mmate")
    await vscode.commands.executeCommand("mmate.openDashboard")
    await wait("the terminal", async () => (named().length === 1 ? true : undefined))
    await vscode.commands.executeCommand("mmate.openDashboard")
    assert.equal(named().length, 1, "a second call shows the open dashboard")
    for (const t of named()) t.dispose()
  })

  test("the router's models appear in the chat model picker, each as its family", async () => {
    const models = await wait("the models", async () => {
      const m = await vscode.lm.selectChatModels({ vendor: "mmate" })
      return m.length === 2 ? m : undefined
    })
    const big = models.find((m) => m.id === "big")!
    assert.equal(big.family, "claude-opus-5.5")
    // The model is in the name, so two models of one name stay apart in the picker.
    assert.equal(big.name, "Big · big")
    assert.equal(big.maxInputTokens, 200_000 - 32_000)
  })

  test("a chat request streams text and tool calls back", async () => {
    const [model] = await vscode.lm.selectChatModels({ vendor: "mmate", id: "big" })
    assert.ok(model)
    const text: string[] = []
    const first = await model.sendRequest([vscode.LanguageModelChatMessage.User("hi")], {}, new vscode.CancellationTokenSource().token)
    for await (const part of first.stream) if (part instanceof vscode.LanguageModelTextPart) text.push(part.value)
    assert.equal(text.join(""), "hello from mmate")

    const calls: vscode.LanguageModelToolCallPart[] = []
    const second = await model.sendRequest(
      [vscode.LanguageModelChatMessage.User("use a tool")],
      { tools: [{ name: "lookup", description: "d", inputSchema: { type: "object" } }] },
      new vscode.CancellationTokenSource().token,
    )
    for await (const part of second.stream) if (part instanceof vscode.LanguageModelToolCallPart) calls.push(part)
    assert.deepEqual([calls[0]?.name, calls[0]?.input], ["lookup", { q: "x" }])
    // The router tells VS Code's requests from the other harnesses' by this.
    assert.equal(router.seen.filter((s) => s.path === "/v1/messages").at(-1)!.agent, "mmate-vscode")
    const sent = router.seen.filter((s) => s.path === "/v1/messages").at(-1)!.body
    assert.equal(sent.model, "big")
    assert.equal(sent.tools[0].name, "lookup")
  })

  test("a chat asks for the model's output limit and keeps a tool's image, and a call cut at that limit is an error", async () => {
    const [model] = await vscode.lm.selectChatModels({ vendor: "mmate", id: "big" })
    const token = new vscode.CancellationTokenSource().token
    const reply = await model!.sendRequest(
      [
        vscode.LanguageModelChatMessage.User("look"),
        vscode.LanguageModelChatMessage.Assistant([new vscode.LanguageModelToolCallPart("c1", "screenshot", {})]),
        vscode.LanguageModelChatMessage.User([new vscode.LanguageModelToolResultPart("c1", [vscode.LanguageModelDataPart.image(new Uint8Array([1, 2]), "image/png")])]),
      ],
      {},
      token,
    )
    for await (const _ of reply.stream);
    const sent = router.seen.filter((s) => s.path === "/v1/messages").at(-1)!.body
    assert.equal(sent.max_tokens, 32_000)
    assert.deepEqual(sent.messages[2].content[0].content, [{ type: "image", source: { type: "base64", media_type: "image/png", data: "AQI=" } }])

    const calls: unknown[] = []
    await assert.rejects(async () => {
      const cut = await model!.sendRequest([vscode.LanguageModelChatMessage.User("cut me")], { tools: [{ name: "lookup", description: "d", inputSchema: { type: "object" } }] }, token)
      for await (const part of cut.stream) if (part instanceof vscode.LanguageModelToolCallPart) calls.push(part)
    }, /output limit/)
    assert.deepEqual(calls, [])
  })

  test("an inline completion asks the router with the text around the cursor and the open files like it", async () => {
    await vscode.workspace.openTextDocument({ language: "typescript", content: "export function completed() { return parseConfig(text) }" })
    const doc = await vscode.workspace.openTextDocument({ language: "typescript", content: "const a = parseConfig(text)\nconst b = \nconst c = 1\n" })
    const items = await api.completions.provideInlineCompletionItems(
      doc,
      new vscode.Position(1, 10),
      { triggerKind: vscode.InlineCompletionTriggerKind.Automatic, selectedCompletionInfo: undefined } as vscode.InlineCompletionContext,
      new vscode.CancellationTokenSource().token,
    )
    assert.equal(items[0]?.insertText, "completed()")
    assert.equal(router.seen.filter((s) => s.path === "/__complete").at(-1)!.agent, "mmate-vscode")
    const sent = router.seen.filter((s) => s.path === "/__complete").at(-1)!.body
    assert.equal(sent.prefix, "const a = parseConfig(text)\nconst b = ")
    assert.equal(sent.suffix, "\nconst c = 1\n")
    assert.equal(sent.language, "typescript")
    assert.equal(sent.multiline, true)
    assert.equal(sent.neighbors.length, 1)
  })

  test("a next edit suggestion follows the user's change and shows the lines the router predicts, as an inline edit", async () => {
    const doc = await vscode.workspace.openTextDocument({ language: "typescript", content: "let a = 1\nlet b = 2\nlet c = 3\n" })
    await vscode.window.showTextDocument(doc)
    const call = () =>
      api.nextEdits.provideInlineCompletionItems(
        doc,
        new vscode.Position(0, 9),
        { triggerKind: vscode.InlineCompletionTriggerKind.Automatic, selectedCompletionInfo: undefined } as vscode.InlineCompletionContext,
        new vscode.CancellationTokenSource().token,
      )
    // The user turns `let` into `const` on the first line.
    const edit = new vscode.WorkspaceEdit()
    edit.replace(doc.uri, new vscode.Range(0, 0, 0, 3), "const")
    await vscode.workspace.applyEdit(edit)
    const [item] = (await call()) as (vscode.InlineCompletionItem & { isInlineEdit?: boolean })[]
    assert.ok(item, "no suggestion")
    assert.equal(item.isInlineEdit, true)
    assert.equal(item.insertText, "const b = 2\n")
    assert.deepEqual([item.range?.start.line, item.range?.end.line], [1, 2])
    assert.equal(router.seen.filter((s) => s.path === "/__edit").at(-1)!.agent, "mmate-vscode")
    const sent = router.seen.filter((s) => s.path === "/__edit").at(-1)!.body
    assert.deepEqual(sent.history.at(-1), { path: sent.path, line: 0, before: "let a = 1", after: "const a = 1" })
    assert.equal(sent.window.text.split("\n")[0], "const a = 1")
    assert.deepEqual(sent.cursor, { line: 0, character: 9 })
  })

  test("one command points VS Code's settings at the recommended models, and skips what this VS Code does not have", async () => {
    // A completion model chosen earlier: the recommendation clears it, so the router's model for the job applies again.
    await vscode.workspace.getConfiguration("mmate.completions").update("model", "big", vscode.ConfigurationTarget.Global)
    // No Copilot Chat takes part in these tests, so its settings are not registered: they are skipped, not an error.
    const skipped = (await vscode.commands.executeCommand("mmate.useRecommended")) as string[]
    assert.ok(skipped.includes("github.copilot.chat.askAgent.model"), `${skipped}`)
    const inspect = (key: string) => vscode.workspace.getConfiguration("mmate").inspect(key)?.globalValue
    assert.deepEqual([inspect("completions.model"), inspect("nextEdit.model")], [undefined, undefined])
    await wait("the router's completion model", () => api.completions.modelInfo.currentModelId === "quick" || undefined)
  })

  test("the status bar shows the completion model, and turns yellow after three failed completions", async () => {
    await wait("the completion model", () => api.status.text.includes("quick") || undefined)
    await vscode.workspace.getConfiguration("mmate.completions").update("model", "big", vscode.ConfigurationTarget.Global)
    await wait("the chosen model", () => api.status.text.includes("big") || undefined)
    // The setting wins over the router recommendation (quick).
    assert.equal(api.completions.modelInfo.currentModelId, "big")
    const doc = await vscode.workspace.openTextDocument({ language: "typescript", content: "fail me " })
    const ask = () =>
      api.completions.provideInlineCompletionItems(
        doc,
        new vscode.Position(0, 8),
        { triggerKind: vscode.InlineCompletionTriggerKind.Automatic, selectedCompletionInfo: undefined } as vscode.InlineCompletionContext,
        new vscode.CancellationTokenSource().token,
      )
    for (let i = 0; i < 3; i++) assert.deepEqual(await ask(), [])
    assert.ok(api.status.backgroundColor, "the status bar is not yellow")
    assert.match(String(api.status.tooltip), /NOPE_KEY is not set/)
    await vscode.workspace.getConfiguration("mmate.completions").update("model", undefined, vscode.ConfigurationTarget.Global)
  })

  test("files that hold secrets get no completion and are no context or history", async () => {
    const dir = mkdtempSync(join(tmpdir(), "mmate-secrets-"))
    mkdirSync(join(dir, ".vscode"))
    const file = async (name: string, content: string) => {
      writeFileSync(join(dir, name), content)
      return vscode.workspace.openTextDocument(vscode.Uri.file(join(dir, name)))
    }
    const type = async (doc: vscode.TextDocument, text: string) => {
      const edit = new vscode.WorkspaceEdit()
      edit.insert(doc.uri, new vscode.Position(0, 0), text)
      await vscode.workspace.applyEdit(edit)
    }
    const asked = () => router.seen.filter((s) => s.path === "/__edit" || s.path === "/__complete")
    const complete = (doc: vscode.TextDocument) =>
      api.completions.provideInlineCompletionItems(
        doc,
        // The end of the line: the open files most like the text before the cursor come with the request.
        doc.lineAt(0).range.end,
        { triggerKind: vscode.InlineCompletionTriggerKind.Automatic, selectedCompletionInfo: undefined } as vscode.InlineCompletionContext,
        new vscode.CancellationTokenSource().token,
      )
    const env = await file(".env", "KEY=\n")
    await file(join(".vscode", "settings.json"), '{ "parseSettings.apiKey": "sk-settings" }\n')
    const code = await file("a.ts", "const parsed = parseSettings(apiKey)\n")
    const other = await file("b.jsonc", '{ "parseSettings.apiKey": "" }\n')
    await type(env, "sk-typed")
    await type(code, "// x\n")
    await api.nextEdits.provideInlineCompletionItems(
      code,
      new vscode.Position(0, 0),
      { triggerKind: vscode.InlineCompletionTriggerKind.Automatic, selectedCompletionInfo: undefined } as vscode.InlineCompletionContext,
      new vscode.CancellationTokenSource().token,
    )
    assert.ok(asked().at(-1)!.body.history.length)
    assert.doesNotMatch(JSON.stringify(asked().at(-1)!.body), /sk-typed|\.env/)
    await complete(other)
    assert.doesNotMatch(JSON.stringify(asked().at(-1)!.body), /sk-settings/)

    // Each default, by VS Code's own globs: no request at all for a file that is left out.
    const left = [
      ".env",
      ".env.local",
      "prod.env",
      "certs/server.pem",
      ".ssh/id_ed25519",
      ".ssh/deploy",
      ".aws/credentials",
      "client_secrets.json",
      ".npmrc",
      ".kube/config",
      ".docker/config.json",
      ".vscode/settings.json",
      ".vscode/mcp.json",
      "Code/User/settings.json",
      "Code/User/profiles/abc/settings.json",
      "data/Machine/settings.json",
      "app.code-workspace",
      "infra/prod.tfvars",
      ".ssh/keys/deploy",
      ".codex/auth.json",
      ".claude/settings.local.json",
      ".vscode/launch.json",
      ".ENV",
      "certs/Server.PFX",
      "appsettings.Secrets.json",
      ".VSCode/Settings.json",
      ".mcp.json",
      ".cursor/mcp.json",
      "mcp.json",
      ".claude.json",
      "infra/terraform.tfvars.json",
      "opencode/auth.json",
    ]
    const sent = ["src/env.ts", "src/credentials.ts", "config/settings.json", "package.json"]
    for (const [paths, requests] of [[left, 0], [sent, 1]] as const)
      for (const path of paths) {
        const doc = await vscode.workspace.openTextDocument(vscode.Uri.from({ scheme: "untitled", path: `/w/${path}` }))
        const before = asked().length
        await complete(doc)
        assert.equal(asked().length - before, requests, path)
      }

    // What was typed in an untitled document, which may be saved as a file that is left out, goes when it closes, as
    // saving does. VS Code empties it first, which of more than one line is another edit that holds the whole text.
    const scratch = await vscode.workspace.openTextDocument(vscode.Uri.file(join(dir, "scratch.txt")).with({ scheme: "untitled" }))
    await type(scratch, "sk-scratch\nmore\n")
    assert.ok(api.nextEdits.history.recent().some((c) => c.after.includes("sk-scratch")))
    const closed = new Promise<void>((resolve) => vscode.workspace.onDidCloseTextDocument((d) => d === scratch && resolve()))
    await scratch.save()
    await closed
    assert.doesNotMatch(JSON.stringify(api.nextEdits.history.recent()), /sk-scratch/)

    // The setting turns a default off, and keeps the others, and a glob with no `/` names a file anywhere.
    const settings = vscode.workspace.getConfiguration("mmate")
    await settings.update("exclude", { "**/{.env*,*.env}": false, "*.tfstate": true, "secrets/**": true }, vscode.ConfigurationTarget.Global)
    try {
      let before = asked().length
      await complete(env)
      assert.equal(asked().length - before, 1)
      before = asked().length
      await complete(await vscode.workspace.openTextDocument(vscode.Uri.file(join(dir, ".vscode", "settings.json"))))
      for (const path of ["/w/infra/terraform.tfstate", "/w/secrets/db/password.txt"]) await complete(await vscode.workspace.openTextDocument(vscode.Uri.from({ scheme: "untitled", path })))
      assert.equal(asked().length - before, 0)
    } finally {
      await settings.update("exclude", undefined, vscode.ConfigurationTarget.Global)
    }
  })

  test("without a router the extension reaches the models itself, from mmate.config, through the WebAssembly core", async () => {
    const settings = vscode.workspace.getConfiguration("mmate")
    const global = vscode.ConfigurationTarget.Global
    // A provider that speaks the Anthropic API is the fake router, which answers /v1/messages.
    const config = { sources: { codex: false, opencode: false }, providers: { fake: { api: "messages", baseUrl: router.url } }, models: { solo: { provider: "fake", id: "claude-solo", context: 100000 } } }
    await settings.update("mode", "standalone", global)
    await settings.update("config", JSON.stringify(config), global)
    try {
      const models = await wait("the model of mmate.config", async () => {
        const m = await vscode.lm.selectChatModels({ vendor: "mmate" })
        return m.length === 1 && m[0]!.id === "solo" ? m : undefined
      })
      assert.equal(api.backend.using, "standalone")
      const reply = await models[0]!.sendRequest([vscode.LanguageModelChatMessage.User("hi")], {}, new vscode.CancellationTokenSource().token)
      const text: string[] = []
      for await (const part of reply.stream) if (part instanceof vscode.LanguageModelTextPart) text.push(part.value)
      assert.equal(text.join(""), "hello from mmate")
      // What went to the provider is what the core built: the model's own id.
      assert.equal(router.seen.at(-1)!.body.model, "claude-solo")
    } finally {
      await settings.update("mode", undefined, global)
      await settings.update("config", undefined, global)
      api.core.reload()
      api.backend.reset()
    }
  })
})
