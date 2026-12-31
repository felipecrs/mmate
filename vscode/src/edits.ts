import * as vscode from "vscode"
import { excluded } from "./exclude.ts"
import { History, lineChange } from "./history.ts"
import type { Health } from "./health.ts"
import type { Backend, ModelInfo, PredictedEdit } from "./mmate.ts"

const config = () => vscode.workspace.getConfiguration("mmate")
const NOISE = new Set(["output", "git", "vscode-scm", "comment", "debug", "vscode-chat-code-block"])
const sleep = (ms: number, token: vscode.CancellationToken) =>
  new Promise<void>((resolve) => {
    const t = setTimeout(resolve, ms)
    token.onCancellationRequested(() => (clearTimeout(t), resolve()))
  })

/** Whether the editor knows next edit suggestions, a proposed API (`isInlineEdit`). The extension may still not be
 *  allowed to use it, which registering tells. */
export const supported = () => "InlineCompletionDisplayLocationKind" in vscode

/** Lines above and below the cursor the router is shown. */
const ABOVE = 12
const BELOW = 30

type InlineEdit = vscode.InlineCompletionItem & { isInlineEdit?: boolean; showRange?: vscode.Range }

/** The edit as a VS Code inline edit: the lines it replaces, as a range and the text that takes their place. */
export function toItem(document: vscode.TextDocument, edit: PredictedEdit): vscode.InlineCompletionItem | undefined {
  const last = document.lineCount
  const text = edit.lines.join("\n")
  let range: vscode.Range
  let insert: string
  if (edit.endLine >= last) {
    // Up to the end of the file: it has no newline after its last line to replace.
    const end = document.lineAt(last - 1).range.end
    const past = edit.startLine >= last
    // Lines taken off the end take the line end before them too, or an empty line is left behind.
    const from = past ? end : edit.lines.length === 0 && edit.startLine > 0 ? document.lineAt(edit.startLine - 1).range.end : new vscode.Position(edit.startLine, 0)
    range = new vscode.Range(from, end)
    insert = past ? (edit.lines.length ? "\n" + text : "") : text
  } else {
    range = new vscode.Range(edit.startLine, 0, edit.endLine, 0)
    insert = edit.lines.length ? text + "\n" : ""
  }
  if (insert === document.getText(range)) return undefined
  const item = new vscode.InlineCompletionItem(insert, range) as InlineEdit
  item.isInlineEdit = true
  return item
}

/** Next edit suggestions: after the user changes something, the lines they are likely to change next (finishing the
 *  same change further down, updating a use of what they renamed). The router asks the model and works out the lines;
 *  this tracks what the user changed and shows what comes back. */
export class NextEditProvider implements vscode.InlineCompletionItemProvider {
  readonly history = new History()
  readonly #snapshots = new Map<string, string>()
  modelHandle: string | undefined
  /** Why the editor refused to register this, when it did. */
  refused?: string

  constructor(
    readonly router: Backend,
    readonly health: Health,
  ) {}

  setModels(_models: ModelInfo[], plan: string | undefined) {
    this.modelHandle = config().get<string>("nextEdit.model") || plan
  }

