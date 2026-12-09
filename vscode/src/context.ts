// What a completion request carries besides the text around the cursor. Plain functions, so `bun test` runs them.

const words = (text: string) => new Set(text.match(/[A-Za-z_][A-Za-z0-9_]{2,}/g) ?? [])

/** How alike two texts are: the share of identifiers they have in common. Cheap, and what Copilot's own
 *  neighbouring-tabs context is built on. */
export function similarity(a: Set<string>, b: Set<string>): number {
  if (!a.size || !b.size) return 0
  let common = 0
  for (const w of a) if (b.has(w)) common++
  return common / (a.size + b.size - common)
}

export interface Doc {
  path: string
  text: string
}

/** The open files most like the code around the cursor, best first. */
export function neighbors(around: string, docs: readonly Doc[], count = 4): Doc[] {
  const mine = words(around)
  return docs
    .map((d) => ({ d, score: similarity(mine, words(d.text.slice(0, 20_000))) }))
    .filter((x) => x.score > 0.02)
    .sort((x, y) => y.score - x.score)
    .slice(0, count)
    .map((x) => x.d)
}

/** A block is worth asking for when the cursor ends its line (nothing to the right but blanks); in the middle of a
 *  line only its rest is. */
export const wantsBlock = (lineAfterCursor: string): boolean => lineAfterCursor.trim() === ""
