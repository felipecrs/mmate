import http from "node:http"
import type { AddressInfo } from "node:net"

/** A stand-in for the mmate router, with the endpoints the extension uses. `seen` records what it was asked. */
export async function fakeRouter() {
  const seen: { path: string; body: any; agent?: string }[] = []
  // What the real router answers for two of your models (captured from `mmate start`).
  const models = [
    { handle: "big", id: "claude-opus-5-5", name: "Big", label: "Big · big", family: "claude-opus-5.5", provider: "gw", context: 200_000, maxOutput: 32_000, vision: true },
    { handle: "quick", id: "claude-haiku-5-5", name: null, label: "claude-haiku-5-5 · quick", family: "claude-haiku-5.5", provider: "gw", context: 100_000, maxOutput: null, vision: false },
  ]
  const server = http.createServer(async (req, res) => {
    const chunks: Buffer[] = []
    for await (const c of req) chunks.push(c as Buffer)
    const text = Buffer.concat(chunks).toString()
    const body = text ? JSON.parse(text) : undefined
    const path = req.url ?? ""
    seen.push({ path, body, agent: req.headers["user-agent"] })
    const json = (v: unknown) => (res.writeHead(200, { "content-type": "application/json" }), res.end(JSON.stringify(v)))
    if (path === "/__healthz") return json({ ok: true })
    if (path === "/__register") return void res.writeHead(200) // held open, as the real router does
    if (path === "/__models") return json(models)
    if (path === "/__vscode/plan") {
      const big = "Big · big (mmate)"
      const quick = "claude-haiku-5-5 · quick (mmate)"
      return json({
        roles: { chat: "big", completions: "quick", execution: "quick", explore: "quick", implement: "big", nextEdit: "quick", search: "quick" },
        models,
        // The extension's own model settings are left out: they would only repeat `roles`.
        settings: [
          { key: "chat.defaultModel", label: "Default chat model", detail: "big", value: big },
          { key: "github.copilot.chat.askAgent.model", label: "Ask agent", detail: "big", value: big },
          { key: "github.copilot.chat.exploreAgent.model", label: "Explore subagent", detail: "quick", value: quick },
          { key: "github.copilot.chat.modelCapabilityOverrides", label: "Model families", detail: "", value: { "big": { family: "claude-opus-5.5" }, "quick": { family: "claude-haiku-5.5" } } },
        ],
      })
    }
    if (path === "/__edit") return json({ model: "quick", cached: false, edits: [{ startLine: body.window.startLine + 1, endLine: body.window.startLine + 2, lines: ["const b = 2"] }] })
    // The real router's answer when the provider's key is missing.
    if (path === "/__complete" && body.prefix.includes("fail me"))
      return void res.writeHead(401, { "content-type": "application/json" }).end(JSON.stringify({ type: "error", error: { type: "api_error", message: "mmate: NOPE_KEY is not set in the router's environment" } }))
    if (path === "/__complete") return json({ text: "completed()", model: body.model ?? "quick", cached: false })
    if (path === "/v1/messages") {
      res.writeHead(200, { "content-type": "text/event-stream" })
      // A call the model was writing when it reached its output limit.
      const events = JSON.stringify(body).includes("cut me")
        ? [
            { type: "content_block_start", index: 0, content_block: { type: "tool_use", id: "t2", name: "lookup" } },
            { type: "content_block_delta", index: 0, delta: { type: "input_json_delta", partial_json: '{"q":"unfin' } },
            { type: "content_block_stop", index: 0 },
            { type: "message_delta", delta: { stop_reason: "max_tokens" } },
          ]
        : JSON.stringify(body).includes("use a tool")
        ? [
            { type: "content_block_start", index: 0, content_block: { type: "tool_use", id: "t1", name: "lookup" } },
            { type: "content_block_delta", index: 0, delta: { type: "input_json_delta", partial_json: '{"q":"x"}' } },
            { type: "content_block_stop", index: 0 },
            { type: "message_delta", delta: { stop_reason: "tool_use" } },
            { type: "message_stop" },
          ]
        : [
            { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "hello from mmate" } },
            { type: "message_delta", delta: { stop_reason: "end_turn" } },
            { type: "message_stop" },
          ]
      for (const e of events) res.write(`data: ${JSON.stringify(e)}\n\n`)
      return void res.end()
    }
    res.writeHead(404).end()
  })
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r))
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, seen, close: () => server.close() }
}
