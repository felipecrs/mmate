// Pure conversions between the wire formats and @opencode/ai, kept apart from server.ts so that
// `bun test` can run them without starting opencode.

export const text = (c: any): string =>
  typeof c === "string" ? c : Array.isArray(c) ? c.map((p) => (p.type === "text" ? p.text : "")).join("") : ""

export function convert(messages: any[]) {
  const system: string[] = []
  const out: any[] = []
  const names = new Map<string, string>()
  for (const m of messages) {
    if (m.role === "system" || m.role === "developer") system.push(text(m.content))
    else if (m.role === "user") {
      const content = typeof m.content === "string" ? m.content : (m.content ?? []).flatMap((p: any) => {
        if (p.type === "text") return [{ type: "text", text: p.text }]
        if (p.type === "image_url") return [{ type: "media", media: p.image_url.url }]
        return []
      })
      out.push({ role: "user", content })
    } else if (m.role === "assistant") {
      const content: any[] = []
      if (text(m.content)) content.push({ type: "text", text: text(m.content) })
      for (const c of m.tool_calls ?? []) {
        names.set(c.id, c.function.name)
        let input: unknown = {}
        try { input = JSON.parse(c.function.arguments || "{}") } catch {}
        content.push({ type: "tool-call", id: c.id, name: c.function.name, input })
      }
      if (content.length) out.push({ role: "assistant", content })
    } else if (m.role === "tool") {
      out.push({
        role: "tool",
        content: [{ type: "tool-result", id: m.tool_call_id, name: names.get(m.tool_call_id) ?? "tool", result: { type: "text", value: text(m.content) } }],
      })
    }
  }
  return { system: system.join("\n\n") || undefined, messages: out }
}

export const FINISH: Record<string, string> = { stop: "stop", length: "length", "tool-calls": "tool_calls", "content-filter": "content_filter", error: "stop", unknown: "stop" }

export function usageOf(u: any) {
  if (!u) return undefined
  const prompt = u.inputTokens ?? 0
  return {
    prompt_tokens: prompt,
    completion_tokens: u.outputTokens ?? 0,
    total_tokens: u.totalTokens ?? prompt + (u.outputTokens ?? 0),
    prompt_tokens_details: { cached_tokens: u.cacheReadInputTokens ?? 0 },
  }
}


// ---- Anthropic Messages -> @opencode/ai request, and back -------------------------------------------
// Claude Code speaks this, and it carries what chat completions cannot: thinking blocks with their
// signatures, cache breakpoints, tool results with errors.

export const hint = (b: any) => (b?.cache_control ? { cache: { type: b.cache_control.type ?? "ephemeral", ...(b.cache_control.ttl ? { ttl: b.cache_control.ttl } : {}) } } : {})

export const mediaOf = (src: any): string | undefined =>
  src?.type === "base64" ? `data:${src.media_type};base64,${src.data}` : src?.type === "url" ? src.url : undefined

export const resultText = (c: any): string =>
  typeof c === "string" ? c : Array.isArray(c) ? c.map((b) => (b.type === "text" ? b.text : b.type === "image" ? "[image]" : "")).join("\n") : ""

export function fromAnthropic(body: any, key: string) {
  const system = typeof body.system === "string" ? [{ type: "text", text: body.system }]
    : (body.system ?? []).map((b: any) => ({ type: "text", text: b.text, ...hint(b) }))
  const out: any[] = []
  const names = new Map<string, string>()
  for (const m of body.messages ?? []) {
    const blocks: any[] = typeof m.content === "string" ? [{ type: "text", text: m.content }] : (m.content ?? [])
    if (m.role === "assistant") {
      const content: any[] = []
      for (const b of blocks) {
        if (b.type === "text") content.push({ type: "text", text: b.text, ...hint(b) })
        else if (b.type === "thinking") content.push({ type: "reasoning", text: b.thinking ?? "", ...(b.signature ? { encrypted: b.signature } : {}) })
        else if (b.type === "redacted_thinking") content.push({ type: "reasoning", text: "", native: { [key]: { redactedData: b.data } } })
        else if (b.type === "tool_use") {
          names.set(b.id, b.name)
          content.push({ type: "tool-call", id: b.id, name: b.name, input: b.input ?? {}, ...hint(b) })
        }
      }
      if (content.length) out.push({ role: "assistant", content })
      continue
    }
    const results = blocks.filter((b) => b.type === "tool_result")
    if (results.length) {
      out.push({
        role: "tool",
        content: results.map((b) => ({
          type: "tool-result", id: b.tool_use_id, name: names.get(b.tool_use_id) ?? "tool",
          result: { type: b.is_error ? "error" : "text", value: resultText(b.content) }, ...hint(b),
        })),
      })
    }
    const rest = blocks.flatMap((b) => {
      if (b.type === "text") return [{ type: "text", text: b.text, ...hint(b) }]
      if ((b.type === "image" || b.type === "document") && mediaOf(b.source)) return [{ type: "media", media: mediaOf(b.source), ...hint(b) }]
      return []
    })
    if (rest.length) out.push({ role: "user", content: rest })
  }
  return { system, messages: out }
}

