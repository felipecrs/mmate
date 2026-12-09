import { expect, test } from "bun:test"
import { History, lineChange } from "../../src/history.ts"

test("a change is the lines it touched, before and after", () => {
  const prev = "let a = 1\nlet b = 2\nlet c = 3"
  // `let` becomes `const` on the second line.
  const offset = prev.indexOf("let b")
  const next = prev.slice(0, offset) + "const" + prev.slice(offset + 3)
  expect(lineChange("a.ts", prev, next, offset, 3, "const")).toEqual({ path: "a.ts", line: 1, before: "let b = 2", after: "const b = 2" })
  // A pasted block of two lines replaces one.
  const pasted = lineChange("a.ts", "x\ny\nz", "x\nA\nB\nz", 2, 1, "A\nB")
  expect(pasted).toEqual({ path: "a.ts", line: 1, before: "y", after: "A\nB" })
})

test("typing on one line is one edit, and typing it back is none", () => {
  const h = new History()
  h.record({ path: "a.ts", line: 3, before: "let", after: "let x" })
  h.record({ path: "a.ts", line: 3, before: "let x", after: "let xy" })
  expect(h.recent()).toEqual([{ path: "a.ts", line: 3, before: "let", after: "let xy" }])
  h.record({ path: "a.ts", line: 3, before: "let xy", after: "let" })
  expect(h.size).toBe(0)
})

test("another line, or another file, is another edit, and only the last ones are kept", () => {
  const h = new History(3)
  for (let i = 0; i < 5; i++) h.record({ path: "a.ts", line: i, before: "a", after: "b" })
  h.record({ path: "b.ts", line: 4, before: "a", after: "b" })
  expect(h.recent().map((c) => `${c.path}:${c.line}`)).toEqual(["a.ts:3", "a.ts:4", "b.ts:4"])
  expect(h.recent(1)).toHaveLength(1)
})
