// A local OpenAI-chat-completions server that sends requests through opencode's own provider code
// (`@opencode/ai`), with credentials and models read from the installed opencode. modmate treats it
// as one more OpenAI-format provider.
import { ai } from "@opencode/ai"
import { FINISH, anthropicEvents, convert, foldMessage, fromAnthropic, hint, usageOf } from "./convert"
import * as p0 from "@opencode/ai/providers/openai"
import * as p1 from "@opencode/ai/providers/openai/responses"
import * as p2 from "@opencode/ai/providers/openai/chat"
import * as p3 from "@opencode/ai/providers/openai-compatible"
import * as p4 from "@opencode/ai/providers/openai-compatible/responses"
import * as p5 from "@opencode/ai/providers/anthropic"
import * as p6 from "@opencode/ai/providers/anthropic-compatible"
import * as p7 from "@opencode/ai/providers/google"
import * as p8 from "@opencode/ai/providers/google/interactions"
import * as p9 from "@opencode/ai/providers/azure"
import * as p10 from "@opencode/ai/providers/openrouter"
import * as p11 from "@opencode/ai/providers/xai"
import * as p12 from "@opencode/ai/providers/mistral"
import * as p13 from "@opencode/ai/providers/groq"
import * as p14 from "@opencode/ai/providers/deepseek"

// Static imports so the bundle carries them; a package missing here is reported by name.
const PACKAGES: Record<string, { model: (id: string, settings: any) => any }> = {
  "@opencode/ai/providers/openai": p0 as any,
  "@opencode/ai/providers/openai/responses": p1 as any,
  "@opencode/ai/providers/openai/chat": p2 as any,
  "@opencode/ai/providers/openai-compatible": p3 as any,
  "@opencode/ai/providers/openai-compatible/responses": p4 as any,
  "@opencode/ai/providers/anthropic": p5 as any,
  "@opencode/ai/providers/anthropic-compatible": p6 as any,
  "@opencode/ai/providers/google": p7 as any,
  "@opencode/ai/providers/google/interactions": p8 as any,
  "@opencode/ai/providers/azure": p9 as any,
  "@opencode/ai/providers/openrouter": p10 as any,
  "@opencode/ai/providers/xai": p11 as any,
  "@opencode/ai/providers/mistral": p12 as any,
  "@opencode/ai/providers/groq": p13 as any,
  "@opencode/ai/providers/deepseek": p14 as any,
}

const OPENCODE_BIN = process.env.OPENCODE_BIN ?? "opencode"
const TOKEN = process.env.MODMATE_SIDECAR_TOKEN ?? ""

// ---- the opencode server -------------------------------------------------------------------------

const password = crypto.randomUUID()
const basic = `Basic ${Buffer.from(`opencode:${password}`).toString("base64")}`

async function startOpencode() {
  const child = Bun.spawn([OPENCODE_BIN, "serve", "--port", "0", "--hostname", "127.0.0.1"], {
    env: { ...process.env, OPENCODE_SERVER_PASSWORD: password },
    stdout: "pipe",
    stderr: "ignore",
    stdin: "ignore",
    // The sidecar has no console of its own, so without this Windows opens a window for opencode.
    windowsHide: true,
  })
  process.on("exit", () => child.kill())
  const decoder = new TextDecoder()
  let seen = ""
  for await (const chunk of child.stdout) {
    seen += decoder.decode(chunk)
    const m = /listening on (http:\/\/\S+)/.exec(seen)
    if (m) return { child, url: m[1]! }
  }
  throw new Error("opencode exited before reporting its address")
}
for (const sig of ["SIGINT", "SIGTERM"] as const) process.on(sig, () => process.exit(0))

// The opencode server is started on first use, and again whenever it has died.
let opencode: ReturnType<typeof startOpencode> | undefined
const running = async () => {
  if (opencode) {
    const current = await opencode.catch(() => undefined)
    if (current && current.child.exitCode === null) return current
  }
  opencode = startOpencode()
  return opencode
}

