import http from "node:http"
import type { AddressInfo } from "node:net"

/** A stand-in for the mmate router, with the endpoints the extension uses. `seen` records what it was asked. */
export async function fakeRouter() {
  const seen: { path: string; body: any }[] = []
  const models = [
    { handle: "custom/big", id: "claude-opus-4-8", name: "Big", label: "Big (gw)", family: "claude-opus-4.8", provider: "gw", context: 200_000, maxOutput: 32_000, vision: true },
    { handle: "custom/quick", id: "claude-haiku-4-5", name: "Quick", label: "Quick (gw)", family: "claude-haiku-4.5", provider: "gw", context: 100_000, maxOutput: 8_000, vision: false },
  ]
  const server = http.createServer(async (req, res) => {
    const chunks: Buffer[] = []
    for await (const c of req) chunks.push(c as Buffer)
    const text = Buffer.concat(chunks).toString()
    const body = text ? JSON.parse(text) : undefined
    const path = req.url ?? ""
    seen.push({ path, body })
    const json = (v: unknown) => (res.writeHead(200, { "content-type": "application/json" }), res.end(JSON.stringify(v)))
    if (path === "/__healthz") return json({ ok: true })
    if (path === "/__register") return void res.writeHead(200) // held open, as the real router does
    if (path === "/__models") return json(models)
    if (path === "/__vscode/plan") {
      const ask = "Big (gw) (mmate)"
      const quick = "Quick (gw) (mmate)"
      return json({
        roles: { ask: "custom/big", implement: "custom/big", explore: "custom/quick", search: "custom/quick", execution: "custom/quick", completion: "custom/quick", nes: "custom/quick" },
        models,
        settings: [
          { key: "chat.defaultModel", label: "Default chat model", detail: "custom/big", value: ask },
          { key: "github.copilot.chat.askAgent.model", label: "Ask agent", detail: "custom/big", value: ask },
          { key: "github.copilot.chat.exploreAgent.model", label: "Explore subagent", detail: "custom/quick", value: quick },
          { key: "mmate.completions.model", label: "Inline completions", detail: "custom/quick", value: "custom/quick" },
          { key: "github.copilot.chat.modelCapabilityOverrides", label: "Model families", detail: "", value: { "custom/big": { family: "claude-opus-4.8" }, "custom/quick": { family: "claude-haiku-4.5" } } },
        ],
      })
    }
    if (path === "/__edit") return json({ model: "quick", cached: false, edits: [{ startLine: body.window.startLine + 1, endLine: body.window.startLine + 2, lines: ["const b = 2"] }] })
    if (path === "/__complete") return json({ text: "completed()", model: body.model ?? "quick", cached: false })
    if (path === "/v1/messages") {
      res.writeHead(200, { "content-type": "text/event-stream" })
      const events = JSON.stringify(body).includes("use a tool")
        ? [
            { type: "content_block_start", index: 0, content_block: { type: "tool_use", id: "t1", name: "lookup" } },
            { type: "content_block_delta", index: 0, delta: { type: "input_json_delta", partial_json: '{"q":"x"}' } },
            { type: "content_block_stop", index: 0 },
          ]
        : [{ type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "hello from mmate" } }]
      for (const e of events) res.write(`data: ${JSON.stringify(e)}\n\n`)
      return void res.end()
    }
    res.writeHead(404).end()
  })
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r))
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, seen, close: () => server.close() }
}
