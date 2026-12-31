import { mock } from "bun:test"

// A stand-in for the `vscode` module with what the code under test touches. Bun's module mocks are shared by every
// spec of a run, so there is one stand-in, and each spec installs it.

/** The settings the stand-in answers `getConfiguration(section).get(key)` with, as `section.key`. */
export const settings: Record<string, unknown> = {}

/** The open documents, and the listeners of their changes and of the settings'. */
export const textDocuments: unknown[] = []
export const changed: ((e: unknown) => void)[] = []
export const closed: ((d: unknown) => void)[] = []
export const configured: ((e: { affectsConfiguration: (key: string) => boolean }) => void)[] = []

export class Position {
  constructor(
    readonly line: number,
    readonly character: number,
  ) {}
}

export class Range {
  readonly start: Position
  readonly end: Position
  constructor(a: Position | number, b: Position | number, c?: number, d?: number) {
    this.start = typeof a === "number" ? new Position(a, b as number) : a
    this.end = typeof a === "number" ? new Position(c!, d!) : (b as Position)
  }
}

export class InlineCompletionItem {
  constructor(
    readonly insertText: string,
    readonly range: Range,
  ) {}
}

export const install = () =>
  mock.module("vscode", () => ({
    workspace: {
      getConfiguration: (section: string) => ({ get: (key: string) => settings[`${section}.${key}`] }),
      textDocuments,
      asRelativePath: (uri: { toString(): string }) => uri.toString(),
      onDidOpenTextDocument: () => ({ dispose() {} }),
      onDidCloseTextDocument: (listener: (d: unknown) => void) => (closed.push(listener), { dispose() {} }),
      onDidChangeTextDocument: (listener: (e: unknown) => void) => (changed.push(listener), { dispose() {} }),
      onDidChangeConfiguration: (listener: (typeof configured)[number]) => (configured.push(listener), { dispose() {} }),
    },
    // As VS Code for an extension that is not allowed the proposed API: the enum is there, registering throws.
    InlineCompletionDisplayLocationKind: {},
    languages: {
      // VS Code matches the pattern against the path; `bun` has its own glob engine, the e2e test has VS Code's.
      match: ({ pattern }: { pattern: string }, d: { uri: { fsPath: string } }) => (new Bun.Glob(pattern).match(d.uri.fsPath) ? 10 : 0),
      registerInlineCompletionItemProvider: () => {
        throw new Error("CANNOT use API proposal: inlineCompletionsAdditions")
      },
    },
    Disposable: { from: () => ({ dispose() {} }) },
    EventEmitter: class {
      event = () => ({ dispose() {} })
      fire() {}
    },
    Position,
    Range,
    InlineCompletionItem,
  }))
