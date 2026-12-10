/** Inline completions and next edits that keep failing: every failure goes to the log, and three in a row turn the
 *  status bar yellow until one succeeds. */
export class Health {
  #failures = 0
  lastError: string | undefined

  constructor(
    readonly log: (message: string) => void,
    readonly changed: () => void,
  ) {}

  get failing() {
    return this.#failures >= 3
  }

  ok() {
    const was = this.failing
    this.#failures = 0
    this.lastError = undefined
    if (was) this.changed()
  }

  fail(what: string, e: unknown) {
    this.lastError = `${what} failed: ${e instanceof Error ? e.message : String(e)}`
    this.log(this.lastError)
    this.#failures++
    if (this.failing) this.changed()
  }
}
