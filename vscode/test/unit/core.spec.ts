import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { Auto } from "../../src/backend.ts"
import { CoreBackend } from "../../src/core.ts"
import type { Backend } from "../../src/mmate.ts"

// The real WebAssembly core (`bun scripts/wasm.ts` builds it), with a provider that speaks the chat API and a stand-in `fetch`.
const CONFIG = `{ // comments are fine
  "sources": { "codex": false, "opencode": false },
  "providers": { "or": { "api": "chat", "baseUrl": "https://provider.test/v1", "auth": { "env": "OR_KEY" } } },
  "models": { "big": { "provider": "or", "id": "vendor/big", "context": 200000 }, "fast": { "provider": "or", "id": "vendor/mini" } } }`

const sse = (...chunks: object[]) => [...chunks.map((c) => `data: ${JSON.stringify(c)}\n\n`), "data: [DONE]\n\n"].join("")

function backend(reply: (url: string, init: RequestInit) => Response, secrets: Record<string, string> = { OR_KEY: "sk-test" }, config = CONFIG) {
  const seen: { url: string; headers: Record<string, string>; body: any }[] = []
  const b = new CoreBackend({
    wasm: async () => readFileSync(new URL("../../wasm/mmate_wasm_bg.wasm", import.meta.url)),
    config: async () => config,
    secret: async (n) => secrets[n],
    fetch: (async (url: string, init: RequestInit) => {
      seen.push({ url, headers: init.headers as Record<string, string>, body: JSON.parse(init.body as string) })
      return reply(url, init)
    }) as unknown as typeof fetch,
  })
  return { b, seen }
}

test("the models are the config's, described for VS Code", async () => {
  const { b } = backend(() => new Response(""))
  expect((await b.models()).map((m) => [m.handle, m.id, m.context])).toEqual([
    ["big", "vendor/big", 200000],
    ["fast", "vendor/mini", null],
  ])
  const plan = await b.plan()
  expect(plan.roles.chat).toBe("big")
  expect(plan.roles.completions).toBe("fast")
  expect((await b.keys()).map((k) => k.name)).toEqual(["OR_KEY"])
})

test("a chat request goes to the provider in its API with its key, and its stream comes back as Anthropic's", async () => {
  const { b, seen } = backend(
    () => new Response(sse({ id: "c1", choices: [{ delta: { role: "assistant", content: "Hel" }, index: 0 }] }, { id: "c1", choices: [{ delta: { content: "lo" }, index: 0, finish_reason: "stop" }], usage: { prompt_tokens: 3, completion_tokens: 2 } })),
  )
  const res = await b.messages({ model: "big", max_tokens: 20, stream: true, messages: [{ role: "user", content: "hi" }] }, new AbortController().signal)
  const text = await res.text()
  expect(seen[0]!.url).toBe("https://provider.test/v1/chat/completions")
  expect(seen[0]!.headers.authorization).toBe("Bearer sk-test")
  expect(seen[0]!.headers["user-agent"]).toBeUndefined()
  expect(seen[0]!.body.model).toBe("vendor/big")
  expect(text).toContain("event: message_start")
  expect(text).toContain('"text":"Hel"')
  expect(text).toContain("event: message_stop")
})

test("standalone, a chat on a Messages provider is marked for the prompt cache and a completion is not", async () => {
  const claude = `{ "sources": { "codex": false, "opencode": false },
    "providers": { "a": { "api": "messages", "baseUrl": "https://provider.test", "auth": { "env": "OR_KEY" } } },
    "models": { "smart": { "provider": "a", "id": "claude-x" } } }`
  const { b, seen } = backend(() => Response.json({ content: [{ type: "text", text: "ok" }] }), undefined, claude)
  await (await b.messages({ model: "smart", max_tokens: 20, stream: true, messages: [{ role: "user", content: [{ type: "text", text: "hi" }] }] }, new AbortController().signal)).text()
  expect(seen[0]!.body.messages[0].content[0].cache_control).toEqual({ type: "ephemeral" })
  await b.complete({ prefix: "a", suffix: "", language: "javascript", path: "a.js", neighbors: [], multiline: false }, new AbortController().signal)
  expect(JSON.stringify(seen[1]!.body)).not.toContain("cache_control")
})

