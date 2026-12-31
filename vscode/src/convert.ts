// Conversions between VS Code's language model messages and the Anthropic Messages API the router serves. No
// `vscode` import, so `bun test` runs them.

/** The role numbers VS Code uses (`LanguageModelChatMessageRole`). Copilot Chat sends its instructions as `System`. */
const USER = 1
const SYSTEM = 3

/** What a message part looks like, by its shape: these are classes in VS Code, plain objects in tests. Only a thinking
 *  part has `metadata`, set or not. */
type Part = { value?: string | string[] | object; callId?: string; name?: string; input?: unknown; content?: Part[]; mimeType?: string; data?: Uint8Array; metadata?: { [name: string]: unknown } }

export interface ChatMessage {
  role: number
  content: Part[]
}

export interface ChatOptions {
  tools?: readonly { name: string; description?: string; inputSchema?: object }[]
  /** 2 is `Required`: the model must call a tool. */
  toolMode?: number
  modelOptions?: { [name: string]: unknown }
  /** What the user picked in the model's effort menu (`reasoningEffort`). */
  modelConfiguration?: { [name: string]: unknown }
}

type Block = Record<string, unknown>

const isThinking = (p: Part) => "metadata" in p
const isText = (p: Part) => typeof p.value === "string"
const isToolCall = (p: Part) => typeof p.callId === "string" && typeof p.name === "string" && "input" in p
const isToolResult = (p: Part) => typeof p.callId === "string" && Array.isArray(p.content)
const isImage = (p: Part) => typeof p.mimeType === "string" && p.data instanceof Uint8Array && p.mimeType.startsWith("image/")

/** The web extension host has no Node `Buffer`. In chunks: a whole image is too many arguments for one call. */
function base64(data: Uint8Array): string {
  let chars = ""
  for (let i = 0; i < data.length; i += 0x8000) chars += String.fromCharCode(...data.subarray(i, i + 0x8000))
  return btoa(chars)
}

/** The data parts that read as text, by MIME type. */
const TEXT_DATA = /^text\/|[/+](json|xml|yaml)$/

/** `lost` hears of what cannot be sent. */
function blocksOf(content: Part[], lost: (what: string) => void): Block[] {
  const blocks: Block[] = []
  // Thinking not yet in a block. A thinking part comes in pieces, and the signed one that ends them may hold the whole.
  let thought = ""
  const flush = (signature: unknown = "", whole: unknown = thought) => {
    if (whole || signature) blocks.push({ type: "thinking", thinking: whole, signature })
    thought = ""
  }
  for (const p of content) {
    if (isThinking(p)) {
      // The names Copilot Chat's own Claude provider uses, and the only ones its agent host keeps:
      // https://github.com/microsoft/vscode/blob/1.151.1/src/vs/workbench/contrib/chat/browser/agentSessions/agentHost/agentHostByokLmHandler.ts
      const { signature, _completeThinking, redactedData } = p.metadata ?? {}
      if (redactedData) {
        flush()
        blocks.push({ type: "redacted_thinking", data: redactedData })
      } else {
        // The agent host hands `value` back as a list.
        thought += [p.value].flat().join("")
        if (signature) flush(signature, _completeThinking ?? thought)
      }
      continue
    }
    flush()
    const mime = p.mimeType?.split(";")[0]
    if (isToolResult(p)) {
      // Text and images, as the tool returned them. For a model with `vision: false` the router hands them to its
      // `imageModel`, or puts a note in their place (Copilot Chat does that itself for a model with no `imageModel`).
      const inner = blocksOf(p.content ?? [], lost)
      blocks.push({ type: "tool_result", tool_use_id: p.callId, content: inner.length ? inner : [{ type: "text", text: "" }] })
    } else if (isToolCall(p)) {
      blocks.push({ type: "tool_use", id: p.callId, name: p.name, input: p.input ?? {} })
    } else if (isImage(p)) {
      blocks.push({ type: "image", source: { type: "base64", media_type: p.mimeType, data: base64(p.data!) } })
    } else if (p.data && mime?.includes("/")) {
      // Without a slash it is Copilot Chat's own record (`cache_control`, `stateful_marker`), not something said.
      if (mime === "application/pdf") blocks.push({ type: "document", source: { type: "base64", media_type: mime, data: base64(p.data) } })
      else if (TEXT_DATA.test(mime)) {
        const text = new TextDecoder().decode(p.data)
        if (text) blocks.push({ type: "text", text })
      } else {
        lost(`an attachment (${mime})`)
        blocks.push({ type: "text", text: `[an attachment was here (${mime}); it cannot be sent to this model]` })
      }
    } else if (isText(p)) {
      if (p.value) blocks.push({ type: "text", text: p.value })
    } else if (p.value) {
      // A `LanguageModelPromptTsxPart`: a tree of prompt elements, which only reads as text.
      blocks.push({ type: "text", text: JSON.stringify(p.value) })
    }
  }
  flush()
  return blocks
}