const oc = async (path: string): Promise<any> => {
  const { url } = await running()
  const r = await fetch(`${url}${path}`, { headers: { authorization: basic } })
  if (!r.ok) throw new Error(`opencode ${path}: HTTP ${r.status}`)
  return r.json()
}

const cached = <T>(ttl: number, load: () => Promise<T>) => {
  let at = 0
  let value: Promise<T> | undefined
  return () => {
    if (!value || Date.now() - at > ttl) {
      at = Date.now()
      value = load().catch((e) => {
        value = undefined
        throw e
      })
    }
    return value
  }
}

// The model list fills in a moment after the server starts.
const catalog = cached(60_000, async () => {
  for (let i = 0; i < 30; i++) {
    const list = (await oc("/api/model?types=chat")).data as any[]
    if (list.length) return new Map(list.map((m) => [`${m.providerID}/${m.modelID}`, m]))
    await Bun.sleep(1000)
  }
  throw new Error("opencode reported no models")
})
const providers = cached(60_000, async () => (await oc("/api/provider")).data as any[])
const credentials = cached(15_000, async () => (await oc("/api/credential")).data as any[])

// ---- opencode model -> @opencode/ai model --------------------------------------------------------

// Settings opencode reads itself; the rest are options for the provider package.
const OWN_SETTINGS = ["compaction", "cache", "encoding", "transport", "timeout", "headerTimeout", "chunkTimeout", "tls"]

const deepMerge = (a: any, b: any): any => {
  if (!b || typeof b !== "object" || Array.isArray(b)) return b ?? a
  const out = { ...(a ?? {}) }
  for (const [k, v] of Object.entries(b)) out[k] = deepMerge(out[k], v)
  return out
}

async function build(info: any, effort?: string) {
  const variant = effort ? info.variants?.find((v: any) => v.id === effort) : undefined
  if (effort && !variant) throw new HttpError(400, `${info.modelID} has no "${effort}" effort (has: ${(info.variants ?? []).map((v: any) => v.id).join(", ") || "none"})`)
  const settings = Object.fromEntries(Object.entries(deepMerge(info.settings, variant?.settings) ?? {}).filter(([k]) => !OWN_SETTINGS.includes(k)))
  const provider = (await providers()).find((p) => p.id === info.providerID)
  const cred = (await credentials()).find((c) => c.integrationID === (provider?.integrationID ?? info.providerID) && c.active)?.value
  const specifier: string = info.package
  const key =
    cred?.type === "key" ? { apiKey: cred.key }
    : cred?.type === "oauth" ? (specifier.endsWith("/anthropic") || specifier.endsWith("/anthropic-compatible") ? { authToken: cred.access } : { apiKey: cred.access })
    : {}
  const module = PACKAGES[specifier]
  if (!module) throw new HttpError(501, `provider package ${specifier} is not bundled in the sidecar`)
  return module.model(info.modelID, {
    ...settings,
    ...key,
    headers: { ...provider?.headers, ...info.headers, ...variant?.headers },
    body: deepMerge(info.body, variant?.body),
  })
}

// ---- OpenAI chat -> @opencode/ai request -----------------------------------------------------------

class HttpError extends Error {
  constructor(readonly status: number, message: string) {
    super(message)
  }
}

