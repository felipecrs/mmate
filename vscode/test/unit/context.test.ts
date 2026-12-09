import { expect, test } from "bun:test"
import { neighbors, similarity, wantsBlock } from "../../src/context.ts"

test("the open files most like the code at the cursor come first, and unrelated ones not at all", () => {
  const around = "function parseConfig(text) { return JSON.parse(text) }"
  const docs = [
    { path: "a.ts", text: "export function loadConfig(text) { return parseConfig(text) }" },
    { path: "b.ts", text: "const unrelated = 1; let other = 2" },
    { path: "c.ts", text: "function parseConfig(text) { return JSON.parse(text); } parseConfig(text)" },
  ]
  expect(neighbors(around, docs).map((d) => d.path)).toEqual(["c.ts", "a.ts"])
  expect(similarity(new Set(), new Set(["x"]))).toBe(0)
})

test("a block is asked for only at the end of a line", () => {
  expect(wantsBlock("")).toBe(true)
  expect(wantsBlock("   ")).toBe(true)
  expect(wantsBlock(");")).toBe(false)
})
