import { expect, test } from "bun:test"
import { request, stream, type Event } from "../../src/convert.ts"

test("a chat becomes an Anthropic request, tool results and images included", () => {
  const body = request(
    "m",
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
  const body = request("m", [
    { role: 3, content: [{ value: "You are an agent." }] },
    { role: 1, content: [{ value: "hi" }] },
  ])
  expect((body as any).system).toEqual([{ type: "text", text: "You are an agent." }])
  expect(body.messages.map((m) => m.role)).toEqual(["user"])
})

test("the picked reasoning effort reaches the router, and no pick sends none", () => {
  const withPick = request("m", [{ role: 1, content: [{ value: "hi" }] }], { modelConfiguration: { reasoningEffort: "high" } })
  expect(withPick.output_config).toEqual({ effort: "high" })
  const untouched = request("m", [{ role: 1, content: [{ value: "hi" }] }])
  expect(untouched.output_config).toBeUndefined()
})

test("an SSE stream becomes text, thinking and whole tool calls, even in odd chunks", () => {
  const got: Event[] = []
  const feed = stream((e) => got.push(e))
  const sse = [
    { type: "content_block_start", index: 0, content_block: { type: "thinking" } },
    { type: "content_block_delta", index: 0, delta: { type: "thinking_delta", thinking: "hm" } },
    { type: "content_block_stop", index: 0 },
    { type: "content_block_delta", index: 1, delta: { type: "text_delta", text: "ok" } },
    { type: "content_block_start", index: 2, content_block: { type: "tool_use", id: "t", name: "ls" } },
    { type: "content_block_delta", index: 2, delta: { type: "input_json_delta", partial_json: '{"a"' } },
    { type: "content_block_delta", index: 2, delta: { type: "input_json_delta", partial_json: ":1}" } },
    { type: "content_block_stop", index: 2 },
  ]
    .map((e) => `data: ${JSON.stringify(e)}\n\n`)
    .join("")
  for (let i = 0; i < sse.length; i += 7) feed(sse.slice(i, i + 7))
  expect(got).toEqual([{ thinking: "hm" }, { thinking: "", done: true }, { text: "ok" }, { call: { id: "t", name: "ls", input: { a: 1 } } }])
  expect(() => stream(() => {})('data: {"type":"error","error":{"message":"boom"}}\n')).toThrow("boom")
})