async function chat(req: Request): Promise<Response> {
  const body: any = await req.json()
  const info = (await catalog()).get(body.model)
  if (!info) throw new HttpError(404, `unknown model "${body.model}"`)
  const model = await build(info, body.reasoning_effort && body.reasoning_effort !== "none" ? body.reasoning_effort : undefined)
  const { system, messages } = convert(body.messages ?? [])
  const request = ai.request({
    model,
    system,
    messages,
    tools: (body.tools ?? []).map((t: any) => ({ name: t.function.name, description: t.function.description ?? "", inputSchema: t.function.parameters ?? { type: "object", properties: {} } })),
    toolChoice:
      body.tool_choice === "none" || body.tool_choice === "auto" || body.tool_choice === "required" ? body.tool_choice
      : body.tool_choice?.function ? { type: "tool", name: body.tool_choice.function.name }
      : undefined,
    maxTokens: body.max_completion_tokens ?? body.max_tokens,
    temperature: body.temperature,
    topP: body.top_p,
    stop: typeof body.stop === "string" ? [body.stop] : body.stop,
  } as any)

  const id = `chatcmpl-${crypto.randomUUID()}`
  const created = Math.floor(Date.now() / 1000)
  const chunk = (delta: any, finish: string | null = null, usage?: any) => ({
    id, object: "chat.completion.chunk", created, model: body.model,
    choices: [{ index: 0, delta, finish_reason: finish }], ...(usage ? { usage } : {}),
  })

  // One pass over the events, shared by streaming and non-streaming replies.
  async function* chunks() {
    const toolIndex = new Map<string, number>()
    const sawArgs = new Set<string>()
    yield chunk({ role: "assistant", content: "" })
    for await (const e of ai.stream(request) as AsyncIterable<any>) {
      if (e.type === "text-delta") yield chunk({ content: e.text })
      else if (e.type === "reasoning-delta") yield chunk({ reasoning_content: e.text })
      else if (e.type === "tool-input-start") {
        const index = toolIndex.size
        toolIndex.set(e.id, index)
        yield chunk({ tool_calls: [{ index, id: e.id, type: "function", function: { name: e.name, arguments: "" } }] })
      } else if (e.type === "tool-input-delta") {
        sawArgs.add(e.id)
        yield chunk({ tool_calls: [{ index: toolIndex.get(e.id) ?? 0, function: { arguments: e.text } }] })
      } else if (e.type === "tool-call") {
        if (!toolIndex.has(e.id)) {
          const index = toolIndex.size
          toolIndex.set(e.id, index)
          yield chunk({ tool_calls: [{ index, id: e.id, type: "function", function: { name: e.name, arguments: JSON.stringify(e.input ?? {}) } }] })
        } else if (!sawArgs.has(e.id)) {
          yield chunk({ tool_calls: [{ index: toolIndex.get(e.id)!, function: { arguments: JSON.stringify(e.input ?? {}) } }] })
        }
      } else if (e.type === "finish") {
        yield chunk({}, toolIndex.size && e.reason === "stop" ? "tool_calls" : (FINISH[e.reason] ?? "stop"), usageOf(e.usage))
      }
    }
  }

  if (body.stream) {
    const encoder = new TextEncoder()
    const stream = new ReadableStream({
      async start(controller) {
        try {
          for await (const c of chunks()) controller.enqueue(encoder.encode(`data: ${JSON.stringify(c)}\n\n`))
        } catch (e) {
          controller.enqueue(encoder.encode(`data: ${JSON.stringify({ error: errorBody(e) })}\n\n`))
        }
        controller.enqueue(encoder.encode("data: [DONE]\n\n"))
        controller.close()
      },
    })
    return new Response(stream, { headers: { "content-type": "text/event-stream", "cache-control": "no-cache" } })
  }

  let content = ""
  let reasoning = ""
  const calls: any[] = []
  let finish = "stop"
  let usage: any
  for await (const c of chunks()) {
    const d = c.choices[0]!.delta
    content += d.content ?? ""
    reasoning += d.reasoning_content ?? ""
    for (const t of d.tool_calls ?? []) {
      const call = (calls[t.index] ??= { id: t.id, type: "function", function: { name: t.function?.name, arguments: "" } })
      call.function.arguments += t.function?.arguments ?? ""
    }
    if (c.choices[0]!.finish_reason) finish = c.choices[0]!.finish_reason
    if (c.usage) usage = c.usage
  }
  return Response.json({
    id, object: "chat.completion", created, model: body.model, usage,
    choices: [{ index: 0, finish_reason: finish, message: { role: "assistant", content, ...(reasoning ? { reasoning_content: reasoning } : {}), ...(calls.length ? { tool_calls: calls } : {}) } }],
  })
}

