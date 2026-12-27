import { expect, test } from "bun:test"
import { install, Position, type Range } from "./vscode-stub.ts"

install()
const { NextEditProvider, register, toItem } = await import("../../src/edits.ts")

/** A document as the editor holds it: the lines of its text, the last one without a line end. */
function document(lines: string[]) {
  const offset = (p: Position) => lines.slice(0, p.line).reduce((n, l) => n + l.length + 1, 0) + p.character
  return {
    lineCount: lines.length,
    lineAt: (n: number) => ({ range: { end: new Position(n, lines[n]!.length) } }),
    getText: (r: Range) => lines.join("\n").slice(offset(r.start), offset(r.end)),
    offset,
    text: lines.join("\n"),
  }
}

/** What the editor does with the item. */
function apply(doc: ReturnType<typeof document>, item: { insertText: string; range: Range }) {
  return doc.text.slice(0, doc.offset(item.range.start)) + item.insertText + doc.text.slice(doc.offset(item.range.end))
}

/** What the router means: the lines `[start, end)` become `lines`, and an edit past the end adds to it. */
function meant(lines: string[], e: { startLine: number; endLine: number; lines: string[] }) {
  return [...lines.slice(0, e.startLine), ...e.lines, ...lines.slice(e.endLine)].join("\n")
}

test("an edit becomes the range and text that leave the document as the router meant", () => {
  // xorshift32: the same cases every run, so a failure can be replayed.
  let seed = 7
  const below = (n: number) => {
    seed ^= seed << 13
    seed ^= seed >>> 17
    seed ^= seed << 5
    return (seed >>> 0) % n
  }
  const words = ["let a = 1", "", "  é😀", "}", "x"]
  let produced = 0
  for (let i = 0; i < 5000; i++) {
    const lines = Array.from({ length: 1 + below(6) }, () => words[below(words.length)]!)
    const start = below(lines.length + 2)
    const end = start + below(4)
    const edit = { startLine: start, endLine: end, lines: Array.from({ length: below(4) }, () => words[below(words.length)]!) }
    const doc = document(lines)
    const item = toItem(doc as never, edit)
    const want = meant(lines, edit)
    if (!item) {
      // Nothing to suggest means nothing would change.
      expect(want).toBe(doc.text)
      continue
    }
    produced++
    expect(apply(doc, item as never)).toBe(want)
  }
  expect(produced).toBeGreaterThan(2000)
})

test("an edit that changes nothing is no suggestion", () => {
  const doc = document(["a", "b", "c"])
  expect(toItem(doc as never, { startLine: 1, endLine: 2, lines: ["b"] })).toBeUndefined()
  expect(toItem(doc as never, { startLine: 3, endLine: 3, lines: [] })).toBeUndefined()
})

test("next edits the editor refuses to register do not stop the extension", () => {
  const provider = new NextEditProvider({} as never, {} as never)
  register(provider)
  expect(provider.refused).toContain("API proposal")
})
