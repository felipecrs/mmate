import assert from "node:assert/strict"
import { writeFileSync, mkdtempSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import * as vscode from "vscode"
import type { Api } from "../../src/extension.ts"

// Starts a real router from inside the VS Code host, the way the extension does when none runs. Needs the program:
// MMATE_BIN names it (CI builds it; locally `cargo build`), and the test is skipped without it.
const bin = process.env.MMATE_BIN

suite("mmate router start", () => {
  test("starts the router itself when none answers, from the recorded or configured binary", async function () {
    if (!bin) return this.skip()
    const port = 18700 + Math.floor(Math.random() * 200)
    const dir = mkdtempSync(join(tmpdir(), "mmate-e2e-"))
    const config = join(dir, "config.jsonc")
    writeFileSync(config, JSON.stringify({ listen: { port }, auditLog: "", harnesses: { codex: { login: false } }, providers: { p: { format: "anthropic", baseUrl: "http://127.0.0.1:9" } }, models: { m: { provider: "p", id: "x" } } }))
    process.env.MMATE_CONFIG = config
    process.env.MMATE_STATE = dir
    const settings = vscode.workspace.getConfiguration("mmate")
    await settings.update("url", `http://127.0.0.1:${port}`, vscode.ConfigurationTarget.Global)
    await settings.update("binary", bin, vscode.ConfigurationTarget.Global)
    try {
      const api = await vscode.extensions.getExtension<Api>("felipecrs.mmate")!.activate()
      const models = await api.router.models()
      assert.deepEqual(models.map((m) => m.handle), ["m"])
    } finally {
      await settings.update("url", undefined, vscode.ConfigurationTarget.Global)
      await settings.update("binary", undefined, vscode.ConfigurationTarget.Global)
    }
  })
})