test("a missing key and a refusing provider are said as they are", async () => {
  const none = backend(() => new Response(""), {})
  await expect(none.b.messages({ model: "big", stream: true, messages: [] }, new AbortController().signal)).rejects.toThrow("OR_KEY is not set")
  const refused = backend(() => new Response('{"error":{"message":"slow down"}}', { status: 429 }))
  await expect(refused.b.messages({ model: "big", stream: true, messages: [] }, new AbortController().signal)).rejects.toThrow("mmate: 429 slow down")
})

test("an inline completion is built, asked for and cleaned by the core, and the same ask is answered from memory", async () => {
  const { b, seen } = backend(() => Response.json({ id: "c", choices: [{ message: { role: "assistant", content: "a + b" }, finish_reason: "stop" }], usage: { prompt_tokens: 1, completion_tokens: 1 } }))
  const ask = { prefix: "function add(a, b) {\n  return ", suffix: "\n}", language: "javascript", path: "a.js", neighbors: [], multiline: false }
  const first = await b.complete(ask, new AbortController().signal)
  expect([first.text, first.model, first.cached]).toEqual(["a + b", "fast", false])
  expect(seen[0]!.body.model).toBe("vendor/mini")
  expect((await b.complete(ask, new AbortController().signal)).cached).toBe(true)
  expect(seen).toHaveLength(1)
})

test("a config that is empty says what to do, and a config that is wrong says why", async () => {
  const empty = new CoreBackend({ wasm: async () => readFileSync(new URL("../../wasm/mmate_wasm_bg.wasm", import.meta.url)), config: async () => "  ", secret: async () => undefined })
  await expect(empty.models()).rejects.toThrow("no models yet")
  const bad = new CoreBackend({ wasm: async () => readFileSync(new URL("../../wasm/mmate_wasm_bg.wasm", import.meta.url)), config: async () => '{ "models": { "x": { "provider": "none", "id": "y" } } }', secret: async () => undefined })
  await expect(bad.models()).rejects.toThrow()
})

test("auto takes the router when it answers and the core when it does not, and looks again after a reset", async () => {
  const refused = new Error("fetch failed", { cause: new Error("connect ECONNREFUSED") })
  const named = (name: string, fails: () => boolean): Backend => ({ models: async () => (fails() ? Promise.reject(refused) : [{ handle: name } as never]), dispose() {} }) as unknown as Backend
  let down = true
  const router = named("router", () => down)
  const core = named("core", () => false)
  let mode: "auto" | "router" | "standalone" = "auto"
  const told: string[] = []
  const auto = new Auto(router, core, () => mode, (why) => told.push(why))
  expect((await auto.models())[0]!.handle).toBe("core")
  // Why the router was passed over is told once, not on every new look.
  auto.reset()
  await auto.models()
  expect(told).toEqual(["fetch failed: connect ECONNREFUSED"])
  expect(auto.using).toBe("standalone")
  down = false
  expect((await auto.models())[0]!.handle).toBe("core")
  auto.reset()
  expect((await auto.models())[0]!.handle).toBe("router")
  expect(auto.using).toBe("router")
  mode = "router"
  down = true
  auto.reset()
  await expect(auto.models()).rejects.toThrow("fetch failed")
  // No router at all (a browser): the core.
  expect((await new Auto(undefined, core, () => "auto").models())[0]!.handle).toBe("core")
})

test("what a chat's provider cannot be sent is said to be left out", async () => {
  const warned: string[] = []
  const b = new CoreBackend({
    wasm: async () => readFileSync(new URL("../../wasm/mmate_wasm_bg.wasm", import.meta.url)),
    config: async () => '{ "providers": { "an": { "api": "messages", "baseUrl": "https://provider.test" } }, "models": { "c": { "provider": "an", "id": "claude-sonnet-5-6" } } }',
    secret: async () => undefined,
    warn: (m) => warned.push(m),
    fetch: (async () => new Response("{}")) as unknown as typeof fetch,
  })
  const unsigned = [{ role: "assistant", content: [{ type: "thinking", thinking: "hm", signature: "" }, { type: "text", text: "ok" }] }]
  await b.messages({ model: "c", max_tokens: 1, messages: unsigned }, new AbortController().signal)
  expect(warned).toEqual(["Left out of the request to c: another model's thinking"])
})
