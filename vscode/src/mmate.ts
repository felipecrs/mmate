import { join } from "node:path"
import { startDetached } from "./run.ts"
import { stateDir } from "./state.ts"

/** What the router says about one model (`GET /__models`). */
export interface ModelInfo {
  handle: string
  id: string
  name: string | null
  family: string
  provider: string
  context: number | null
  maxOutput: number | null
  vision: boolean
}

/** `GET /__vscode/plan`: which model suits which job. */
export interface Plan {
  roles: Record<string, string>
  models: ModelInfo[]
}

export interface CompletionRequest {
  model?: string
  prefix: string
  suffix: string
  language: string
  path: string
  neighbors: { path: string; text: string }[]
  multiline: boolean
  maxTokens?: number
}

export interface Completion {
  text: string
  model: string
  cached: boolean
}

export interface Settings {
  url: () => string
  binary: () => string
}

/** The router: a shared process mmate starts on demand. The extension holds a registration open, so the router
 *  stays while an editor is using it and leaves with the last one. */
export class Router {
  readonly #registration = new AbortController()
  #registered = false
  #starting?: Promise<void>

  constructor(readonly settings: Settings) {}

  url = () => this.settings.url().replace(/\/$/, "")

  async #get(path: string, signal?: AbortSignal): Promise<Response> {
    const res = await fetch(this.url() + path, { signal: signal ?? AbortSignal.timeout(5000) })
    if (!res.ok) throw new Error(`${path}: ${res.status}`)
    return res
  }

  /** Makes sure a router answers, starting one when there is none. */
  ensure(): Promise<void> {
    this.#starting ??= this.#start().finally(() => (this.#starting = undefined))
    return this.#starting
  }

  async #start(): Promise<void> {
    const up = () => this.#get("/__healthz").then(() => true, () => false)
    if (!(await up())) {
      const binary = this.settings.binary()
      const started = startDetached(binary, ["serve", "--on-demand"], join(stateDir(), "router.log"))
      // A router of ours that exits has usually lost a race to one another editor window started at the same moment,
      // so the wait goes on until the winner answers.
      for (let i = 0; i < 40 && !(await up()); i++) await new Promise((r) => setTimeout(r, 250))
      if (!(await up())) {
        const why = [started.failed() ?? "it did not answer in 10 seconds", started.output() && `its output: ${started.output()}`].filter(Boolean).join("; ")
        throw new Error(`no router answers at ${this.url()}: started "${binary} serve --on-demand", ${why}. Is mmate installed (setting mmate.binary)?`)
      }
    }
    if (!this.#registered) {
      this.#registered = true
      fetch(this.url() + "/__register", { signal: this.#registration.signal }).then(
        () => (this.#registered = false),
        () => (this.#registered = false),
      )
    }
  }

  async models(): Promise<ModelInfo[]> {
    await this.ensure()
    return (await this.#get("/__models")).json() as Promise<ModelInfo[]>
  }

  async plan(): Promise<Plan> {
    await this.ensure()
    return (await this.#get("/__vscode/plan")).json() as Promise<Plan>
  }

  async complete(request: CompletionRequest, signal: AbortSignal): Promise<Completion> {
    await this.ensure()
    const res = await fetch(this.url() + "/__complete", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(request),
      signal,
    })
    if (!res.ok) throw new Error(`mmate: ${res.status} ${(await res.text()).slice(0, 300)}`)
    return (await res.json()) as Completion
  }

  /** A chat request in the Anthropic API; the body is an SSE stream. */
  async messages(body: unknown, signal: AbortSignal): Promise<Response> {
    await this.ensure()
    const res = await fetch(this.url() + "/v1/messages", {
      method: "POST",
      headers: { "content-type": "application/json", "anthropic-version": "2023-06-01" },
      body: JSON.stringify(body),
      signal,
    })
    if (!res.ok) throw new Error(`mmate: ${res.status} ${(await res.text()).slice(0, 300)}`)
    return res
  }

  dispose() {
    this.#registration.abort()
  }
}
