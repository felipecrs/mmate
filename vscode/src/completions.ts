import * as vscode from "vscode"
import { neighbors, wantsBlock } from "./context.ts"
import { excluded } from "./exclude.ts"
import type { Health } from "./health.ts"
import type { Backend, ModelInfo } from "./mmate.ts"

/** Documents that are not files of the user's: logs, git's copies of files, the debug console. */
const NOISE = new Set(["output", "git", "vscode-scm", "comment", "debug", "vscode-chat-code-block"])

type Mode = "off" | "with-copilot" | "instead-of-copilot"

const config = () => vscode.workspace.getConfiguration("mmate")
const sleep = (ms: number, token: vscode.CancellationToken) =>
  new Promise<void>((resolve) => {
    const t = setTimeout(resolve, ms)
    token.onCancellationRequested(() => (clearTimeout(t), resolve()))
  })

/** Inline completions (ghost text) from an mmate model. The router builds the prompt and cleans the answer; this
 *  collects what is around the cursor and shows what comes back. The model picker and the registration options
 *  are proposed APIs, used when the editor allows them. */
export class CompletionProvider implements vscode.InlineCompletionItemProvider {
  readonly #modelChanged = new vscode.EventEmitter<void>()
  readonly onDidChangeModelInfo = this.#modelChanged.event
  modelInfo: { models: { id: string; name: string }[]; currentModelId: string } = { models: [], currentModelId: "" }

  constructor(
    readonly router: Backend,
    readonly health: Health,
  ) {}

  /** The models to offer, and the one in use: the setting, else the one the router recommends. */
  setModels(models: ModelInfo[], plan: string | undefined) {
    const chosen = config().get<string>("completions.model") || plan || models[0]?.handle || ""
    this.modelInfo = { models: models.map((m) => ({ id: m.handle, name: m.label })), currentModelId: chosen }
    this.#modelChanged.fire()
  }

  async setCurrentModelId(id: string) {
    await vscode.workspace.getConfiguration("mmate.completions").update("model", id, vscode.ConfigurationTarget.Global)
    this.modelInfo = { ...this.modelInfo, currentModelId: id }
    this.#modelChanged.fire()
  }

  async provideInlineCompletionItems(
    document: vscode.TextDocument,
    position: vscode.Position,
    context: vscode.InlineCompletionContext,
    token: vscode.CancellationToken,
  ): Promise<vscode.InlineCompletionItem[]> {
    // The suggest widget has its own selection to complete; ghost text over it would fight it.
    if (context.selectedCompletionInfo || document.uri.scheme === "output" || excluded(document)) return []
    // Wait for a pause in typing.
    await sleep(120, token)
    if (token.isCancellationRequested) return []

    const start = new vscode.Position(Math.max(0, position.line - 300), 0)
    const end = new vscode.Position(Math.min(document.lineCount - 1, position.line + 60), Number.MAX_SAFE_INTEGER)
    const prefix = document.getText(new vscode.Range(start, position))
    const suffix = document.getText(new vscode.Range(position, document.validatePosition(end)))
    const lineAfter = document.lineAt(position.line).text.slice(position.character)
    const open = vscode.workspace.textDocuments
      .filter((d) => d !== document && !NOISE.has(d.uri.scheme) && d.languageId === document.languageId && !excluded(d) && d.getText().length < 200_000)
      .map((d) => ({ path: vscode.workspace.asRelativePath(d.uri), text: d.getText() }))

    const abort = new AbortController()
    token.onCancellationRequested(() => abort.abort())
    let done
    try {
      done = await this.router.complete(
        {
          model: this.modelInfo.currentModelId || undefined,
          prefix,
          suffix,
          language: document.languageId,
          path: vscode.workspace.asRelativePath(document.uri),
          neighbors: neighbors(prefix.slice(-3000), open),
          multiline: wantsBlock(lineAfter),
        },
        abort.signal,
      )
    } catch (e) {
      if (!token.isCancellationRequested) this.health.fail("Inline completion", e)
      return []
    }
    this.health.ok()
    if (token.isCancellationRequested || !done.text) return []
    return [new vscode.InlineCompletionItem(done.text, new vscode.Range(position, position))]
  }
}

export function register(router: Backend, provider: CompletionProvider): vscode.Disposable {
  let registration: vscode.Disposable | undefined
  const apply = () => {
    registration?.dispose()
    registration = undefined
    const mode = config().get<Mode>("completions.mode") ?? "with-copilot"
    if (mode === "off") return
    const metadata = {
      displayName: "mmate",
      groupId: "mmate",
      debounceDelayMs: 0,
      ...(mode === "instead-of-copilot" ? { excludes: ["github.copilot", "github.copilot-chat", "completions", "nes"] } : {}),
    }
    const register = vscode.languages.registerInlineCompletionItemProvider as (s: vscode.DocumentSelector, p: vscode.InlineCompletionItemProvider, m?: object) => vscode.Disposable
    try {
      registration = register({ pattern: "**" }, provider, metadata)
    } catch {
      // The proposed registration options are not enabled for this extension: plain registration.
      registration = register({ pattern: "**" }, provider)
    }
  }
  apply()
  return vscode.Disposable.from(
    vscode.workspace.onDidChangeConfiguration((e) => e.affectsConfiguration("mmate.completions.mode") && apply()),
    { dispose: () => registration?.dispose() },
  )
}