export const STOP: Record<string, string> = { stop: "end_turn", length: "max_tokens", "tool-calls": "tool_use", "content-filter": "refusal", error: "end_turn", unknown: "end_turn" }

export const anthropicUsage = (u: any) => {
  const read = u?.cacheReadInputTokens ?? 0
  const write = u?.cacheWriteInputTokens ?? 0
  return {
    input_tokens: u?.nonCachedInputTokens ?? Math.max(0, (u?.inputTokens ?? 0) - read - write),
    cache_read_input_tokens: read,
    cache_creation_input_tokens: write,
    output_tokens: u?.outputTokens ?? 0,
  }
}

// The provider package keeps a thinking block's signature in the event's native metadata.
export const nativeField = (native: any, field: string): string | undefined => {
  for (const v of Object.values(native ?? {})) if (typeof (v as any)?.[field] === "string") return (v as any)[field]
  return undefined
}

export async function* anthropicEvents(source: AsyncIterable<any>, id: string, name: string) {
  yield { type: "message_start", message: { id, type: "message", role: "assistant", model: name, content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 0, output_tokens: 0 } } }
  let index = -1
  let open: { kind: string; id: string } | undefined
  let tools = 0
  const sawArgs = new Set<string>()
  const closed = new Set<string>()
  const close = function* () {
    if (open) yield { type: "content_block_stop", index }
    open = undefined
  }
  const begin = function* (kind: string, bid: string, block: any) {
    if (open?.kind === kind && open.id === bid) return
    yield* close()
    index++
    open = { kind, id: bid }
    yield { type: "content_block_start", index, content_block: block }
  }
  for await (const e of source) {
    switch (e.type) {
      case "text-start":
      case "text-delta":
        yield* begin("text", e.id, { type: "text", text: "" })
        if (e.type === "text-delta") yield { type: "content_block_delta", index, delta: { type: "text_delta", text: e.text } }
        break
      case "reasoning-start":
      case "reasoning-delta": {
        const redacted = nativeField(e.native, "redactedData")
        if (redacted !== undefined) {
          yield* begin("reasoning", e.id, { type: "redacted_thinking", data: redacted })
          break
        }
        yield* begin("reasoning", e.id, { type: "thinking", thinking: "", signature: "" })
        const sig = nativeField(e.native, "signature")
        if (sig) yield { type: "content_block_delta", index, delta: { type: "signature_delta", signature: sig } }
        if (e.type === "reasoning-delta") yield { type: "content_block_delta", index, delta: { type: "thinking_delta", thinking: e.text } }
        break
      }
      case "reasoning-end": {
        const sig = nativeField(e.native, "signature") ?? e.encrypted
        if (open?.kind === "reasoning" && open.id === e.id && sig) yield { type: "content_block_delta", index, delta: { type: "signature_delta", signature: sig } }
        break
      }
      case "text-end":
        break
      case "tool-input-start":
        yield* begin("tool", e.id, { type: "tool_use", id: e.id, name: e.name, input: {} })
        tools++
        break
      case "tool-input-delta":
        sawArgs.add(e.id)
        yield* begin("tool", e.id, { type: "tool_use", id: e.id, name: e.name, input: {} })
        yield { type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: e.text } }
        break
      case "tool-input-end":
        if (open?.kind === "tool" && open.id === e.id) yield* close()
        closed.add(e.id)
        break
      case "tool-call":
        if (!closed.has(e.id) && !sawArgs.has(e.id)) {
          yield* begin("tool", e.id, { type: "tool_use", id: e.id, name: e.name, input: {} })
          tools++
          yield { type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: JSON.stringify(e.input ?? {}) } }
          yield* close()
          closed.add(e.id)
        }
        break
      case "finish": {
        yield* close()
        yield { type: "message_delta", delta: { stop_reason: tools && e.reason === "stop" ? "tool_use" : (STOP[e.reason] ?? "end_turn"), stop_sequence: null }, usage: anthropicUsage(e.usage) }
        break
      }
    }
  }
  yield { type: "message_stop" }
}


export async function foldMessage(events: AsyncIterable<any>, id: string, model: string) {
  const message: any = { id, type: "message", role: "assistant", model, content: [] as any[], stop_reason: null, stop_sequence: null, usage: { input_tokens: 0, output_tokens: 0 } }
  const partial = new Map<number, string>()
  for await (const e of events) {
    if (e.type === "content_block_start") message.content[e.index] = { ...e.content_block }
    else if (e.type === "content_block_delta") {
      const b = message.content[e.index]
      const d = e.delta
      if (d.type === "text_delta") b.text += d.text
      else if (d.type === "thinking_delta") b.thinking += d.thinking
      else if (d.type === "signature_delta") b.signature = d.signature
      else if (d.type === "input_json_delta") partial.set(e.index, (partial.get(e.index) ?? "") + d.partial_json)
    } else if (e.type === "message_delta") {
      message.stop_reason = e.delta.stop_reason
      message.usage = e.usage
    }
  }
  for (const [i, json] of partial) {
    try { message.content[i].input = JSON.parse(json || "{}") } catch { message.content[i].input = {} }
  }
  return message
}