const errorBody = (e: any) => ({ message: e?.message ?? String(e), type: e?.details?.kind ?? "error" })

async function messages(req: Request): Promise<Response> {
  const body: any = await req.json()
  const info = (await catalog()).get(body.model)
  if (!info) throw new HttpError(404, `unknown model "${body.model}"`)
  const effort = body.output_config?.effort
  const model = await build(info, effort && effort !== "none" && body.thinking?.type !== "disabled" ? effort : undefined)
  const { system, messages: history } = fromAnthropic(body, model.api?.metadataKey ?? model.provider)
  const choice = body.tool_choice
  const request = ai.request({
    model,
    system,
    messages: history,
    tools: (body.tools ?? []).map((t: any) => ({ name: t.name, description: t.description ?? "", inputSchema: t.input_schema ?? { type: "object", properties: {} }, ...hint(t) })),
    toolChoice: choice?.type === "any" ? "required" : choice?.type === "none" ? "none" : choice?.type === "tool" ? { type: "tool", name: choice.name } : choice?.type === "auto" ? "auto" : undefined,
    maxTokens: body.max_tokens,
    temperature: body.temperature,
    topP: body.top_p,
    topK: body.top_k,
    stop: body.stop_sequences,
  } as any)
  const id = `msg_${crypto.randomUUID().replaceAll("-", "")}`
  const events = anthropicEvents(ai.stream(request) as AsyncIterable<any>, id, body.model)

  if (body.stream) {
    const encoder = new TextEncoder()
    const frame = (e: any) => encoder.encode(`event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`)
    const stream = new ReadableStream({
      async start(controller) {
        try {
          for await (const e of events) controller.enqueue(frame(e))
        } catch (e) {
          controller.enqueue(frame({ type: "error", error: { type: "api_error", message: errorBody(e).message } }))
        }
        controller.close()
      },
    })
    return new Response(stream, { headers: { "content-type": "text/event-stream", "cache-control": "no-cache" } })
  }

  return Response.json(await foldMessage(events, id, body.model))
}

// ---- the server --------------------------------------------------------------------------------------

const server = Bun.serve({
  hostname: "127.0.0.1",
  port: Number(process.env.MODMATE_SIDECAR_PORT ?? 0),
  idleTimeout: 0,
  async fetch(req) {
    try {
      const given = req.headers.get("x-api-key") ?? req.headers.get("authorization")?.replace(/^Bearer /, "")
      if (TOKEN && given !== TOKEN) throw new HttpError(401, "unauthorized")
      const { pathname } = new URL(req.url)
      if (req.method === "GET" && pathname === "/v1/models") {
        const data = [...(await catalog()).entries()].map(([id, m]) => ({
          id, object: "model", name: m.name, provider: m.providerID,
          context: m.limit?.context, output: m.limit?.output,
          vision: (m.capabilities?.input ?? []).includes("image"),
          efforts: (m.variants ?? []).map((v: any) => v.id),
        }))
        return Response.json({ object: "list", data })
      }
      if (req.method === "POST" && pathname === "/v1/chat/completions") return await chat(req)
      if (req.method === "POST" && pathname === "/v1/messages") return await messages(req)
      throw new HttpError(404, `no route ${req.method} ${pathname}`)
    } catch (e: any) {
      const status = e instanceof HttpError ? e.status : (e?.details?.status ?? e?.status ?? 500)
      const anthropic = new URL(req.url).pathname.startsWith("/v1/messages")
      return Response.json(anthropic ? { type: "error", error: { type: "api_error", message: errorBody(e).message } } : { error: errorBody(e) }, { status })
    }
  },
})
console.log(`modmate sidecar listening on http://127.0.0.1:${server.port}`)
