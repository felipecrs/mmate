import { expect, test } from "bun:test"
import manifest from "../../package.json"
import { changed, closed, configured, install, Position, settings, textDocuments } from "./vscode-stub.ts"

install()
const { excluded } = await import("../../src/exclude.ts")
const { NextEditProvider } = await import("../../src/edits.ts")
const { CompletionProvider } = await import("../../src/completions.ts")

const defaults = manifest.contributes.configuration.properties["mmate.exclude"].default

function document(path: string, text = "const a = 1", scheme = "file") {
  const d = {
    uri: { scheme, path, fsPath: path, toString: () => path, with: (change: { path: string }) => ({ fsPath: change.path }) },
    languageId: "typescript",
    text,
    lineCount: 1,
    getText: () => d.text,
    lineAt: () => ({ text: d.text, range: { end: new Position(0, d.text.length) } }),
    validatePosition: (p: Position) => p,
  }
  return d
}

const token = { isCancellationRequested: false, onCancellationRequested: () => ({ dispose() {} }) }

test("by default, files that hold secrets and VS Code's settings are left out, and code is not", () => {
  settings["mmate.exclude"] = defaults
  for (const path of [
    "/w/.env",
    "/w/api/.env.local",
    "/w/prod.env",
    "/w/certs/server.pem",
    "/home/u/.ssh/id_ed25519",
    "/home/u/.aws/credentials",
    "/w/client_secrets.json",
    "/home/u/.npmrc",
    "/w/.vscode/settings.json",
    "/w/.vscode/mcp.json",
    "C:/Users/u/AppData/Roaming/Code/User/settings.json",
    "/home/u/.config/Code/User/profiles/abc/settings.json",
    "/home/u/.vscode-server/data/Machine/settings.json",
    "/w/app.code-workspace",
    "/w/infra/prod.tfvars",
    "/home/u/.ssh/keys/deploy",
    "/home/u/.codex/auth.json",
    "/w/.claude/settings.local.json",
    "/w/.vscode/launch.json",
    // Windows and macOS ignore case.
    "/w/.ENV",
    "/w/certs/Server.PFX",
    "/w/appsettings.Secrets.json",
    "/w/.VSCode/Settings.json",
    "/w/.mcp.json",
    "/w/mcp.json",
    "/w/.cursor/mcp.json",
    "/home/u/.claude.json",
    "/w/infra/terraform.tfvars.json",
    "/home/u/.local/share/opencode/auth.json",
  ])
    expect([path, excluded(document(path) as never)]).toEqual([path, true])
  for (const path of ["/w/src/env.ts", "/w/src/credentials.ts", "/w/config/settings.json", "/w/package.json", "/w/.github/workflows/secrets.md"])
    expect([path, excluded(document(path) as never)]).toEqual([path, false])
  // A glob that starts at no root matches in any folder; one that does stays there.
  settings["mmate.exclude"] = { "*.TFSTATE": true, "secrets/**": true, "config/prod.yaml": true, ".aws/config": true, "/w/only.txt": true }
  for (const path of ["/w/infra/terraform.tfstate", "/w/secrets/a/b.txt", "/w/app/config/prod.yaml", "/home/u/.aws/config", "/w/only.txt"])
    expect([path, excluded(document(path) as never)]).toEqual([path, true])
  for (const path of ["/w/src/config.yaml", "/x/w/only.txt"]) expect([path, excluded(document(path) as never)]).toEqual([path, false])
  // A default turned off.
  settings["mmate.exclude"] = { ...defaults, "**/{.env*,*.env}": false }
  expect(excluded(document("/w/.env") as never)).toBe(false)
})

test("a left out file is no history, no context and gets no suggestion", async () => {
  settings["mmate.exclude"] = defaults
  // Alike enough to the code to be its neighbor, were it not left out.
  const env = document("/w/.env", "const KEY =")
  const code = document("/w/a.ts")
  const other = document("/w/b.ts")
  textDocuments.splice(0, textDocuments.length, env, code, other)
  const asked: any[] = []
  const router = { edit: async (r: unknown) => (asked.push(r), { edits: [] }), complete: async (r: unknown) => (asked.push(r), { text: "" }) }
  const health = { ok() {}, fail() {} }

  const edits = new NextEditProvider(router as never, health as never)
  edits.track()
  for (const [d, text] of [
    [env, "const KEY = sk-secret"],
    [code, "const a = 2"],
  ] as const) {
    const rangeLength = d.text.length
    d.text = text
    for (const listener of changed) listener({ document: d, contentChanges: [{ rangeOffset: 0, rangeLength, text }] })
  }
  await edits.provideInlineCompletionItems(code as never, new Position(0, 0) as never, {} as never, token as never)
  expect(asked[0].history.map((c: { path: string }) => c.path)).toEqual(["/w/a.ts"])

  const completions = new CompletionProvider(router as never, health as never)
  await completions.provideInlineCompletionItems(other as never, new Position(0, 0) as never, {} as never, token as never)
  expect(asked[1].neighbors.map((n: { path: string }) => n.path)).toEqual(["/w/a.ts"])

  expect(await edits.provideInlineCompletionItems(env as never, new Position(0, 0) as never, {} as never, token as never)).toEqual([])
  expect(await completions.provideInlineCompletionItems(env as never, new Position(0, 0) as never, {} as never, token as never)).toEqual([])
  expect(asked).toHaveLength(2)
  expect(JSON.stringify(asked)).not.toContain("sk-secret")

  // An untitled document may be saved as a file that is left out: what was typed in it goes when it closes.
  const untitled = document("Untitled-1", "", "untitled")
  for (const listener of changed) listener({ document: untitled, contentChanges: [] })
  untitled.text = "sk-scratch"
  for (const listener of changed) listener({ document: untitled, contentChanges: [{ rangeOffset: 0, rangeLength: 0, text: "sk-scratch" }] })
  expect(edits.history.recent().map((c) => c.path)).toEqual(["/w/a.ts", "Untitled-1"])
  for (const listener of closed) listener(untitled)
  expect(edits.history.recent().map((c) => c.path)).toEqual(["/w/a.ts"])

  // A file left out after its edits were recorded takes them with it.
  settings["mmate.exclude"] = { ...defaults, "**/a.ts": true }
  for (const listener of configured) listener({ affectsConfiguration: (key) => key === "mmate.exclude" })
  expect(edits.history.size).toBe(0)
})
