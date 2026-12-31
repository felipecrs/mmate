import { expect, test } from "bun:test"
import { countTokens, refusedThinking, request, resend, stream, withLessThinking, type Event } from "../../src/convert.ts"

const MODEL = { id: "m", maxOutputTokens: 32_000 }
const sse = (...events: object[]) => events.map((e) => `data: ${JSON.stringify(e)}\n\n`).join("")
const call = (index: number, json: string) => [
  { type: "content_block_start", index, content_block: { type: "tool_use", id: `t${index}`, name: "create_file" } },
  ...(json ? [{ type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: json } }] : []),
  { type: "content_block_stop", index },
]

test("a chat becomes an Anthropic request, tool results and images included", () => {
  const body = request(
    MODEL,
    [
      { role: 1, content: [{ value: "hi" }, { mimeType: "image/png", data: new Uint8Array([1, 2]) }] },
      { role: 2, content: [{ value: "looking" }, { callId: "c1", name: "ls", input: { p: "." } }] },
      { role: 1, content: [{ callId: "c1", content: [{ value: "a.txt" }] }] },
    ],
    { tools: [{ name: "ls", description: "d", inputSchema: { type: "object" } }], toolMode: 2 },
  )
  expect(body.messages.map((m) => m.role)).toEqual(["user", "assistant", "user"])
  expect((body.messages[0]!.content[1] as any).source.data).toBe("AQI=")
  expect((body.messages[1]!.content[1] as any).input.p).toBe(".")
  expect((body.messages[2]!.content[0] as any).tool_use_id).toBe("c1")
  expect(body.tool_choice).toEqual({ type: "any" })
})

test("Copilot's instructions are the system prompt, not something the model said", () => {
  const body = request(MODEL, [
    { role: 3, content: [{ value: "You are an agent." }] },
    { role: 1, content: [{ value: "hi" }] },
  ])
  expect((body as any).system).toEqual([{ type: "text", text: "You are an agent." }])
  expect(body.messages.map((m) => m.role)).toEqual(["user"])
})

test("the picked reasoning effort reaches the router, and no pick sends none", () => {
  const withPick = request(MODEL, [{ role: 1, content: [{ value: "hi" }] }], { modelConfiguration: { reasoningEffort: "high" } })
  expect(withPick.output_config).toEqual({ effort: "high" })
  const untouched = request(MODEL, [{ role: 1, content: [{ value: "hi" }] }])
  expect(untouched.output_config).toBeUndefined()
})

test("an SSE stream becomes text, thinking and whole tool calls, even in odd chunks", () => {
  const got: Event[] = []
  const feed = stream((e) => got.push(e))
  const events = sse(
    { type: "content_block_start", index: 0, content_block: { type: "thinking" } },
    { type: "content_block_delta", index: 0, delta: { type: "thinking_delta", thinking: "hm" } },
    { type: "content_block_delta", index: 0, delta: { type: "signature_delta", signature: "SIG" } },
    { type: "content_block_stop", index: 0 },
    { type: "content_block_delta", index: 1, delta: { type: "text_delta", text: "ok" } },
    { type: "content_block_start", index: 2, content_block: { type: "tool_use", id: "t", name: "ls" } },
    { type: "content_block_delta", index: 2, delta: { type: "input_json_delta", partial_json: '{"a"' } },
    { type: "content_block_delta", index: 2, delta: { type: "input_json_delta", partial_json: ":1}" } },
    { type: "content_block_stop", index: 2 },
    { type: "message_stop" },
  )
  for (let i = 0; i < events.length; i += 7) feed(events.slice(i, i + 7))
  feed()
  expect(got).toEqual([
    { thinking: "hm", id: "mmate-0" },
    { thinking: "", id: "mmate-0", metadata: { signature: "SIG", _completeThinking: "hm" } },
    { thinking: "", done: true },
    { text: "ok" },
    { call: { id: "t", name: "ls", input: { a: 1 } } },
  ])
  expect(() => stream(() => {})('data: {"type":"error","error":{"message":"boom"}}\n')).toThrow("boom")
})

test("a chat asks for the model's output limit, unless an extension sets `max_tokens`", () => {
  const messages = [{ role: 1, content: [{ value: "hi" }] }]
  // What Copilot Chat passes.
  expect(request(MODEL, messages, { modelOptions: { _capturingTokenCorrelationId: "x" } }).max_tokens).toBe(32_000)
  expect(request(MODEL, messages, { modelOptions: { max_tokens: 100 } }).max_tokens).toBe(100)
})

test("a tool's image stays in its result", () => {
  const body = request(MODEL, [{ role: 1, content: [{ callId: "c1", content: [{ value: "the page" }, { mimeType: "image/png", data: new Uint8Array([1, 2]) }] }] }])
  expect(body.messages[0]!.content[0]!.content).toEqual([
    { type: "text", text: "the page" },
    { type: "image", source: { type: "base64", media_type: "image/png", data: "AQI=" } },
  ])
  // A whole screenshot is encoded in chunks.
  const data = Uint8Array.from({ length: 100_000 }, (_, i) => i % 251)
  const [image] = request(MODEL, [{ role: 1, content: [{ mimeType: "image/png", data }] }]).messages[0]!.content
  expect((image!.source as { data: string }).data).toBe(Buffer.from(data).toString("base64"))
})

