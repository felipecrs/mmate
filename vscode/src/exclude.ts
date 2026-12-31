import * as vscode from "vscode"

/** Whether `mmate.exclude` leaves a file out, which by default is one that holds secrets: its text goes to no model as
 *  history or context, and it gets no suggestions. */
export function excluded(document: vscode.TextDocument): boolean {
  // VS Code's globs mind case, and `.ENV` is `.env` on Windows and macOS: both sides are lower-cased.
  const lower = { uri: document.uri.with({ path: document.uri.path.toLowerCase() }), languageId: document.languageId } as vscode.TextDocument
  return Object.entries(vscode.workspace.getConfiguration("mmate").get<Record<string, boolean>>("exclude") ?? {}).some(([glob, on]) => {
    // A glob with no `/` names a file wherever it is; VS Code would match it against the whole path, so never.
    const pattern = (glob.includes("/") ? glob : `**/${glob}`).toLowerCase()
    return on && vscode.languages.match({ pattern }, lower) > 0
  })
}
