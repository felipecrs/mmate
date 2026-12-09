import { expect, test } from "bun:test"
import { anthropicEvents, anthropicUsage, convert, foldMessage, fromAnthropic, usageOf } from "./convert"

async function* from(events: any[]) {
  for (const e of events) yield e
}
const collect = async (events: any[]) => {
  const out: any[] = []
  for await (const e of anthropicEvents(from(events), "msg_1", "m")) out.push(e)
  return out
}

test("system blocks keep their cache breakpoints", () => {
  const { system } = fromAnthropic(
    { system: [{ type: "text", text: "a", cache_control: { type: "ephemeral", ttl: "1h" } }, { type: "text", text: "b" }], messages: [] },
    "anthropic",
  )
  expect(system).toEqual([{ type: "text", text: "a", cache: { type: "ephemeral", ttl: "1h" } }, { type: "text", text: "b" }])
})

test("a thinking block's signature goes back as the reasoning part's encrypted field", () => {
  const { messages } = fromAnthropic(
    { messages: [{ role: "assistant", content: [{ type: "thinking", thinking: "hmm", signature: "SIG" }, { type: "text", text: "ok" }] }] },
    "anthropic",
  )
  expect(messages[0].content[0]).toEqual({ type: "reasoning", text: "hmm", encrypted: "SIG" })
})

test("redacted thinking is kept under the provider's metadata key", () => {
  const { messages } = fromAnthropic({ messages: [{ role: "assistant", content: [{ type: "redacted_thinking", data: "D" }] }] }, "anthropic")
  expect(messages[0].content[0].native).toEqual({ anthropic: { redactedData: "D" } })
})

test("tool results become a tool message, with the name of their call and the error flag", () => {
  const { messages } = fromAnthropic(
    {
      messages: [
        { role: "assistant", content: [{ type: "tool_use", id: "t1", name: "weather", input: { city: "Paris" } }] },
        { role: "user", content: [{ type: "tool_result", tool_use_id: "t1", content: "sunny", is_error: true }, { type: "text", text: "and?" }] },
      ],
    },
    "anthropic",
  )
  expect(messages[1].role).toBe("tool")
  expect(messages[1].content[0]).toMatchObject({ id: "t1", name: "weather", result: { type: "error", value: "sunny" } })
  expect(messages[2]).toEqual({ role: "user", content: [{ type: "text", text: "and?" }] })
})

test("images become data URLs and urls pass as they are", () => {
  const { messages } = fromAnthropic(
    {
      messages: [
        { role: "user", content: [{ type: "image", source: { type: "base64", media_type: "image/png", data: "AAAA" } }, { type: "image", source: { type: "url", url: "https://x/y.png" } }] },
      ],
    },
    "anthropic",
  )
  expect(messages[0].content.map((p: any) => p.media)).toEqual(["data:image/png;base64,AAAA", "https://x/y.png"])
})

test("usage maps cached and uncached input apart", () => {
  expect(anthropicUsage({ inputTokens: 100, cacheReadInputTokens: 60, cacheWriteInputTokens: 10, outputTokens: 5 })).toEqual({
    input_tokens: 30,
    cache_read_input_tokens: 60,
    cache_creation_input_tokens: 10,
    output_tokens: 5,
  })
  expect(anthropicUsage({ nonCachedInputTokens: 7, outputTokens: 1 }).input_tokens).toBe(7)
})

test("text streams as Anthropic events in order, ending in end_turn", async () => {
  const events = await collect([
    { type: "text-start", id: "a" },
    { type: "text-delta", id: "a", text: "Hel" },
    { type: "text-delta", id: "a", text: "lo" },
    { type: "text-end", id: "a" },
    { type: "finish", reason: "stop", usage: { inputTokens: 3, outputTokens: 2 } },
  ])
  expect(events.map((e) => e.type)).toEqual(["message_start", "content_block_start", "content_block_delta", "content_block_delta", "content_block_stop", "message_delta", "message_stop"])
  expect(events.at(-2).delta.stop_reason).toBe("end_turn")
  expect(events.at(-2).usage).toMatchObject({ input_tokens: 3, output_tokens: 2 })
})