test("a stream that ends before the message is closed is an error, even after whole text", () => {
  for (const closing of [{ type: "message_delta", delta: { stop_reason: "end_turn" } }, { type: "message_stop" }]) {
    const feed = stream(() => {})
    feed(sse({ type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "a" } }, { type: "content_block_stop", index: 0 }))
    expect(() => feed()).toThrow("ended before the model finished")
    feed(sse(closing))
    feed()
  }
})

test("an image counts as a flat figure, in a message and in a tool's result", () => {
  const image = { mimeType: "image/png", data: new Uint8Array(200_000) }
  expect(countTokens([image])).toBe(4784)
  expect(countTokens([{ callId: "c1", content: [image, image] }])).toBe(2 * 4784)
  expect(countTokens("12345678")).toBe(2)
})

test("a stream that ends in the middle of a call is an error", () => {
  const got: unknown[] = []
  const feed = stream((e) => got.push(e))
  feed(sse({ type: "content_block_start", index: 0, content_block: { type: "tool_use", id: "c1", name: "ls" } }, { type: "content_block_delta", index: 0, delta: { type: "input_json_delta", partial_json: '{"p":' } }))
  expect(() => feed()).toThrow("ended before the model finished")
  expect(got).toEqual([])
})

test("a call the model was writing when it was cut off is an error, not a call", () => {
  // Cut in the middle of the JSON, and cut where what arrived still reads as a whole input.
  for (const [reason, json] of [["max_tokens", '{"content":"export const'], ["max_tokens", ""], ["model_context_window_exceeded", "{}"]] as const) {
    const got: Event[] = []
    const feed = stream((e) => got.push(e))
    expect(() => feed(sse(...call(0, json), { type: "message_delta", delta: { stop_reason: reason } }))).toThrow(reason === "max_tokens" ? "output limit" : "context window")
    expect(got).toEqual([])
  }
  // Text cut off says so too.
  expect(() => stream(() => {})(sse({ type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "a" } }, { type: "message_delta", delta: { stop_reason: "max_tokens" } }))).toThrow("output limit")
})

test("a call that is not JSON is an error, and a whole one goes out before what follows it", () => {
  const bad = stream(() => {})
  expect(() => bad(sse(...call(0, '{"a":'), { type: "message_delta", delta: { stop_reason: "tool_use" } }))).toThrow("create_file is not valid JSON")
  const got: Event[] = []
  stream((e) => got.push(e))(sse(...call(0, '{"a":1}'), { type: "content_block_start", index: 1, content_block: { type: "text" } }, { type: "content_block_delta", index: 1, delta: { type: "text_delta", text: "done" } }))
  expect(got).toEqual([{ call: { id: "t0", name: "create_file", input: { a: 1 } } }, { text: "done" }])
})

test("no call is lost when a stream interleaves its blocks", () => {
  const got: Event[] = []
  const feed = stream((e) => got.push(e))
  const block = (index: number) => ({ type: "content_block_start", index, content_block: { type: "tool_use", id: `t${index}`, name: "ls" } })
  feed(sse(block(0), block(1), { type: "content_block_stop", index: 0 }, { type: "content_block_stop", index: 1 }, { type: "message_stop" }))
  feed()
  expect(got.map((e) => "call" in e && e.call.id)).toEqual(["t0", "t1"])
})

test("thinking goes back as thinking, with what its provider signed it with, never as the answer", () => {
  const signed = (signature: string, _completeThinking?: string) => ({ signature, ...(_completeThinking && { _completeThinking }) })
  const body = request(MODEL, [
    {
      role: 2,
      content: [
        // Piece by piece, then the signed part with the whole of it, then the end marker.
        { value: "h", metadata: undefined },
        { value: "m", metadata: undefined },
        { value: "", metadata: signed("S1", "hm") },
        { value: "", metadata: { vscode_reasoning_done: true } },
        // As the agent host hands a block back: the text as a list.
        { value: ["so"], metadata: signed("S2", "so") },
        { value: "", metadata: signed("S3") },
        { value: "", metadata: { redactedData: "R" } },
        { value: ["unsigned"], metadata: {} },
        { value: "answer" },
      ],
    },
  ])
  expect(body.messages[0]!.content).toEqual([
    { type: "thinking", thinking: "hm", signature: "S1" },
    { type: "thinking", thinking: "so", signature: "S2" },
    { type: "thinking", thinking: "", signature: "S3" },
    { type: "redacted_thinking", data: "R" },
    { type: "thinking", thinking: "unsigned", signature: "" },
    { type: "text", text: "answer" },
  ])
})