/** The most one image costs on Claude, whatever its size:
 *  https://platform.claude.com/docs/en/build-with-claude/vision#evaluate-image-size */
const IMAGE_TOKENS = 4784

/** An estimate, at four characters a token. An image is not counted by its bytes, which would make it fill any window. */
export function countTokens(content: string | Part[]): number {
  if (typeof content === "string") return Math.ceil(content.length / 4)
  return content.reduce((sum, p) => {
    if (p.mimeType?.startsWith("image/")) return sum + IMAGE_TOKENS
    // Its metadata repeats the text, and holds a signature.
    if (isThinking(p)) return sum + countTokens([p.value].flat().join(""))
    return sum + (isToolResult(p) ? countTokens(p.content!) : countTokens(JSON.stringify(p)))
  }, 0)
}

/** The request body for `/v1/messages`. */
export function request(model: { id: string; maxOutputTokens: number }, messages: readonly ChatMessage[], options?: ChatOptions, lost: (what: string) => void = () => {}) {
  const out: { role: string; content: Block[] }[] = []
  const system: Block[] = []
  for (const m of messages) {
    if (m.role === SYSTEM) {
      // Instructions take text only.
      for (const b of blocksOf(m.content, lost)) {
        if (b.type === "text") system.push(b)
        else lost(`the ${b.type} in the instructions`)
      }
      continue
    }
    const role = m.role === USER ? "user" : "assistant"
    const content = blocksOf(m.content, lost)
    if (!content.length) continue
    const last = out.at(-1)
    if (last?.role === role) last.content.push(...content)
    else out.push({ role, content })
  }
  const tools = (options?.tools ?? []).map((t) => ({ name: t.name, description: t.description ?? "", input_schema: t.inputSchema ?? { type: "object" } }))
  // The effort the user picked: the router maps it onto the model's own levels (`reasoning.levels`).
  const effort = options?.modelConfiguration?.reasoningEffort
  return {
    model: model.id,
    // Copilot Chat passes only its own `_...` keys in `modelOptions`; `max_tokens` is what an extension calling
    // `vscode.lm` sets, as it does for Copilot's models.
    max_tokens: Number(options?.modelOptions?.max_tokens ?? model.maxOutputTokens),
    stream: true,
    ...(system.length ? { system } : {}),
    messages: out,
    ...(typeof effort === "string" && effort ? { output_config: { effort } } : {}),
    ...(tools.length ? { tools } : {}),
    ...(tools.length && options?.toolMode === 2 ? { tool_choice: { type: "any" } } : {}),
  }
}

/** Whether a provider refused the request over the thinking of earlier turns. A Claude from 5 on does once anything
 *  before that thinking changed (a tool added, the history summarized), which would end the chat for good:
 *  https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks
 *  A `responses` or `gemini` provider does once the model moved to another account, which without a router is mended
 *  only here. */
export const refusedThinking = (error: string) => /^mmate: (400|422) [\s\S]*(thinking|reasoning|encrypted content|invalid_encrypted_content|thought signature)/i.test(error)

const isThought = (b: Block) => b.type === "thinking" || b.type === "redacted_thinking"
const thoughts = (body: ReturnType<typeof request>) => body.messages.reduce((n, m) => n + m.content.filter(isThought).length, 0)

/** What to send in turn to a provider that refused a request over its thinking: without that of earlier turns (the
 *  current tool loop's is newer than what changed, unless it changed inside the loop), then without any. Empty when the
 *  request holds none. */
export function withLessThinking(body: ReturnType<typeof request>): ReturnType<typeof request>[] {
  // The tool loop begins after the last thing the user said that is not a tool's result.
  const loop = body.messages.findLastIndex((m) => m.role === "user" && !m.content.some((b) => b.type === "tool_result"))
  const without = (end: number) => {
    const messages = body.messages.map((m, i) => (i < end ? { ...m, content: m.content.filter((b) => !isThought(b)) } : m))
    return { ...body, messages: messages.filter((m) => m.content.length) }
  }
  const tries = [body, without(loop), without(body.messages.length)]
  return tries.filter((b, i) => i > 0 && thoughts(b) < thoughts(tries[i - 1]!))
}

/** A conversation that is too long is VS Code's to shorten: the phrases of `overflowed` in src/router.rs, and Claude's. */
const TOO_LONG =
  /maximum context length|context_length_exceeded|exceeds the context window|input token count|available context size|maximum prompt length|exceeded model token limit|range of input length|reduce the length of the messages|input is too long|prompt is too long|exceed context limit/i

/** The request with a note in place of each PDF, in a tool's result too. Undefined when it holds none. */
function withoutDocuments(body: ReturnType<typeof request>): ReturnType<typeof request> | undefined {
  let found = false
  const swap = (blocks: Block[]): Block[] =>
    blocks.map((b) => {
      if (b.type === "tool_result") return { ...b, content: swap(b.content as Block[]) }
      if (b.type !== "document") return b
      found = true
      return { type: "text", text: "[a PDF was here; it was left out after the provider refused the request]" }
    })
  const messages = body.messages.map((m) => ({ ...m, content: swap(m.content) }))
  return found ? { ...body, messages } : undefined
}

