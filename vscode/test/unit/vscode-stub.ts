import { mock } from "bun:test"

// A stand-in for the `vscode` module with what the code under test touches. Bun's module mocks are shared by every
// spec of a run, so there is one stand-in, and each spec installs it.

/** The settings the stand-in answers `getConfiguration(section).get(key)` with, as `section.key`. */
export const settings: Record<string, unknown> = {}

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
      textDocuments: [],
      onDidOpenTextDocument: () => ({ dispose() {} }),
      onDidCloseTextDocument: () => ({ dispose() {} }),
      onDidChangeTextDocument: () => ({ dispose() {} }),
      onDidChangeConfiguration: () => ({ dispose() {} }),
    },
    // As VS Code for an extension that is not allowed the proposed API: the enum is there, registering throws.
    InlineCompletionDisplayLocationKind: {},
    languages: {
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
