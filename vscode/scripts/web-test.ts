// The extension in a web extension host: a browser worker with no Node, which is what VS Code for the Web runs. VS Code
// desktop can start one (`--extensionDevelopmentKind=web`), so no browser needs downloading.
//
//   bun scripts/web-test.ts        (VSCODE_TEST_EXECUTABLE names an installed VS Code; else the stable one is downloaded)
//
// It serves a provider that speaks the Anthropic API with the CORS headers a page needs, points the extension at it through
// the setting `mmate.config`, and the test in the host asks its model for a reply.

import { runTests } from "@vscode/test-electron"
import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs"
import { createServer } from "node:http"
import type { AddressInfo } from "node:net"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"

await Bun.$`bun scripts/build.ts`.quiet()
await Bun.build({ entrypoints: ["test/web/index.ts"], outdir: "out/web-test", naming: "index.js", format: "cjs", target: "browser", external: ["vscode"], throw: true })

const seen: string[] = []
let sent = ""
const server = createServer((req, res) => {
  const cors = {
    "access-control-allow-origin": "*",
    "access-control-allow-headers": req.headers["access-control-request-headers"] ?? "*",
    "access-control-allow-methods": "POST, OPTIONS",
  }
  seen.push(`${req.method} ${req.url} ${req.headers["anthropic-dangerous-direct-browser-access"] ?? ""}`)
  if (req.method === "OPTIONS") return void res.writeHead(204, cors).end()
  req.on("data", (d) => (sent += d))
  req.on("end", () => {
    res.writeHead(200, { ...cors, "content-type": "text/event-stream" })
    for (const e of [{ type: "message_start", message: { id: "m", type: "message", role: "assistant", content: [], model: "claude-solo", usage: { input_tokens: 1, output_tokens: 0 } } }, { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } }, { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "hello from the web" } }, { type: "content_block_stop", index: 0 }, { type: "message_stop" }])
      res.write(`event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`)
    res.end()
  })
})
await new Promise<void>((r) => server.listen(0, "127.0.0.1", r))
const url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`

const data = mkdtempSync(join(tmpdir(), "mmate-web-"))
mkdirSync(join(data, "User"), { recursive: true })
writeFileSync(
  join(data, "User", "settings.json"),
  JSON.stringify({
    "mmate.mode": "standalone",
    "mmate.config": JSON.stringify({ sources: { codex: false, opencode: false }, providers: { fake: { api: "messages", baseUrl: url } }, models: { solo: { provider: "fake", id: "claude-solo", context: 100000 } } }),
  }),
)

try {
  await runTests({
    ...(process.env.VSCODE_TEST_EXECUTABLE ? { vscodeExecutablePath: process.env.VSCODE_TEST_EXECUTABLE } : {}),
    extensionDevelopmentPath: resolve("."),
    extensionTestsPath: resolve("out/web-test/index.js"),
    launchArgs: ["--extensionDevelopmentKind=web", "--enable-proposed-api", "felipecrs.mmate", "--disable-extensions", "--disable-gpu", "--user-data-dir", data],
  })
  console.log(`provider saw: ${seen.join(" | ")}`)
  if (!sent.includes('"data":"iVBORw=="')) throw new Error("the provider never got the tool's image")
} finally {
  server.close()
}
