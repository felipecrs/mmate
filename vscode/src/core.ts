import { Core, initSync } from "../wasm/mmate_wasm.js"
import type { Backend, Completion, CompletionRequest, EditRequest, ModelInfo, Plan, PredictedEdit } from "./mmate.ts"

/** What the core needs from the platform: the module, the config text and the keys. Everything else (what to send to a
 *  model, what its answer means, the prompts of completions and edits) is the Rust core, the code the router runs. */
export interface CoreDeps {
  /** The bytes of `wasm/mmate_wasm_bg.wasm`. */
  wasm: () => Promise<Uint8Array>
  /** `config.jsonc` text: the setting, else the file mmate keeps. Empty when there is none. */
  config: () => Promise<string>
  /** The key of a provider, by the variable or credential name its `auth` names. */
  secret: (name: string) => Promise<string | undefined>
  /** In a browser: providers are reached from a page, which Anthropic only allows with an extra header. */
  web?: boolean
  fetch?: typeof fetch
  /** Told what a chat's provider could not be sent. */
  warn?: (message: string) => void
}

let initialized = false

const textOf = (message: { content?: { type: string; text?: string }[] }) =>
  (message.content ?? [])
    .filter((b) => b.type === "text")
    .map((b) => b.text ?? "")
    .join("")

/** The models of the config, reached directly with `fetch`: no router and no process, so it works alone and in VS Code
 *  for the Web. It cannot see what only the router reads (opencode's models, a ChatGPT login, a discovery cache). */
export class CoreBackend implements Backend {
  #core?: Promise<Core>
  readonly #cache = new Map<string, string>()

  constructor(readonly deps: CoreDeps) {}

  /** The config or a key changed: read them again. */
  reload() {
    this.#core = undefined
    this.#cache.clear()
  }

  core(): Promise<Core> {
    this.#core ??= this.#load().catch((e) => {
      this.#core = undefined
      throw e
    })
    return this.#core
  }

  async #load(): Promise<Core> {
    if (!initialized) {
      initSync({ module: await this.deps.wasm() })
      initialized = true
    }
    const text = await this.deps.config()
    if (!text.trim()) throw new Error('there are no models yet: add providers and models to the setting "mmate.config"')
    const core = new Core(text)
    const secrets: Record<string, string> = {}
    for (const { name } of JSON.parse(core.keys()) as { name: string }[]) {
      const value = await this.deps.secret(name)
      if (value) secrets[name] = value
    }
    core.setSecrets(JSON.stringify(secrets))
    return core
  }

  /** The keys the providers ask for, so each can be asked for once. */
  async keys(): Promise<{ name: string; provider: string }[]> {
    return JSON.parse((await this.core()).keys())
  }

  async models(): Promise<ModelInfo[]> {
    return JSON.parse((await this.core()).models())
  }

  async plan(): Promise<Plan> {
    return JSON.parse((await this.core()).plan())
  }

  /** Sends one request to the provider of `handle`; an error status is the message the provider gave. */
  async #send(core: Core, handle: string, body: unknown, signal: AbortSignal, lost?: (message: string) => void): Promise<Response> {
    const missing = core.missingKey(handle)
    if (missing) throw new Error(`mmate: ${missing}`)
    const sent = JSON.parse(core.prepare(handle, JSON.stringify(body), false)) as { url: string; headers: Record<string, string>; body: string; api: string; dropped: string[] }
    if (sent.dropped.length) lost?.(`Left out of the request to ${handle}: ${sent.dropped.join(", ")}`)
    const headers = { ...sent.headers }
    // A page may not set these; the platform does.
    for (const name of ["user-agent", "content-length", "host"]) delete headers[name]
    if (this.deps.web && sent.api === "messages") headers["anthropic-dangerous-direct-browser-access"] = "true"
    const res = await (this.deps.fetch ?? fetch)(sent.url, { method: "POST", headers, body: sent.body, signal })
    if (!res.ok) {
      const reply = JSON.parse(core.reply(handle, res.status, await res.text())) as { error?: { message?: string } }
      throw new Error(`mmate: ${res.status} ${reply.error?.message ?? "the model failed"}`)
    }
    return res
  }

  async messages(body: unknown, signal: AbortSignal): Promise<Response> {
    const core = await this.core()
    const handle = (body as { model: string }).model
    const res = await this.#send(core, handle, body, signal, this.deps.warn)
    const headers = { "content-type": "text/event-stream" }
    if (!(body as { stream?: boolean }).stream) return new Response(core.reply(handle, 200, await res.text()), { headers: { "content-type": "application/json" } })
    const stream = core.stream(handle)
    const out = res.body!.pipeThrough(
      new TransformStream<Uint8Array, Uint8Array>({
        transform(chunk, controller) {
          const events = stream.feed(chunk)
          if (events.length) controller.enqueue(events)
        },
        flush(controller) {
          const events = stream.finish()
          if (events.length) controller.enqueue(events)
        },
      }),
    )
    return new Response(out, { headers })
  }

  /** The model's whole answer to an Anthropic request, as text. */
  async #text(core: Core, model: string, body: unknown, signal: AbortSignal): Promise<string> {
    const res = await this.#send(core, model, body, signal)
    return textOf(JSON.parse(core.reply(model, res.status, await res.text())))
  }

  async complete(request: CompletionRequest, signal: AbortSignal): Promise<Completion> {
    const core = await this.core()
    const asked = JSON.stringify(request)
    const { model, body } = JSON.parse(core.completeBody(asked)) as { model: string; body: unknown }
    const key = `${model}|${asked}`
    const cached = this.#cache.get(key)
    if (cached !== undefined) return { text: cached, model, cached: true }
    const text = core.completeClean(asked, await this.#text(core, model, body, signal))
    this.#cache.set(key, text)
    if (this.#cache.size > 200) this.#cache.delete(this.#cache.keys().next().value!)
    return { text, model, cached: false }
  }

  async edit(request: EditRequest, signal: AbortSignal): Promise<{ edits: PredictedEdit[]; model: string }> {
    const core = await this.core()
    const asked = JSON.stringify(request)
    const { model, body } = JSON.parse(core.editBody(asked)) as { model: string; body: unknown }
    return { edits: JSON.parse(core.editParse(asked, await this.#text(core, model, body, signal))), model }
  }

  dispose() {}
}