/** What to send after a refusal, and how it differs. Undefined: the error is VS Code's to show. A PDF a provider cannot
 *  take (broken, locked, too large, no files at all) does not always say so, and is in every later turn. */
// shortcut: nothing is remembered, so each later turn is refused first; keep the refusal per chat if that costs too much.
export function resend(body: ReturnType<typeof request>, error: string): [ReturnType<typeof request>, string] | undefined {
  const less = refusedThinking(error) ? withLessThinking(body)[0] : undefined
  if (less) return [less, "with less of the earlier thinking"]
  const bare = /^mmate: (400|413|415|422) /.test(error) && !TOO_LONG.test(error) ? withoutDocuments(body) : undefined
  return bare && [bare, "with a note in place of each PDF"]
}

export type Event =
  | { text: string }
  /** Each block has its own `id`, or the agent host would join two and keep the last one's signature only. */
  | { thinking: string; id?: string; metadata?: { [name: string]: string }; done?: boolean }
  | { call: { id: string; name: string; input: object } }

/** Why the model stopped before its answer ended. VS Code has no stop reason to hand on, so the user hears it as an error. */
const CUT: Record<string, string> = {
  max_tokens: "the model reached its output limit (`maxOutput` in mmate's config), so the answer is incomplete",
  model_context_window_exceeded: "the conversation filled the model's context window, so the answer is incomplete",
}

/** Turns SSE text into events. Returns the function to feed chunks into, and to call with nothing once the stream has
 *  ended. It throws on an error event, when the model or the stream was cut off, and on a tool call that is not JSON. */
export function stream(emit: (e: Event) => void): (chunk?: string) => void {
  let buffer = ""
  const tools = new Map<number, { id: string; name: string; json: string }>()
  const thinking = new Map<number, { text: string; signature: string }>()
  // A finished tool call waits for what follows it: the call a model was writing when it reached its limit shows as cut
  // only at the end of the message, even when what arrived of it reads as JSON.
  let held: { id: string; name: string; json: string } | undefined
  // Whether the message was closed (`message_delta`, `message_stop`): a `messages` provider's stream reaches us as it
  // is, cut or not.
  let closed = false
  const release = () => {
    if (!held) return
    const { id, name, json } = held
    held = undefined
    let input: object
    try {
      input = json ? JSON.parse(json) : {}
    } catch {
      throw new Error(`mmate: the model's call of ${name} is not valid JSON, so it did not run`)
    }
    emit({ call: { id, name, input } })
  }
  return (chunk) => {
    if (chunk === undefined) {
      if (!closed || tools.size) throw new Error("mmate: the provider's stream ended before the model finished")
      return release()
    }
    buffer += chunk
    let at: number
    while ((at = buffer.indexOf("\n")) >= 0) {
      const line = buffer.slice(0, at).trimEnd()
      buffer = buffer.slice(at + 1)
      if (!line.startsWith("data:")) continue
      let e: any
      try {
        e = JSON.parse(line.slice(5))
      } catch {
        continue
      }
      if (e.type === "content_block_start") {
        release()
        if (e.content_block?.type === "tool_use") tools.set(e.index, { id: e.content_block.id, name: e.content_block.name, json: "" })
        else if (e.content_block?.type === "thinking") thinking.set(e.index, { text: "", signature: "" })
        else if (e.content_block?.type === "redacted_thinking") emit({ thinking: "", id: `mmate-${e.index}`, metadata: { redactedData: e.content_block.data } })
      } else if (e.type === "content_block_delta") {
        const d = e.delta
        if (d?.type === "text_delta") emit({ text: d.text })
        else if (d?.type === "thinking_delta") {
          const t = thinking.get(e.index)
          if (t) t.text += d.thinking
          emit({ thinking: d.thinking, id: `mmate-${e.index}` })
        } else if (d?.type === "signature_delta") {
          const t = thinking.get(e.index)
          if (t) t.signature += d.signature
        } else if (d?.type === "input_json_delta") {
          const t = tools.get(e.index)
          if (t) t.json += d.partial_json
        }
      } else if (e.type === "content_block_stop") {
        const t = tools.get(e.index)
        if (t) {
          tools.delete(e.index)
          release()
          held = t
        }
        const block = thinking.get(e.index)
        if (block) {
          thinking.delete(e.index)
          // What the provider asks to get back with this thinking, kept in the chat history.
          if (block.signature) emit({ thinking: "", id: `mmate-${e.index}`, metadata: { signature: block.signature, _completeThinking: block.text } })
          emit({ thinking: "", done: true })
        }
      } else if (e.type === "message_delta" || e.type === "message_stop") {
        closed = true
        const cut = CUT[e.delta?.stop_reason]
        if (cut) throw new Error(`mmate: ${cut}`)
        release()
      } else if (e.type === "error") {
        throw new Error(e.error?.message ?? "the model failed")
      }
    }
  }
}
