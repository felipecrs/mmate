import type { Backend, Completion, CompletionRequest, EditRequest, ModelInfo, Plan, PredictedEdit } from "./mmate.ts"

export type Mode = "auto" | "router" | "standalone"

/** Which of the two serves the models. The router has everything (opencode's models, a ChatGPT login, the dashboard's view of
 *  each request); the core works alone and in a browser. `auto` takes the router when one answers or can be started, and
 *  the core when not, so installing the extension is enough to have it work. */
export class Auto implements Backend {
  #chosen?: Backend
  /** Why `auto` last went without the router, so the same reason is not told every minute. */
  #why?: string

  constructor(
    /** Absent where no process can run (a browser). */
    readonly router: Backend | undefined,
    readonly core: Backend,
    readonly mode: () => Mode,
    readonly fellBack: (why: string) => void = () => {},
  ) {}

  /** `router` or `standalone`, once chosen. */
  get using(): "router" | "standalone" | undefined {
    return this.#chosen === undefined ? undefined : this.#chosen === this.core ? "standalone" : "router"
  }

  /** Choose again: the router may have appeared since (mmate installed, a router started). */
  reset() {
    this.#chosen = undefined
  }

  async #pick(): Promise<Backend> {
    if (this.#chosen) return this.#chosen
    const mode = this.mode()
    if (mode === "standalone" || !this.router) return (this.#chosen = this.core)
    try {
      await this.router.models()
      this.#why = undefined
      return (this.#chosen = this.router)
    } catch (e) {
      if (mode === "router") throw e
      // `fetch` says only "fetch failed"; its cause says what and where, or only its code (`localhost` refused).
      const { message, cause } = e as Error & { cause?: Error & { code?: string } }
      const why = cause ? `${message}: ${cause.message || cause.code}` : message
      if (why !== this.#why) this.fellBack((this.#why = why))
      return (this.#chosen = this.core)
    }
  }

  async models(): Promise<ModelInfo[]> {
    return (await this.#pick()).models()
  }
  async plan(): Promise<Plan> {
    return (await this.#pick()).plan()
  }
  async complete(request: CompletionRequest, signal: AbortSignal): Promise<Completion> {
    return (await this.#pick()).complete(request, signal)
  }
  async edit(request: EditRequest, signal: AbortSignal): Promise<{ edits: PredictedEdit[]; model: string }> {
    return (await this.#pick()).edit(request, signal)
  }
  async messages(body: unknown, signal: AbortSignal): Promise<Response> {
    return (await this.#pick()).messages(body, signal)
  }

  dispose() {
    this.router?.dispose()
    this.core.dispose()
  }
}