test("data parts are sent or said to be left out, in a message and in a tool's result", () => {
  const data = (mimeType: string, text: string) => ({ mimeType, data: new TextEncoder().encode(text) })
  const content = [data("text/x-json", '{"a":1}'), data("text/markdown", "# hi"), data("application/pdf", "%PDF"), data("application/zip", "PK"), data("stateful_marker", "m\\r"), data("cache_control", "ephemeral"), { value: { node: 1 } }]
  const sent = [
    { type: "text", text: '{"a":1}' },
    { type: "text", text: "# hi" },
    { type: "document", source: { type: "base64", media_type: "application/pdf", data: "JVBERg==" } },
    { type: "text", text: "[an attachment was here (application/zip); it cannot be sent to this model]" },
    { type: "text", text: '{"node":1}' },
  ]
  const lost: string[] = []
  const body = request(MODEL, [{ role: 1, content }, { role: 1, content: [{ callId: "c1", content }] }], {}, (what) => lost.push(what))
  expect(body.messages[0]!.content.slice(0, 5)).toEqual(sent)
  expect(body.messages[0]!.content[5]!.content).toEqual(sent)
  expect(lost).toEqual(["an attachment (application/zip)", "an attachment (application/zip)"])
})

test("a request refused over its thinking goes again with less of it", () => {
  expect(refusedThinking('mmate: 400 {"error":{"message":"Invalid `signature` in `thinking` block. The block is bound to a different conversation."}}')).toBe(true)
  expect(refusedThinking("mmate: 400 reasoning_content is not supported in input messages")).toBe(true)
  expect(refusedThinking("mmate: 529 thinking is overloaded")).toBe(false)
  const thought = (text: string) => ({ value: text, metadata: { signature: text } })
  const call = (callId: string) => ({ callId, name: "ls", input: {} })
  const result = (callId: string) => ({ callId, content: [] })
  const body = request(MODEL, [
    { role: 1, content: [{ value: "hi" }] },
    { role: 2, content: [thought("only a thought")] },
    { role: 1, content: [{ value: "again" }] },
    { role: 2, content: [thought("earlier"), { value: "ok" }] },
    { role: 1, content: [{ value: "go" }] },
    { role: 2, content: [thought("loop"), call("c1")] },
    { role: 1, content: [result("c1"), { value: "a reminder beside the result" }] },
  ])
  const signatures = (b: typeof body) => b.messages.flatMap((m) => m.content.flatMap((c) => (c.signature ? [c.signature] : [])))
  expect(withLessThinking(body).map(signatures)).toEqual([["loop"], []])
  // The turn that was only a thought is gone with it.
  expect(withLessThinking(body)[0]!.messages.map((m) => m.role)).toEqual(["user", "user", "assistant", "user", "assistant", "user"])
  // Nothing of an earlier turn's to leave out, and nothing at all.
  expect(withLessThinking(request(MODEL, [{ role: 1, content: [{ value: "go" }] }, { role: 2, content: [thought("loop"), call("c1")] }, { role: 1, content: [result("c1")] }])).map(signatures)).toEqual([[]])
  expect(withLessThinking(request(MODEL, [{ role: 1, content: [{ value: "go" }] }]))).toEqual([])
})

test("what the instructions cannot hold is said to be left out", () => {
  const lost: string[] = []
  const content = [{ value: "be brief" }, { mimeType: "application/pdf", data: new TextEncoder().encode("%PDF") }]
  const body = request(MODEL, [{ role: 3, content }], {}, (what) => lost.push(what))
  expect(body.system).toEqual([{ type: "text", text: "be brief" }])
  expect(lost).toEqual(["the document in the instructions"])
})

test("a request refused without a router goes again without the thinking or the PDFs", () => {
  expect(refusedThinking("mmate: 400 The encrypted content gAAA...aLY= could not be verified.")).toBe(true)
  expect(refusedThinking("mmate: 400 Corrupted thought signature.")).toBe(true)
  expect(refusedThinking('mmate: 400 {"error":{"code":"invalid_encrypted_content"}}')).toBe(true)
  const pdf = { mimeType: "application/pdf", data: new TextEncoder().encode("%PDF") }
  const body = request(MODEL, [
    { role: 1, content: [pdf, { value: "read it" }] },
    { role: 2, content: [{ callId: "c1", name: "open", input: {} }] },
    { role: 1, content: [{ callId: "c1", content: [pdf] }] },
  ])
  const [bare, how] = resend(body, "mmate: 400 The PDF specified was password protected.")!
  expect(how).toBe("with a note in place of each PDF")
  expect(JSON.stringify(bare.messages)).not.toContain('"document"')
  expect(JSON.stringify(bare.messages).match(/a PDF was here/g)).toHaveLength(2)
  // Once: nothing is left to take out. A conversation too long, and a failure that is not a refusal, are VS Code's.
  expect(resend(bare, "mmate: 400 The PDF specified was password protected.")).toBeUndefined()
  expect(resend(body, "mmate: 400 prompt is too long: 210000 tokens > 200000 maximum")).toBeUndefined()
  expect(resend(body, "mmate: 400 This model's maximum context length is 128000 tokens.")).toBeUndefined()
  expect(resend(body, "mmate: 500 overloaded")).toBeUndefined()
})