test("thinking streams with its signature, then text in a second block", async () => {
  const events = await collect([
    { type: "reasoning-start", id: "r", native: { anthropic: { signature: "SIG" } } },
    { type: "reasoning-delta", id: "r", text: "think" },
    { type: "reasoning-end", id: "r" },
    { type: "text-delta", id: "t", text: "done" },
    { type: "finish", reason: "stop" },
  ])
  const starts = events.filter((e) => e.type === "content_block_start")
  expect(starts.map((e) => e.content_block.type)).toEqual(["thinking", "text"])
  expect(events.some((e) => e.delta?.type === "signature_delta" && e.delta.signature === "SIG")).toBe(true)
  expect(events.filter((e) => e.type === "content_block_start").map((e) => e.index)).toEqual([0, 1])
})

test("a tool call streams its arguments and the stop reason is tool_use", async () => {
  const events = await collect([
    { type: "tool-input-start", id: "t1", name: "weather" },
    { type: "tool-input-delta", id: "t1", name: "weather", text: '{"city"' },
    { type: "tool-input-delta", id: "t1", name: "weather", text: ':"Paris"}' },
    { type: "tool-input-end", id: "t1", name: "weather" },
    { type: "tool-call", id: "t1", name: "weather", input: { city: "Paris" } },
    { type: "finish", reason: "stop" },
  ])
  const json = events.filter((e) => e.delta?.type === "input_json_delta").map((e) => e.delta.partial_json).join("")
  expect(JSON.parse(json)).toEqual({ city: "Paris" })
  expect(events.filter((e) => e.type === "content_block_start")).toHaveLength(1)
  expect(events.at(-2).delta.stop_reason).toBe("tool_use")
})

test("a tool call that arrives whole is sent as one block", async () => {
  const events = await collect([{ type: "tool-call", id: "t1", name: "weather", input: { city: "Rome" } }, { type: "finish", reason: "tool-calls" }])
  const json = events.filter((e) => e.delta?.type === "input_json_delta").map((e) => e.delta.partial_json).join("")
  expect(JSON.parse(json)).toEqual({ city: "Rome" })
  expect(events.filter((e) => e.type === "content_block_stop")).toHaveLength(1)
})

test("the non-streaming message is the events folded", async () => {
  const message = await foldMessage(
    anthropicEvents(
      from([
        { type: "reasoning-start", id: "r", native: { anthropic: { signature: "SIG" } } },
        { type: "reasoning-delta", id: "r", text: "think" },
        { type: "text-delta", id: "t", text: "ok" },
        { type: "tool-input-start", id: "c", name: "f" },
        { type: "tool-input-delta", id: "c", name: "f", text: '{"a":1}' },
        { type: "finish", reason: "tool-calls", usage: { inputTokens: 4, outputTokens: 9 } },
      ]),
      "msg_1",
      "m",
    ),
    "msg_1",
    "m",
  )
  expect(message.content).toEqual([
    { type: "thinking", thinking: "think", signature: "SIG" },
    { type: "text", text: "ok" },
    { type: "tool_use", id: "c", name: "f", input: { a: 1 } },
  ])
  expect(message.stop_reason).toBe("tool_use")
  expect(message.usage.output_tokens).toBe(9)
})

test("chat completions: roles, tool calls and results convert", () => {
  const { system, messages } = convert([
    { role: "system", content: "be brief" },
    { role: "user", content: "hi" },
    { role: "assistant", content: "", tool_calls: [{ id: "c1", function: { name: "f", arguments: '{"a":1}' } }] },
    { role: "tool", tool_call_id: "c1", content: "res" },
  ])
  expect(system).toBe("be brief")
  expect(messages[1].content[0]).toMatchObject({ type: "tool-call", id: "c1", name: "f", input: { a: 1 } })
  expect(messages[2]).toMatchObject({ role: "tool", content: [{ id: "c1", name: "f", result: { type: "text", value: "res" } }] })
  expect(usageOf({ inputTokens: 5, outputTokens: 2, cacheReadInputTokens: 3 })).toMatchObject({ prompt_tokens: 5, completion_tokens: 2, prompt_tokens_details: { cached_tokens: 3 } })
})
