import type { ChildProcess } from "node:child_process"
import { run } from "./run.ts"

/** What the router reads as "this request is from VS Code" (the audit log's `harness`). */
const USER_AGENT = "mmate-vscode"

/** What the router says about one model (`GET /__models`). */
export interface ModelInfo {
  handle: string
  id: string
  name: string | null
  /** What VS Code shows: the name and the provider, so models of one name stay apart. */
  label: string
  family: string
  provider: string
  context: number | null
  maxOutput: number | null
  /** Takes images, itself or through its `imageModel`. */
  vision: boolean
  /** The model's `reasoning` setup: the levels of its effort menu, and whether thinking can be off. */
  reasoning?: { levels: string[]; off: boolean } | null
}

/** One VS Code setting the router recommends. */
export interface PlannedSetting {
  key: string
  label: string
  detail: string
  value: unknown
}

/** `GET /__vscode/plan`: which model suits which job, and the settings that follow from it. */
export interface Plan {
  roles: Record<string, string>
  models: ModelInfo[]
  settings: PlannedSetting[]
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

/** One edit the router predicts: the lines `[startLine, endLine)` become `lines`. */
export interface PredictedEdit {
  startLine: number
  endLine: number
  lines: string[]
}

export interface EditRequest {
  model?: string
  path: string
  language: string
  /** The code around the cursor, and the line it starts at. */
  window: { startLine: number; text: string }
  cursor: { line: number; character: number }
  /** What the user just changed, oldest first. */
  history: { path: string; line: number; before: string; after: string }[]
  neighbors: { path: string; text: string }[]
}

/** What the extension needs from whatever serves the models: the router (full-featured, a process) or the core
 *  (WebAssembly, works alone and in the browser). */
export interface Backend {
  models(): Promise<ModelInfo[]>
  plan(): Promise<Plan>
  complete(request: CompletionRequest, signal: AbortSignal): Promise<Completion>
  edit(request: EditRequest, signal: AbortSignal): Promise<{ edits: PredictedEdit[]; model: string }>
  /** A chat request in the Anthropic API; the body is an SSE stream. */
  messages(body: unknown, signal: AbortSignal): Promise<Response>
  dispose(): void
}

export interface Settings {
  /** The router's address when the user set one; otherwise mmate says where it is. */
  url: () => string | undefined
  binary: () => string
}

/** The router: a shared process mmate starts on demand. The extension holds one `mmate attach` command open for as
 *  long as the editor runs: mmate starts or finds the router, tells us where it is, and keeps this editor registered with
 *  it until the command's input closes, which VS Code ending does by itself. */
export class Router implements Backend {
  #attached?: Promise<void>
  #child?: ChildProcess
  #discovered?: string
  /** The settings the attachment was made for: a change of either starts over. */
  #for = ""

  constructor(readonly settings: Settings) {}

  url = () => (this.settings.url() || this.#discovered || process.env.MMATE_URL || "http://127.0.0.1:8789").replace(/\/$/, "")

  async #get(path: string, signal?: AbortSignal): Promise<Response> {
    const res = await fetch(this.url() + path, { signal: signal ?? AbortSignal.timeout(5000) })
    if (!res.ok) throw new Error(`${path}: ${res.status} ${(await res.text()).slice(0, 300)}`)
    return res
  }

  /** Makes sure a router answers and this editor is attached to it. */
  ensure(): Promise<void> {
    const now = `${this.settings.url() ?? ""}|${this.settings.binary()}`
    if (now !== this.#for) {
      this.#child?.kill()
      this.#child = this.#attached = this.#discovered = undefined
      this.#for = now
    }
    this.#attached ??= this.#attach().catch((e) => {
      this.#attached = undefined
      throw e
    })
    return this.#attached
  }

  async #attach(): Promise<void> {
    // A router the user named is theirs to run: nothing to start, nothing to attach to.
    if (this.settings.url()) {
      await this.#get("/__healthz")
      return
    }
    const binary = this.settings.binary()
    const attach = run(binary, ["attach"], { timeout: 0 })
    const child = await attach.nodeChildProcess
    this.#child = child
    const exited = new Promise<never>((_, reject) => {
      // The command ends when the router cannot be reached, or when we are told to stop; either way the next call attaches anew.
      attach.then(
        () => this.#detached(),
        (e: { message?: string; stderr?: string }) => {
          this.#detached()
          reject(new Error(`"${binary} attach" failed: ${(e.stderr || e.message || "").trim()}`))
        },
      )
    })
    exited.catch(() => {})
    const url = new Promise<string>((resolve, reject) => {
      let text = ""
      child.stdout?.on("data", (d: Buffer) => {
        text += d
        const line = text.split(/\r?\n/)[0]
        if (text.includes("\n") && line) resolve(line)
      })
      exited.catch(reject)
      setTimeout(() => reject(new Error(`"${binary} attach" did not report a router within 30 seconds`)), 30_000).unref()
    })
    try {
      this.#discovered = await url
    } catch (e) {
      child.kill()
      throw e
    }
  }

  #detached() {
    this.#child = undefined
    this.#attached = undefined
  }

  async models(): Promise<ModelInfo[]> {
    await this.ensure()
    return (await this.#get("/__models")).json() as Promise<ModelInfo[]>
  }

  async plan(): Promise<Plan> {
    await this.ensure()
    return (await this.#get("/__vscode/plan")).json() as Promise<Plan>
  }

  async #post<T>(path: string, body: unknown, signal: AbortSignal): Promise<T> {
    await this.ensure()
    const res = await fetch(this.url() + path, {
      method: "POST",
      headers: { "content-type": "application/json", "user-agent": USER_AGENT },
      body: JSON.stringify(body),
      signal,
    })
    if (!res.ok) throw new Error(`mmate: ${res.status} ${(await res.text()).slice(0, 300)}`)
    return (await res.json()) as T
  }

  complete(request: CompletionRequest, signal: AbortSignal): Promise<Completion> {
    return this.#post("/__complete", request, signal)
  }

  async edit(request: EditRequest, signal: AbortSignal): Promise<{ edits: PredictedEdit[]; model: string }> {
    return this.#post("/__edit", request, signal)
  }

  /** A chat request in the Anthropic API; the body is an SSE stream. */
  async messages(body: unknown, signal: AbortSignal): Promise<Response> {
    await this.ensure()
    const res = await fetch(this.url() + "/v1/messages", {
      method: "POST",
      headers: { "content-type": "application/json", "anthropic-version": "2023-06-01", "user-agent": USER_AGENT },
      body: JSON.stringify(body),
      signal,
    })
    if (!res.ok) throw new Error(`mmate: ${res.status} ${(await res.text()).slice(0, 300)}`)
    return res
  }

  dispose() {
    this.#child?.kill()
  }
}
