// What the user just changed, as the router wants it: per line, oldest first. Plain functions, so `bun test` runs them.

export interface LineChange {
  path: string
  /** The first line the change touched (0-based). */
  line: number
  before: string
  after: string
}

const lineOf = (text: string, offset: number) => {
  let n = 0
  for (let i = text.indexOf("\n"); i >= 0 && i < offset; i = text.indexOf("\n", i + 1)) n++
  return n
}

/** A change as the lines it touched, before and after. `next` is the text once the change is in. */
export function lineChange(path: string, prev: string, next: string, offset: number, removed: number, inserted: string): LineChange {
  const line = lineOf(prev, offset)
  const lines = (text: string, count: number) => text.split("\n").slice(line, line + count + 1).join("\n")
  const oldNewlines = prev.slice(offset, offset + removed).split("\n").length - 1
  const newNewlines = inserted.split("\n").length - 1
  return { path, line, before: lines(prev, oldNewlines), after: lines(next, newNewlines) }
}

/** The last edits, newest last. Typing on one line is one edit: it keeps the line as it was first and as it is now. */
export class History {
  #changes: LineChange[] = []

  constructor(readonly limit = 20) {}

  record(change: LineChange) {
    const last = this.#changes.at(-1)
    if (last && last.path === change.path && last.line === change.line && !change.before.includes("\n") && !last.after.includes("\n")) {
      last.after = change.after
      // Typed back to what it was: nothing changed.
      if (last.before === last.after) this.#changes.pop()
      return
    }
    if (change.before !== change.after) this.#changes.push({ ...change })
    if (this.#changes.length > this.limit) this.#changes.shift()
  }

  recent(count = 8): LineChange[] {
    return this.#changes.slice(-count).map((c) => ({ ...c }))
  }

  /** Forgets the changes of one file, or of all of them. */
  clear(path?: string) {
    this.#changes = path === undefined ? [] : this.#changes.filter((c) => c.path !== path)
  }

  get size() {
    return this.#changes.length
  }
}