  /** Follows the user's edits. Documents we do not know the earlier text of (just opened) are only remembered. */
  track(): vscode.Disposable {
    // Only a remembered document's changes are recorded.
    const remember = (d: vscode.TextDocument) => !NOISE.has(d.uri.scheme) && !excluded(d) && d.getText().length < 300_000 && this.#snapshots.set(d.uri.toString(), d.getText())
    vscode.workspace.textDocuments.forEach(remember)
    return vscode.Disposable.from(
      vscode.workspace.onDidOpenTextDocument(remember),
      vscode.workspace.onDidCloseTextDocument((d) => {
        this.#snapshots.delete(d.uri.toString())
        // An untitled document may have been saved as a file that is left out (`.env`): what was typed in it goes too.
        if (d.uri.scheme === "untitled") this.history.clear(vscode.workspace.asRelativePath(d.uri))
      }),
      vscode.workspace.onDidChangeConfiguration((e) => {
        if (!e.affectsConfiguration("mmate.exclude")) return
        // What was recorded or remembered may be of a file that is left out now.
        this.history.clear()
        this.#snapshots.clear()
        vscode.workspace.textDocuments.forEach(remember)
      }),
      vscode.workspace.onDidChangeTextDocument((e) => {
        const key = e.document.uri.toString()
        const prev = this.#snapshots.get(key)
        if (prev === undefined || e.contentChanges.length === 0) return void remember(e.document)
        let before = prev
        const path = vscode.workspace.asRelativePath(e.document.uri)
        // Changes of one event are given against the text before any of them; each is applied from the end.
        const next = e.document.getText()
        for (const c of [...e.contentChanges].sort((a, b) => b.rangeOffset - a.rangeOffset)) {
          const after = before.slice(0, c.rangeOffset) + c.text + before.slice(c.rangeOffset + c.rangeLength)
          this.history.record(lineChange(path, before, after, c.rangeOffset, c.rangeLength, c.text))
          before = after
        }
        this.#snapshots.set(key, next)
      }),
    )
  }

  async provideInlineCompletionItems(
    document: vscode.TextDocument,
    position: vscode.Position,
    context: vscode.InlineCompletionContext,
    token: vscode.CancellationToken,
  ): Promise<vscode.InlineCompletionItem[]> {
    // Only after the user changed something: a suggestion with nothing to go on is a guess that costs a request.
    if (this.history.size === 0 || context.selectedCompletionInfo || NOISE.has(document.uri.scheme) || excluded(document)) return []
    // Wait for a pause in typing.
    await sleep(250, token)
    if (token.isCancellationRequested) return []

    const startLine = Math.max(0, position.line - ABOVE)
    const endLine = Math.min(document.lineCount - 1, position.line + BELOW)
    const window = document.getText(new vscode.Range(startLine, 0, endLine, document.lineAt(endLine).text.length))
    const abort = new AbortController()
    token.onCancellationRequested(() => abort.abort())
    let answer
    try {
      answer = await this.router.edit(
        {
          model: this.modelHandle || undefined,
          path: vscode.workspace.asRelativePath(document.uri),
          language: document.languageId,
          window: { startLine, text: window },
          cursor: { line: position.line, character: position.character },
          history: this.history.recent(),
          neighbors: [],
        },
        abort.signal,
      )
    } catch (e) {
      if (!token.isCancellationRequested) this.health.fail("Next edit suggestion", e)
      return []
    }
    this.health.ok()
    if (token.isCancellationRequested) return []
    const item = answer.edits[0] && toItem(document, answer.edits[0])
    if (!item) return []
    ;(item as InlineEdit).showRange = new vscode.Range(startLine, 0, endLine, document.lineAt(endLine).text.length)
    return [item]
  }
}

export function register(provider: NextEditProvider): vscode.Disposable {
  let registration: vscode.Disposable | undefined
  const apply = () => {
    registration?.dispose()
    registration = undefined
    const mode = config().get<string>("nextEdit.mode") ?? "with-copilot"
    if (mode === "off" || !supported()) return
    const metadata = {
      displayName: "mmate next edit",
      groupId: "mmate-nes",
      debounceDelayMs: 0,
      ...(mode === "instead-of-copilot" ? { excludes: ["github.copilot", "github.copilot-chat", "nes"] } : {}),
    }
    const register = vscode.languages.registerInlineCompletionItemProvider as (s: vscode.DocumentSelector, p: vscode.InlineCompletionItemProvider, m?: object) => vscode.Disposable
    try {
      registration = register({ pattern: "**" }, provider, metadata)
    } catch (e) {
      // The proposed API is not enabled for this extension: no next edit suggestions.
      provider.refused = (e as Error).message
    }
  }
  apply()
  return vscode.Disposable.from(
    provider.track(),
    vscode.workspace.onDidChangeConfiguration((e) => e.affectsConfiguration("mmate.nextEdit.mode") && apply()),
    { dispose: () => registration?.dispose() },
  )
}
