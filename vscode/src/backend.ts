import type { Backend, Completion, CompletionRequest, EditRequest, ModelInfo, Plan, PredictedEdit } from "./mmate.ts"

export type Mode = "auto" | "router" | "standalone"

/** Which of the two serves the models. The router has everything (opencode's models, a ChatGPT login, the dashboard's view of
 *  each request); the core works alone and in a browser. `auto` takes the router when one answers or can be started, and
 *  the core when not, so installing the extension is enough to have it work. */
export class Auto implements Backend {
  #chosen?: Backend

  constructor(
    /** Absent where no process can run (a browser). */
    readonly router: Backend | undefined,
    readonly core: Backend,
    readonly mode: () => Mode,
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
      return (this.#chosen = this.router)
    } catch (e) {
      if (mode === "router") throw e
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
