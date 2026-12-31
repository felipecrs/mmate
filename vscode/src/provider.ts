import * as vscode from "vscode"
import { countTokens, refusedThinking, request, stream, withLessThinking } from "./convert.ts"
import type { Backend, ModelInfo } from "./mmate.ts"

// The thinking part is a proposed API: without it enabled, thinking is simply not shown.
const ThinkingPart = (vscode as unknown as { LanguageModelThinkingPart?: new (text: string, id?: string, metadata?: Record<string, unknown>) => vscode.LanguageModelResponsePart }).LanguageModelThinkingPart

/** One word of an enum, capitalized for the menu (`low` reads `Low`). */
const titled = (s: string) => s[0]!.toUpperCase() + s.slice(1)

export function describe(m: ModelInfo): vscode.LanguageModelChatInformation {
  const context = m.context ?? 128_000
  const output = Math.min(m.maxOutput ?? 16_000, Math.floor(context / 2))
  const levels = m.reasoning?.levels ?? []
  return {
    id: m.handle,
    name: m.label,
    // Copilot Chat tunes its prompts and tools to the family, so a model answers as the family it is.
    family: m.family,
    version: "1",
    detail: m.provider,
    tooltip: `${m.handle} on ${m.provider}`,
    maxInputTokens: context - output,
    maxOutputTokens: output,
    capabilities: { toolCalling: true, imageInput: m.vision },
    // The model's own effort levels in the model picker, and `off` when it can stop thinking: what
    // VS Code hands back as `modelConfiguration.reasoningEffort` reaches the router, which maps it.
    ...(levels.length && {
      configurationSchema: {
        properties: {
          reasoningEffort: {
            type: "string",
            title: "Reasoning effort",
            enum: [...levels, ...(m.reasoning!.off ? ["off"] : [])],
            enumItemLabels: [...levels, ...(m.reasoning!.off ? ["off"] : [])].map(titled),
            default: levels[Math.floor(levels.length / 2)]!,
            group: "navigation",
          },
        },
      },
    }),
  }
}

export class ModelProvider implements vscode.LanguageModelChatProvider {
  readonly #changed = new vscode.EventEmitter<void>()
  readonly onDidChangeLanguageModelChatInformation = this.#changed.event
  models: ModelInfo[] = []

  constructor(
    readonly router: Backend,
    readonly warn: (message: string) => void,
  ) {}

  refresh() {
    this.#changed.fire()
  }

  async provideLanguageModelChatInformation(options: { silent: boolean }): Promise<vscode.LanguageModelChatInformation[]> {
    try {
      this.models = await this.router.models()
      return this.models.map(describe)
    } catch (e) {
      if (!options.silent) void vscode.window.showErrorMessage(`mmate: ${(e as Error).message}`)
      return []
    }
  }

  async provideLanguageModelChatResponse(
    model: vscode.LanguageModelChatInformation,
    messages: readonly vscode.LanguageModelChatRequestMessage[],
    options: vscode.ProvideLanguageModelChatResponseOptions,
    progress: vscode.Progress<vscode.LanguageModelResponsePart>,
    token: vscode.CancellationToken,
  ): Promise<void> {
    const abort = new AbortController()
    token.onCancellationRequested(() => abort.abort())
    const body = request(model, messages as never, options as never, (what) => this.warn(`Left out of the request to ${model.id}: ${what}`))
    const tries = [body, ...withLessThinking(body)]
    const send = (i: number): Promise<Response> =>
      this.router.messages(tries[i], abort.signal).catch((e: Error) => {
        if (i + 1 === tries.length || !refusedThinking(e.message)) throw e
        this.warn(`Sending again to ${model.id} with less of the earlier thinking, after: ${e.message}`)
        return send(i + 1)
      })
    const res = await send(0)
    const feed = stream((e) => {
      if ("text" in e) progress.report(new vscode.LanguageModelTextPart(e.text))
      else if ("call" in e) progress.report(new vscode.LanguageModelToolCallPart(e.call.id, e.call.name, e.call.input))
      else if (ThinkingPart) progress.report(e.done ? new ThinkingPart("", "", { vscode_reasoning_done: true }) : new ThinkingPart(e.thinking, e.id, e.metadata))
    })
    for await (const chunk of res.body!.pipeThrough(new TextDecoderStream())) feed(chunk)
    feed()
  }

  async provideTokenCount(_model: vscode.LanguageModelChatInformation, text: string | vscode.LanguageModelChatRequestMessage): Promise<number> {
    return countTokens(typeof text === "string" ? text : (text.content as never))
  }
}
